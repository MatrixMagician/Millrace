//! Project automation: upstream sources, vendored assets, parity checklists and the parity harness.

mod inventory;
mod parity;
mod preprocess;
mod upstream;
mod vendor;

use anyhow::Result;
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "xtask")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Fetch the pinned upstream tree and print its path.
    Upstream,
    /// Copy upstream assets into vendor/upstream.
    Vendor {
        /// Fail if the vendored files differ from upstream instead of copying.
        #[arg(long)]
        check: bool,
    },
    /// Generate docs/parity/*.md from the upstream tree and docs/parity/coverage.toml.
    Inventory {
        /// Fail if the generated files are out of date instead of writing them.
        #[arg(long)]
        check: bool,
    },
    /// Boot upstream qbittorrent-nox, log in and record app/preferences.
    Parity {
        #[arg(long, default_value_t = 18080)]
        port: u16,
        /// Fail if the recorded responses differ instead of writing them.
        #[arg(long)]
        check: bool,
    },
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Upstream => {
            println!("{}", upstream::tree()?.display());
            Ok(())
        }
        Command::Vendor { check } => vendor::run(&upstream::tree()?, check),
        Command::Inventory { check } => inventory::run(&upstream::tree()?, check),
        Command::Parity { port, check } => parity::run(port, check),
    }
}
