//! A BitTorrent swarm on the loopback interface, for tests and the parity harness.

mod fixture;
mod http;
mod peer;
mod seed;
mod tracker;

pub use fixture::{Fixture, fixtures};
pub use http::FileServer;
pub use peer::{LIMITS, Peer};
pub use seed::{Seed, connect, magnet};
pub use tracker::Tracker;
