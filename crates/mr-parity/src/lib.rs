//! Replays Web API scenarios and compares the answers with those of upstream.
//!
//! A scenario in `tests/parity/scenarios/api` is a list of requests. [`replay`] sends them and returns a transcript in
//! which the tables in `normal.rs` have replaced what differs from run to run. [`differences`] compares two transcripts.

mod compare;
mod http;
mod names;
mod normal;
mod replay;
mod scenario;
mod settings;
mod site;
mod world;

pub use compare::differences;
pub use replay::{Transcript, replay};
pub use scenario::{Action, Scenario, Seeder, Step};
pub use settings::settings;
pub use site::{PASSWORD, Place, Ports, Site, TORRENTS, USER};
pub use world::World;
