//! A BitTorrent swarm on the loopback interface, for tests and the parity harness.

mod crash;
mod fixture;
mod http;
mod peer;
mod port;
mod seed;
mod tracker;

pub use crash::crash_main_thread;
pub use fixture::{Fixture, fixtures};
pub use http::FileServer;
pub use peer::{LIMITS, Peer};
pub use port::free_port;
pub use seed::{Seed, connect, magnet};
pub use tracker::Tracker;
