// SPDX-License-Identifier: GPL-3.0-or-later
//! `brumie-packer`: generates signing keys and builds signed map packs.

mod planetiler;

use brumie_packer::osm::{self, Bounds};

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use brumie_core::pack::{Pack, PackInfo, PublicKey, SectionKind, write_pack};
use brumie_core::pmtiles::{Compression, PmTiles};
use brumie_core::routing::RoutingSection;
use clap::{Args, Parser, Subcommand};
use ed25519_dalek::SigningKey;
use rand_core::OsRng;

const ATTRIBUTION: &str = "© OpenStreetMap contributors";

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Generate an Ed25519 key pair (<name>.secret, <name>.pub).
    Keygen {
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        name: String,
    },
    /// Wrap a PMTiles file into a signed pack.
    Wrap(WrapArgs),
    /// Build a Routing section (routing tiles) from an OSM extract.
    Routing {
        #[arg(long)]
        pbf: PathBuf,
        /// minlon,minlat,maxlon,maxlat
        #[arg(long, allow_hyphen_values = true)]
        bounds: String,
        #[arg(long)]
        out: PathBuf,
    },
    /// Build the Routing section and run Planetiler on an OSM extract (same
    /// bounds), then wrap both into a signed pack.
    Build {
        #[arg(long)]
        pbf: PathBuf,
        /// minlon,minlat,maxlon,maxlat
        #[arg(long, allow_hyphen_values = true)]
        bounds: String,
        #[arg(long)]
        planetiler: PathBuf,
        /// Optional maximum zoom passed to Planetiler.
        #[arg(long)]
        maxzoom: Option<u8>,
        #[command(flatten)]
        wrap: WrapCommon,
    },
}

#[derive(Args)]
struct WrapCommon {
    #[arg(long)]
    pack_id: String,
    /// OSM extract date, yyyymmdd.
    #[arg(long)]
    osm_date: String,
    /// Secret key file (32 raw bytes).
    #[arg(long)]
    key: PathBuf,
    #[arg(long)]
    key_id: u8,
    #[arg(long)]
    out: PathBuf,
}

#[derive(Args)]
struct WrapArgs {
    #[arg(long)]
    pmtiles: PathBuf,
    /// Optional Routing section (output of the `routing` subcommand).
    #[arg(long)]
    routing: Option<PathBuf>,
    #[command(flatten)]
    common: WrapCommon,
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<(), String> {
    match cli.cmd {
        Cmd::Keygen { out, name } => keygen(&out, &name),
        Cmd::Wrap(a) => {
            let routing = match &a.routing {
                Some(p) => {
                    Some(fs::read(p).map_err(|e| format!("cannot read {}: {e}", p.display()))?)
                }
                None => None,
            };
            wrap(&a.pmtiles, routing.as_deref(), &a.common)
        }
        Cmd::Routing { pbf, bounds, out } => routing(&pbf, &bounds, &out),
        Cmd::Build {
            pbf,
            bounds,
            planetiler,
            maxzoom,
            wrap: w,
        } => {
            parse_osm_date(&w.osm_date)?;
            validate_bounds(&bounds)?;
            read_secret(&w.key)?;
            let parent = match w.out.parent() {
                Some(p) if !p.as_os_str().is_empty() => p,
                _ => Path::new("."),
            };
            if !parent.is_dir() {
                return Err("the --out directory does not exist".into());
            }
            let started = Instant::now();
            let section = build_routing(&pbf, &bounds)?;
            println!(
                "routing step: {} bytes in {:.1} s",
                section.len(),
                started.elapsed().as_secs_f64()
            );
            let tmp = w.out.with_extension("tmp.pmtiles");
            let job = planetiler::Job {
                jar: &planetiler,
                pbf: &pbf,
                bounds: &bounds,
                output: &tmp,
                maxzoom,
            };
            let built = planetiler::run(&job).and_then(|()| wrap(&tmp, Some(&section), &w));
            let _ = fs::remove_file(&tmp);
            built
        }
    }
}

fn keygen(dir: &Path, name: &str) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let key = SigningKey::generate(&mut OsRng);
    let secret_path = dir.join(format!("{name}.secret"));
    let pub_path = dir.join(format!("{name}.pub"));
    // create_new refuses to overwrite; mode is set at creation, never loosened.
    let mut f = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&secret_path)
        .map_err(|e| format!("cannot create {}: {e}", secret_path.display()))?;
    f.write_all(&key.to_bytes())
        .map_err(|e| format!("cannot write {}: {e}", secret_path.display()))?;
    fs::write(&pub_path, key.verifying_key().to_bytes())
        .map_err(|e| format!("cannot write {}: {e}", pub_path.display()))?;
    println!("wrote {} and {}", secret_path.display(), pub_path.display());
    Ok(())
}

/// Checks `minlon,minlat,maxlon,maxlat`. Errors never echo the value.
fn validate_bounds(s: &str) -> Result<(), String> {
    Bounds::parse(s).map(|_| ())
}

