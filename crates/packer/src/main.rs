// SPDX-License-Identifier: GPL-3.0-or-later
//! `brumie-packer`: generates signing keys and builds signed map packs.

mod planetiler;

use brumie_packer::atlas::{build_atlas, label_chars};
use brumie_packer::osm::{self, Bounds};
use brumie_packer::poi_lift::lift_pois;
use brumie_packer::{ban, search::build_search};

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use brumie_core::pack::{Pack, PackInfo, PublicKey, SectionKind, write_pack};
use brumie_core::pmtiles::{Compression, PmTiles};
use brumie_core::routing::RoutingSection;
use brumie_core::search::SearchIndex;
use clap::{Args, Parser, Subcommand};
use ed25519_dalek::SigningKey;
use rand_core::OsRng;

const ATTRIBUTION: &str = "© OpenStreetMap contributors · © OpenMapTiles";
/// Attribution of a pack whose Search section uses BAN addresses.
const ATTRIBUTION_BAN: &str =
    "© OpenStreetMap contributors · © OpenMapTiles · Base Adresse Nationale";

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
    /// Build a Search section from BAN address files and an OSM extract.
    Search {
        #[arg(long)]
        pbf: PathBuf,
        /// minlon,minlat,maxlon,maxlat
        #[arg(long, allow_hyphen_values = true)]
        bounds: String,
        /// BAN address files (adresses-XX.csv.gz).
        #[arg(long, num_args = 1.., required = true)]
        ban: Vec<PathBuf>,
        #[arg(long)]
        out: PathBuf,
    },
    /// Add or replace the Search section of a signed pack and re-sign it.
    /// The input pack must verify with the public key of --key.
    AddSearch {
        #[arg(long)]
        pack: PathBuf,
        /// Search section (output of the `search` subcommand).
        #[arg(long)]
        search: PathBuf,
        /// BAN extract date, yyyymmdd.
        #[arg(long)]
        ban_date: String,
        /// Secret key file (32 raw bytes).
        #[arg(long)]
        key: PathBuf,
        #[arg(long)]
        key_id: u8,
        #[arg(long)]
        out: PathBuf,
    },
    /// Add or replace the Atlas section of a signed pack, built from its map
    /// tiles, and re-sign it. The input pack must verify with the public key
    /// of --key.
    AddAtlas {
        #[arg(long)]
        pack: PathBuf,
        /// Secret key file (32 raw bytes).
        #[arg(long)]
        key: PathBuf,
        #[arg(long)]
        key_id: u8,
        #[arg(long)]
        out: PathBuf,
    },
    /// Re-rank the z14 POIs (everyday classes first) and lift the best into
    /// the z13 and z12 map tiles of a signed pack (so they show before
    /// z14), rebuild its Atlas and re-sign it. The
    /// input pack must verify with the public key of --key. Running it on a
    /// lifted pack adds nothing.
    LiftPois {
        #[arg(long)]
        pack: PathBuf,
        /// Secret key file (32 raw bytes).
        #[arg(long)]
        key: PathBuf,
        #[arg(long)]
        key_id: u8,
        #[arg(long)]
        out: PathBuf,
    },
    /// Build the Routing section (and the Search section with --ban) and run
    /// Planetiler on an OSM extract (same bounds), then wrap them into a
    /// signed pack.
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
        /// BAN address files (adresses-XX.csv.gz): adds a Search section.
        #[arg(long, num_args = 1.., requires = "ban_date")]
        ban: Vec<PathBuf>,
        /// BAN extract date, yyyymmdd (with --ban).
        #[arg(long, requires = "ban")]
        ban_date: Option<String>,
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
    /// Optional Search section (output of the `search` subcommand).
    #[arg(long, requires = "ban_date")]
    search: Option<PathBuf>,
    /// BAN extract date, yyyymmdd (with --search).
    #[arg(long, requires = "search")]
    ban_date: Option<String>,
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
            let read = |p: &Option<PathBuf>| match p {
                Some(p) => fs::read(p)
                    .map(Some)
                    .map_err(|e| format!("cannot read {}: {e}", p.display())),
                None => Ok(None),
            };
            let routing = read(&a.routing)?;
            let search = read(&a.search)?;
            let ban_date = a.ban_date.as_deref().map(parse_ban_date).transpose()?;
            let search = search.as_deref().zip(ban_date);
            wrap(&a.pmtiles, routing.as_deref(), search, &a.common)
        }
        Cmd::Routing { pbf, bounds, out } => routing(&pbf, &bounds, &out),
        Cmd::Search {
            pbf,
            bounds,
            ban,
            out,
        } => {
            let section = build_search_section(&pbf, &bounds, &ban)?;
            fs::write(&out, &section)
                .map_err(|e| format!("cannot write {}: {e}", out.display()))?;
            println!("wrote {} ({} bytes)", out.display(), section.len());
            Ok(())
        }
        Cmd::AddSearch {
            pack,
            search,
            ban_date,
            key,
            key_id,
            out,
        } => add_search(&pack, &search, &ban_date, &key, key_id, &out),
        Cmd::AddAtlas {
            pack,
            key,
            key_id,
            out,
        } => add_atlas(&pack, &key, key_id, &out),
        Cmd::LiftPois {
            pack,
            key,
            key_id,
            out,
        } => lift_pois_cmd(&pack, &key, key_id, &out),
        Cmd::Build {
            pbf,
            bounds,
            planetiler,
            maxzoom,
            ban,
            ban_date,
            wrap: w,
        } => {
            parse_osm_date(&w.osm_date)?;
            let ban_date = ban_date.as_deref().map(parse_ban_date).transpose()?;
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
            let search = match ban_date {
                Some(date) => {
                    let started = Instant::now();
                    let s = build_search_section(&pbf, &bounds, &ban)?;
                    println!(
                        "search step: {} bytes in {:.1} s",
                        s.len(),
                        started.elapsed().as_secs_f64()
                    );
                    Some((s, date))
                }
                None => None,
            };
            let tmp = w.out.with_extension("tmp.pmtiles");
            let job = planetiler::Job {
                jar: &planetiler,
                pbf: &pbf,
                bounds: &bounds,
                output: &tmp,
                maxzoom,
            };
            let search = search.as_ref().map(|(s, d)| (s.as_slice(), *d));
            let built = planetiler::run(&job).and_then(|()| wrap(&tmp, Some(&section), search, &w));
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

/// Reads the BAN files and the PBF within `bounds` and builds the Search
/// section in memory. Prints counts and durations only.
fn build_search_section(
    pbf: &Path,
    bounds: &str,
    ban_files: &[PathBuf],
) -> Result<Vec<u8>, String> {
    let bounds = Bounds::parse(bounds)?;
    let started = Instant::now();
    let mut rows = Vec::new();
    let mut malformed = 0;
    for f in ban_files {
        malformed += ban::read(f, bounds, &mut rows)?;
    }
    println!(
        "read {} BAN rows from {} files ({malformed} malformed skipped) in {:.1} s",
        rows.len(),
        ban_files.len(),
        started.elapsed().as_secs_f64()
    );
    let started = Instant::now();
    let data = osm::places::load_search(pbf, bounds)?;
    println!(
        "read {} POIs, {} places, {} addresses, {} roads in {:.1} s",
        data.pois.len(),
        data.places.len(),
        data.addresses.len(),
        data.roads.len(),
        started.elapsed().as_secs_f64()
    );
    let started = Instant::now();
    let (section, stats) = build_search(&rows, &data);
    println!(
        "built search: {stats} in {:.1} s",
        started.elapsed().as_secs_f64()
    );
    Ok(section)
}

fn read_secret(path: &Path) -> Result<SigningKey, String> {
    let secret = fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let secret: [u8; 32] = secret
        .try_into()
        .map_err(|_| format!("{} must be exactly 32 bytes", path.display()))?;
    Ok(SigningKey::from_bytes(&secret))
}

fn parse_date(s: &str, flag: &str) -> Result<u32, String> {
    let err = || format!("{flag} must be 8 digits (yyyymmdd)");
    if s.len() != 8 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(err());
    }
    s.parse().map_err(|_| err())
}

