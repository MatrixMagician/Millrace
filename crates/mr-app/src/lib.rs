//! The program around the session: command line, single instance, signals and the log file.

mod file_log;
mod import;
mod instance;
mod options;
mod run;
mod upgrade;

pub use options::{Options, OptionsError, usage};
pub use run::run;

/// The version of upstream whose behaviour this program has.
pub const UPSTREAM_VERSION: &str = "v5.3.1";
