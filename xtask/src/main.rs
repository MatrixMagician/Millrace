//! Project automation: upstream sources, vendored assets, parity checklists and the parity harness.

mod api;
mod install;
mod inventory;
mod parity;
mod preferences;
mod preprocess;
mod states;
mod translations;
mod upstream;
mod vendor;

use std::path::PathBuf;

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
    /// Take a profile from upstream to Millrace and back.
    CrossProfile {
        #[arg(long, default_value_t = 18085)]
        port: u16,
    },
    /// Record what upstream makes of old settings files.
    RecordUpgrades,
    /// Record the states upstream reports for the scenarios in tests/parity/scenarios.
    RecordStates {
        /// The first of one port per scenario.
        #[arg(long, default_value_t = 18100)]
        port: u16,
    },
    /// Record what upstream answers to the scenarios in tests/parity/scenarios/api.
    RecordApi {
        /// Fail if the recorded answers differ instead of writing them.
        #[arg(long)]
        check: bool,
        /// How many scenarios run at the same time.
        #[arg(long, default_value_t = 8)]
        jobs: usize,
        /// The scenarios. All of them if none is named.
        names: Vec<String>,
    },
    /// List the actions and parameters of the Web API that no scenario sends.
    CoverageApi,
    /// Record what upstream makes of requests to app/setPreferences, for the tests of mr-webapi.
    RecordPreferences {
        #[arg(long, default_value_t = 18086)]
        port: u16,
    },
    /// Record a profile that upstream wrote, for the tests of mr-core.
    RecordProfile {
        #[arg(long, default_value_t = 18084)]
        port: u16,
    },
    /// Record the database that upstream makes of that profile.
    RecordDatabase {
        #[arg(long, default_value_t = 18087)]
        port: u16,
    },
    /// Record what is in the `.qm` files that Qt made of upstream's translations.
    RecordTranslations { folder: PathBuf },
    /// Install the built programs with their desktop entry, icons, man pages and systemd unit.
    Install {
        #[arg(long, default_value = "/usr/local")]
        prefix: PathBuf,
        /// A folder that stands for the root of the file system, to make a package.
        #[arg(long)]
        destdir: Option<PathBuf>,
        /// The folder with the built programs.
        #[arg(long, default_value = "target/release")]
        binaries: PathBuf,
        /// Install one program without the files of the other.
        #[arg(long)]
        only: Option<install::Program>,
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
        Command::CrossProfile { port } => parity::cross_profile(port),
        Command::RecordUpgrades => parity::record_upgrades(),
        Command::RecordStates { port } => states::record(port),
        Command::RecordApi { check, jobs, names } => api::record(&names, jobs, check),
        Command::CoverageApi => api::coverage(),
        Command::RecordPreferences { port } => preferences::record(port),
        Command::RecordProfile { port } => parity::record_profile(port),
        Command::RecordDatabase { port } => parity::record_database(port),
        Command::RecordTranslations { folder } => translations::record(&folder),
        Command::Install { prefix, destdir, binaries, only } => {
            install::run(&install::Places { prefix, destdir, binaries, only })
        }
    }
}