/// Reads the PBF and writes a Routing section. Prints counts and durations
/// only, never coordinates.
fn routing(pbf: &Path, bounds: &str, out: &Path) -> Result<(), String> {
    let section = build_routing(pbf, bounds)?;
    fs::write(out, &section).map_err(|e| format!("cannot write {}: {e}", out.display()))?;
    println!("wrote {} ({} bytes)", out.display(), section.len());
    Ok(())
}

/// Reads the PBF within `bounds` and builds the Routing section in memory.
/// The OSM data is dropped before returning.
fn build_routing(pbf: &Path, bounds: &str) -> Result<Vec<u8>, String> {
    let bounds = Bounds::parse(bounds)?;
    let started = Instant::now();
    let data = osm::read::load(pbf, bounds)?;
    println!(
        "read {} ways, {} nodes, {} restrictions in {:.1} s",
        data.ways.len(),
        data.nodes.len(),
        data.restrictions.len(),
        started.elapsed().as_secs_f64()
    );
    let started = Instant::now();
    let (section, stats) = osm::graph::build(&data)?;
    println!(
        "built graph: {stats} in {:.1} s",
        started.elapsed().as_secs_f64()
    );
    drop(data);
    Ok(section)
}

fn read_secret(path: &Path) -> Result<SigningKey, String> {
    let secret = fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let secret: [u8; 32] = secret
        .try_into()
        .map_err(|_| format!("{} must be exactly 32 bytes", path.display()))?;
    Ok(SigningKey::from_bytes(&secret))
}

fn parse_osm_date(s: &str) -> Result<u32, String> {
    if s.len() != 8 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err("--osm-date must be 8 digits (yyyymmdd)".into());
    }
    s.parse()
        .map_err(|_| "--osm-date must be 8 digits (yyyymmdd)".into())
}

/// Days since 1970-01-01 to (year, month, day), proleptic Gregorian.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

fn today_yyyymmdd() -> Result<u32, String> {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "system clock is before 1970".to_string())?
        .as_secs();
    let (y, m, d) = civil_from_days((secs / 86_400) as i64);
    Ok(y as u32 * 10_000 + m * 100 + d)
}

fn wrap(pmtiles: &Path, routing: Option<&[u8]>, c: &WrapCommon) -> Result<(), String> {
    let osm_date = parse_osm_date(&c.osm_date)?;
    let data = fs::read(pmtiles).map_err(|e| format!("cannot read {}: {e}", pmtiles.display()))?;
    let pm = PmTiles::open(&data).map_err(|e| format!("not a PMTiles file ({e:?})"))?;
    // Core decodes only uncompressed or gzip tiles. Anything else would sign
    // fine and then render as a blank map.
    let tc = pm.header().tile_compression;
    if !matches!(tc, Compression::None | Compression::Gzip) {
        return Err(format!(
            "unsupported tile compression {tc:?}: Brumie reads only uncompressed or gzip tiles \
             (rebuild the PMTiles with gzip tile compression)"
        ));
    }

    if let Some(r) = routing {
        RoutingSection::open(r).map_err(|e| format!("not a routing section ({e:?})"))?;
    }

    let key = read_secret(&c.key)?;

    let info = PackInfo {
        pack_id: c.pack_id.clone(),
        build_date: today_yyyymmdd()?,
        osm_date,
        ban_date: 0,
        attribution: ATTRIBUTION.to_string(),
    };
    let mut sections: Vec<(SectionKind, &[u8])> = vec![(SectionKind::MapTiles, &data)];
    if let Some(r) = routing {
        sections.push((SectionKind::Routing, r));
    }
    let pack = write_pack(&info, &sections, c.key_id, &key);
    fs::write(&c.out, &pack).map_err(|e| format!("cannot write {}: {e}", c.out.display()))?;

    // Self-check: re-read the file and verify it with the matching public key.
    let written = fs::read(&c.out).map_err(|e| format!("cannot re-read pack: {e}"))?;
    let trusted = [(c.key_id, PublicKey(key.verifying_key().to_bytes()))];
    let check = Pack::open(&written, &trusted)
        .and_then(|p| p.verify_sections())
        .map_err(|e| format!("self-check failed: {e}"));
    if check.is_err() {
        let _ = fs::remove_file(&c.out);
    }
    check?;
    println!("wrote {} ({} bytes)", c.out.display(), written.len());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_validation() {
        assert!(validate_bounds("-4.5,47,-1,48").is_ok());
        assert!(validate_bounds("2.38,45.28,3.99,46.26").is_ok());
        for b in [
            "1,2,3",
            "a,b,c,d",
            "3,2,1,4",
            "1,2,3,95",
            "-200,1,3,4",
            "nan,1,2,3",
            "1,2,3,4,5",
        ] {
            assert!(validate_bounds(b).is_err(), "{b}");
        }
    }

    #[test]
    fn civil_dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_807), (2026, 12, 20));
        assert_eq!(civil_from_days(19_782), (2024, 2, 29));
    }
}