fn parse_osm_date(s: &str) -> Result<u32, String> {
    parse_date(s, "--osm-date")
}

fn parse_ban_date(s: &str) -> Result<u32, String> {
    parse_date(s, "--ban-date")
}

fn check_search(section: &[u8]) -> Result<(), String> {
    SearchIndex::open(section)
        .map(|_| ())
        .map_err(|e| format!("not a search section ({e})"))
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

/// Wraps a PMTiles file and optional Routing and Search sections (the latter
/// with its BAN date) into a signed pack.
fn wrap(
    pmtiles: &Path,
    routing: Option<&[u8]>,
    search: Option<(&[u8], u32)>,
    c: &WrapCommon,
) -> Result<(), String> {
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
    if let Some((s, _)) = search {
        check_search(s)?;
    }

    let key = read_secret(&c.key)?;
    let lifted = lifted_tiles(&pm)?;
    let (data, pm) = match &lifted {
        Some(t) => (
            t.as_slice(),
            PmTiles::open(t).map_err(|e| format!("lifted tiles are invalid ({e})"))?,
        ),
        None => (data.as_slice(), pm),
    };
    let atlas = atlas_section(&pm)?;

    let info = PackInfo {
        pack_id: c.pack_id.clone(),
        build_date: today_yyyymmdd()?,
        osm_date,
        ban_date: search.map_or(0, |(_, d)| d),
        attribution: if search.is_some() {
            ATTRIBUTION_BAN
        } else {
            ATTRIBUTION
        }
        .to_string(),
    };
    let mut sections: Vec<(SectionKind, &[u8])> = vec![(SectionKind::MapTiles, data)];
    if let Some(r) = routing {
        sections.push((SectionKind::Routing, r));
    }
    if let Some((s, _)) = search {
        sections.push((SectionKind::Search, s));
    }
    sections.push((SectionKind::Atlas, &atlas));
    sign_and_check(&info, &sections, c.key_id, &key, &c.out)
}

/// Builds the Atlas section from the label text of `pm`'s tiles. Prints
/// counts, the atlas size and the codepoints of missing characters, never
/// label text.
fn atlas_section(pm: &PmTiles) -> Result<Vec<u8>, String> {
    let started = Instant::now();
    let chars = label_chars(pm);
    let (section, stats) = build_atlas(&chars)?;
    println!(
        "atlas: {} label chars, {} glyphs, {} kerning pairs, {}×{} px, {} bytes in {:.1} s",
        chars.len(),
        stats.glyphs,
        stats.kern_pairs,
        stats.width,
        stats.height,
        section.len(),
        started.elapsed().as_secs_f64()
    );
    if !stats.missing.is_empty() {
        let cps: Vec<String> = stats
            .missing
            .iter()
            .map(|c| format!("U+{:04X}", *c as u32))
            .collect();
        println!(
            "atlas: {} chars without a Figtree glyph (drawn as a box): {}",
            cps.len(),
            cps.join(" ")
        );
    }
    Ok(section)
}

/// The map tiles with the best z14 POIs lifted into z13 and z12 (see
/// `poi_lift`), or `None` when there is nothing to lift from. Prints counts.
fn lifted_tiles(pm: &PmTiles) -> Result<Option<Vec<u8>>, String> {
    let started = Instant::now();
    let Some((bytes, stats)) = lift_pois(pm)? else {
        println!("poi lift: no z14 tiles, skipped");
        return Ok(None);
    };
    println!(
        "poi lift: re-ranked {} z14 tiles, {} POIs into {} z13 tiles, {} into {} z12 tiles in {:.1} s",
        stats.reranked,
        stats.pois[0],
        stats.tiles[0],
        stats.pois[1],
        stats.tiles[1],
        started.elapsed().as_secs_f64()
    );
    Ok(Some(bytes))
}

/// Lifts POIs in a verified pack's map tiles, rebuilds the Atlas from them
/// and re-signs, keeping every other section.
fn lift_pois_cmd(pack: &Path, key: &Path, key_id: u8, out: &Path) -> Result<(), String> {
    if out.exists() && fs::canonicalize(out).ok() == fs::canonicalize(pack).ok() {
        return Err("--out must differ from --pack".into());
    }
    let key = read_secret(key)?;
    let bytes = fs::read(pack).map_err(|e| format!("cannot read {}: {e}", pack.display()))?;
    let input = open_verified(&bytes, &key, key_id)?;
    let tiles = input
        .section(SectionKind::MapTiles)
        .ok_or("input pack has no map section")?;
    let pm = PmTiles::open(tiles).map_err(|e| format!("map section is invalid ({e})"))?;
    let Some(lifted) = lifted_tiles(&pm)? else {
        return Err("nothing to lift: the map section has no z14 tiles".into());
    };
    let pm = PmTiles::open(&lifted).map_err(|e| format!("lifted tiles are invalid ({e})"))?;
    let atlas = atlas_section(&pm)?;

    let m = input.manifest();
    let mut sections: Vec<(SectionKind, &[u8])> = vec![(SectionKind::MapTiles, &lifted)];
    sections.extend(
        m.sections
            .iter()
            .filter(|s| !matches!(s.kind, SectionKind::MapTiles | SectionKind::Atlas))
            .filter_map(|s| input.section(s.kind).map(|d| (s.kind, d))),
    );
    sections.push((SectionKind::Atlas, &atlas));
    let info = PackInfo {
        pack_id: m.pack_id.clone(),
        build_date: today_yyyymmdd()?,
        osm_date: m.osm_date,
        ban_date: m.ban_date,
        attribution: m.attribution.clone(),
    };
    sign_and_check(&info, &sections, key_id, &key, out)
}

/// Writes the signed pack to `out`, re-reads it and verifies it with the
/// matching public key. On failure the file is removed.
fn sign_and_check(
    info: &PackInfo,
    sections: &[(SectionKind, &[u8])],
    key_id: u8,
    key: &SigningKey,
    out: &Path,
) -> Result<(), String> {
    let pack = write_pack(info, sections, key_id, key);
    fs::write(out, &pack).map_err(|e| format!("cannot write {}: {e}", out.display()))?;

    let written = fs::read(out).map_err(|e| format!("cannot re-read pack: {e}"))?;
    let trusted = [(key_id, PublicKey(key.verifying_key().to_bytes()))];
    let check = Pack::open(&written, &trusted)
        .and_then(|p| p.verify_sections())
        .map_err(|e| format!("self-check failed: {e}"));
    if check.is_err() {
        let _ = fs::remove_file(out);
    }
    check?;
    println!("wrote {} ({} bytes)", out.display(), written.len());
    Ok(())
}

/// Copies every section of a verified pack but Search, adds the new Search
/// section, sets the BAN date and attribution and re-signs.
fn add_search(
    pack: &Path,
    search: &Path,
    ban_date: &str,
    key: &Path,
    key_id: u8,
    out: &Path,
) -> Result<(), String> {
    let ban_date = parse_ban_date(ban_date)?;
    if out.exists() && fs::canonicalize(out).ok() == fs::canonicalize(pack).ok() {
        return Err("--out must differ from --pack".into());
    }
    let key = read_secret(key)?;
    let bytes = fs::read(pack).map_err(|e| format!("cannot read {}: {e}", pack.display()))?;
    let input = open_verified(&bytes, &key, key_id)?;
    let section = fs::read(search).map_err(|e| format!("cannot read {}: {e}", search.display()))?;
    check_search(&section)?;

    let m = input.manifest();
    let mut sections: Vec<(SectionKind, &[u8])> = m
        .sections
        .iter()
        .filter(|s| s.kind != SectionKind::Search)
        .filter_map(|s| input.section(s.kind).map(|d| (s.kind, d)))
        .collect();
    sections.push((SectionKind::Search, &section));
    let info = PackInfo {
        pack_id: m.pack_id.clone(),
        build_date: today_yyyymmdd()?,
        osm_date: m.osm_date,
        ban_date,
        attribution: ATTRIBUTION_BAN.to_string(),
    };
    sign_and_check(&info, &sections, key_id, &key, out)
}

/// Opens an input pack and checks that it verifies with `key`.
fn open_verified<'a>(bytes: &'a [u8], key: &SigningKey, key_id: u8) -> Result<Pack<'a>, String> {
    let trusted = [(key_id, PublicKey(key.verifying_key().to_bytes()))];
    Pack::open(bytes, &trusted)
        .and_then(|p| p.verify_sections().map(|()| p))
        .map_err(|e| format!("input pack does not verify with --key and --key-id: {e}"))
}

