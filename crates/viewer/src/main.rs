// SPDX-License-Identifier: GPL-3.0-or-later
//! `brumie-viewer <pack> [--key <pub-file> --key-id <u8>]`: a desktop window
//! that verifies a signed `.brumiepack` and draws its map.

mod adapter;
mod app;
mod overlay;
mod pack_source;
mod routing_ui;
#[allow(dead_code)] // wired into the window in the next task
mod search_ui;

use clap::Parser;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(version, about = "Desktop viewer for signed Brumie packs")]
struct Cli {
    /// The `.brumiepack` file to open.
    pack: PathBuf,
    /// Extra public key file (32 raw bytes), for development packs.
    #[arg(long, requires = "key_id")]
    key: Option<PathBuf>,
    /// Key id the extra key is registered under.
    #[arg(long, requires = "key")]
    key_id: Option<u8>,
}

fn run(cli: Cli) -> Result<(), String> {
    let mut extra = Vec::new();
    if let (Some(path), Some(id)) = (&cli.key, cli.key_id) {
        extra.push((id, pack_source::read_public_key(path)?));
    }
    // A rejected pack never opens a window.
    let pack = pack_source::load_pack(&cli.pack, &extra)?;
    app::App::new(pack).run()
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(reason) => {
            eprintln!("brumie-viewer: {reason}");
            ExitCode::FAILURE
        }
    }
}
