// SPDX-License-Identifier: GPL-3.0-or-later
//! Runs Planetiler to turn an OSM extract into a PMTiles file.
//!
//! Planetiler's output is streamed straight to the terminal. It is never
//! captured or parsed, and the bounds are never printed.

use std::path::Path;
use std::process::Command;

pub struct Job<'a> {
    pub jar: &'a Path,
    pub pbf: &'a Path,
    pub bounds: &'a str,
    pub output: &'a Path,
    pub maxzoom: Option<u8>,
}

/// Argument list passed to `java`.
fn args(job: &Job) -> Vec<String> {
    let mut a = vec![
        "-Xmx8g".to_string(),
        "-jar".to_string(),
        job.jar.display().to_string(),
        format!("--osm_path={}", job.pbf.display()),
        format!("--bounds={}", job.bounds),
        format!("--output={}", job.output.display()),
        "--download".to_string(),
        "--force".to_string(),
    ];
    if let Some(z) = job.maxzoom {
        a.push(format!("--maxzoom={z}"));
    }
    a
}

pub fn run(job: &Job) -> Result<(), String> {
    let status = Command::new("java")
        .args(args(job))
        .status()
        .map_err(|e| format!("cannot run java: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("planetiler failed ({status})"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_shape() {
        let job = Job {
            jar: Path::new("p.jar"),
            pbf: Path::new("a.pbf"),
            bounds: "1,2,3,4",
            output: Path::new("o.pmtiles"),
            maxzoom: Some(12),
        };
        assert_eq!(
            args(&job),
            [
                "-Xmx8g",
                "-jar",
                "p.jar",
                "--osm_path=a.pbf",
                "--bounds=1,2,3,4",
                "--output=o.pmtiles",
                "--download",
                "--force",
                "--maxzoom=12"
            ]
        );
    }
}