/// Copies every section of a verified pack but Atlas byte for byte, adds an
/// Atlas section built from its map tiles and re-signs. The manifest is kept
/// except for the build date.
fn add_atlas(pack: &Path, key: &Path, key_id: u8, out: &Path) -> Result<(), String> {
    if out.exists() && fs::canonicalize(out).ok() == fs::canonicalize(pack).ok() {
        return Err("--out must differ from --pack".into());
    }
    let key = read_secret(key)?;
    let bytes = fs::read(pack).map_err(|e| format!("cannot read {}: {e}", pack.display()))?;
    let input = open_verified(&bytes, &key, key_id)?;
    let tiles = input
        .section(SectionKind::MapTiles)
        .ok_or("input pack has no map section")?;
    let pm = PmTiles::open(tiles).map_err(|e| format!("map section is invalid ({e})"))?;
    let atlas = atlas_section(&pm)?;

    let m = input.manifest();
    let mut sections: Vec<(SectionKind, &[u8])> = m
        .sections
        .iter()
        .filter(|s| s.kind != SectionKind::Atlas)
        .filter_map(|s| input.section(s.kind).map(|d| (s.kind, d)))
        .collect();
    sections.push((SectionKind::Atlas, &atlas));
    let info = PackInfo {
        pack_id: m.pack_id.clone(),
        build_date: today_yyyymmdd()?,
        osm_date: m.osm_date,
        ban_date: m.ban_date,
        attribution: m.attribution.clone(),
    };
    sign_and_check(&info, &sections, key_id, &key, out)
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
