// SPDX-License-Identifier: GPL-3.0-or-later
//! Streaming reader for the BAN address CSV (`adresses-XX.csv.gz`).
//!
//! Semicolon-separated, columns located by header name. Errors never carry
//! row content, names or coordinates: at most a path, a line number and a
//! column name.

use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;

use crate::osm::Bounds;

/// One BAN address row, only the fields search needs.
#[derive(Clone, Debug, PartialEq)]
pub struct BanRow {
    pub numero: u32,
    pub rep: String,
    pub nom_voie: String,
    pub code_postal: String,
    pub code_insee: String,
    pub nom_commune: String,
    pub lon: f64,
    pub lat: f64,
    pub nom_ld: String,
}

/// Column indices found from the header line.
#[derive(Clone, Debug)]
pub struct Columns {
    numero: usize,
    rep: usize,
    nom_voie: usize,
    code_postal: usize,
    code_insee: usize,
    nom_commune: usize,
    lon: usize,
    lat: usize,
    nom_ld: usize,
}

/// Splits one line on `;`, honouring `"…"` quoting with `""` as an escaped quote.
fn split_fields(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if in_quotes => {
                if chars.peek() == Some(&'"') {
                    cur.push('"');
                    chars.next();
                } else {
                    in_quotes = false;
                }
            }
            '"' if cur.is_empty() => in_quotes = true,
            ';' if !in_quotes => fields.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    fields.push(cur);
    fields
}

impl Columns {
    /// Finds the needed columns by name. The error names the missing column only.
    pub fn from_header(header: &str) -> Result<Columns, String> {
        let names = split_fields(header.trim_start_matches('\u{feff}'));
        let find = |want: &str| {
            names
                .iter()
                .position(|n| n.trim() == want)
                .ok_or_else(|| format!("BAN header: missing column {want}"))
        };
        Ok(Columns {
            numero: find("numero")?,
            rep: find("rep")?,
            nom_voie: find("nom_voie")?,
            code_postal: find("code_postal")?,
            code_insee: find("code_insee")?,
            nom_commune: find("nom_commune")?,
            lon: find("lon")?,
            lat: find("lat")?,
            nom_ld: find("nom_ld")?,
        })
    }

    fn max_index(&self) -> usize {
        [
            self.numero,
            self.rep,
            self.nom_voie,
            self.code_postal,
            self.code_insee,
            self.nom_commune,
            self.lon,
            self.lat,
            self.nom_ld,
        ]
        .into_iter()
        .max()
        .unwrap_or(0)
    }
}

/// Parses one data line. Returns `None` for a malformed row (too few fields,
/// bad number, non-finite coordinate).
pub fn parse_line(line: &str, cols: &Columns) -> Option<BanRow> {
    let mut f = split_fields(line);
    if f.len() <= cols.max_index() {
        return None;
    }
    let lon: f64 = f[cols.lon].trim().parse().ok()?;
    let lat: f64 = f[cols.lat].trim().parse().ok()?;
    if !lon.is_finite() || !lat.is_finite() {
        return None;
    }
    let numero: u32 = f[cols.numero].trim().parse().ok()?;
    let mut take = |i: usize| std::mem::take(&mut f[i]);
    Some(BanRow {
        numero,
        rep: take(cols.rep),
        nom_voie: take(cols.nom_voie),
        code_postal: take(cols.code_postal),
        code_insee: take(cols.code_insee),
        nom_commune: take(cols.nom_commune),
        lon,
        lat,
        nom_ld: take(cols.nom_ld),
    })
}

