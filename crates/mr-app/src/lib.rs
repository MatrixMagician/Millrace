//! The program around the session: command line, single instance, signals and the log file.

#[cfg(feature = "stacktrace")]
mod crash;
mod events;
mod file_log;
mod import;
mod instance;
mod mail;
mod options;
mod programs;
mod run;
mod upgrade;
mod web;

pub use options::{Options, OptionsError, usage};
pub use run::{Interface, Running, run};

const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The version of upstream whose behaviour this program has.
pub const UPSTREAM_VERSION: &str = "5.3.1";
pub const UPSTREAM_API_VERSION: &str = "2.16.2";
