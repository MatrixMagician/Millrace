//! A BitTorrent swarm on the loopback interface, for tests and the parity harness.

mod fixture;
mod http;
mod peer;
mod tracker;

pub use fixture::{Fixture, fixtures};
pub use http::FileServer;
pub use peer::{LIMITS, Peer};
pub use tracker::Tracker;