/// Streams a `.csv.gz` or `.csv` file, appends rows inside `bounds` to `out`
/// and returns how many malformed rows were skipped. Errors name the path
/// and a line number or column only, never row content.
pub fn read(path: &Path, bounds: Bounds, out: &mut Vec<BanRow>) -> Result<usize, String> {
    let shown = path.display();
    let file = File::open(path).map_err(|e| format!("open {shown}: {}", e.kind()))?;
    let gz = path.extension().is_some_and(|e| e == "gz");
    let inner: Box<dyn Read> = if gz {
        Box::new(flate2::read::MultiGzDecoder::new(file))
    } else {
        Box::new(file)
    };
    let mut reader = BufReader::new(inner);
    let mut buf = Vec::new();
    let mut cols: Option<Columns> = None;
    let mut skipped = 0usize;
    let mut line_no = 0usize;
    loop {
        buf.clear();
        let n = reader
            .read_until(b'\n', &mut buf)
            .map_err(|e| format!("read {shown} near line {}: {}", line_no + 1, e.kind()))?;
        if n == 0 {
            break;
        }
        line_no += 1;
        let text = String::from_utf8_lossy(&buf);
        let line = text.trim_end_matches(['\n', '\r']);
        match &cols {
            None => {
                cols = Some(
                    Columns::from_header(line)
                        .map_err(|e| format!("{shown} line {line_no}: {e}"))?,
                );
            }
            Some(c) => {
                if line.is_empty() {
                    continue;
                }
                match parse_line(line, c) {
                    Some(r) if bounds.contains(r.lon, r.lat) => out.push(r),
                    Some(_) => {}
                    None => skipped += 1,
                }
            }
        }
    }
    if cols.is_none() {
        return Err(format!("{shown}: empty file, no header"));
    }
    Ok(skipped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const HEADER: &str = "id;id_fantoir;numero;rep;nom_voie;code_postal;code_insee;nom_commune;code_insee_ancienne_commune;nom_ancienne_commune;x;y;lon;lat;type_position;alias;nom_ld;libelle_acheminement;nom_afnor;source_position;source_nom_voie;certification_commune;cad_parcelles";

    fn row(numero: &str, rep: &str, voie: &str, lon: &str, lat: &str, ld: &str) -> String {
        format!(
            "63113_0001_{numero};63113_0001;{numero};{rep};{voie};63000;63113;Clermont-Ferrand;;;0;0;{lon};{lat};entrée;;{ld};CLERMONT-FERRAND;;commune;commune;1;"
        )
    }

    fn big() -> Bounds {
        Bounds {
            min_lon: 2.0,
            min_lat: 45.0,
            max_lon: 4.0,
            max_lat: 46.0,
        }
    }

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("brumie-ban-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn write_csv(name: &str, lines: &[String]) -> std::path::PathBuf {
        let p = temp_dir(name).join("a.csv");
        let mut f = File::create(&p).unwrap();
        writeln!(f, "{HEADER}").unwrap();
        for l in lines {
            writeln!(f, "{l}").unwrap();
        }
        p
    }

    #[test]
    fn parses_row() {
        let cols = Columns::from_header(HEADER).unwrap();
        let r = parse_line(
            &row("12", "bis", "Rue de l'Écluse", "3.0870", "45.7770", ""),
            &cols,
        )
        .unwrap();
        assert_eq!(r.numero, 12);
        assert_eq!(r.rep, "bis");
        assert_eq!(r.nom_voie, "Rue de l'Écluse");
        assert_eq!(r.code_postal, "63000");
        assert_eq!(r.code_insee, "63113");
        assert_eq!(r.nom_commune, "Clermont-Ferrand");
        assert_eq!(r.lon, 3.0870);
        assert_eq!(r.lat, 45.7770);
        assert_eq!(r.nom_ld, "");
    }

    #[test]
    fn quoted_fields() {
        let cols = Columns::from_header(HEADER).unwrap();
        let r = parse_line(
            &row("1", "", "\"Rue \"\"du\"\" Pont; Bas\"", "3.0", "45.5", ""),
            &cols,
        )
        .unwrap();
        assert_eq!(r.nom_voie, "Rue \"du\" Pont; Bas");
        assert_eq!(r.code_postal, "63000");
    }

    #[test]
    fn missing_column_errors() {
        let h = HEADER.replace(";lon;", ";longitude;");
        let e = Columns::from_header(&h).unwrap_err();
        assert!(e.contains("lon"));
    }

    #[test]
    fn bounds_filter() {
        let p = write_csv(
            "bounds",
            &[
                row("1", "", "Rue A", "3.0", "45.5", ""),
                row("2", "", "Rue B", "9.0", "45.5", ""),
            ],
        );
        let mut out = Vec::new();
        let bad = read(&p, big(), &mut out).unwrap();
        assert_eq!(bad, 0);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].nom_voie, "Rue A");
    }

    #[test]
    fn lieu_dit_row() {
        let cols = Columns::from_header(HEADER).unwrap();
        let r = parse_line(&row("99999", "", "", "3.0", "45.5", "Le Bourg"), &cols).unwrap();
        assert_eq!(r.numero, 99999);
        assert_eq!(r.nom_ld, "Le Bourg");
    }

    #[test]
    fn malformed_rows_counted() {
        let p = write_csv(
            "bad",
            &[
                row("1", "", "Rue A", "3.0", "45.5", ""),
                row("x", "", "Rue B", "3.0", "45.5", ""),
                "too;short".to_string(),
                row("3", "", "Rue C", "abc", "45.5", ""),
            ],
        );
        let mut out = Vec::new();
        assert_eq!(read(&p, big(), &mut out).unwrap(), 3);
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn gz_round_trip() {
        use flate2::{Compression, write::GzEncoder};
        let p = temp_dir("gz").join("a.csv.gz");
        let mut gz = GzEncoder::new(File::create(&p).unwrap(), Compression::default());
        writeln!(gz, "{HEADER}").unwrap();
        writeln!(gz, "{}", row("5", "", "Rue Blatin", "3.08", "45.78", "")).unwrap();
        gz.finish().unwrap();
        let mut out = Vec::new();
        assert_eq!(read(&p, big(), &mut out).unwrap(), 0);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].numero, 5);
    }
}
