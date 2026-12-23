use std::path::PathBuf;

use anyhow::Result;

use crate::Seeder;

pub const USER: &str = "admin";
pub const PASSWORD: &str = "parity-harness";

/// The names and the torrent IDs of the fixtures.
pub const TORRENTS: &[(&str, &str)] = &[
    ("v1", "82fedc2d5cde21e83894b38534a26d02d00dc323"),
    ("v1-multi", "b46b171d871db536974e0890275a40f8ca9498a1"),
    ("v2", "9e10cb9aa6293f55a3cffd1934dc64a9b37904c0"),
    ("v2-multi", "1cb5a9fd895326f9c94da80ec3433840c01ff520"),
    ("hybrid", "651cdc181aea54a17a9647615711404cc1f7ad82"),
    ("hybrid-multi-padded", "333ce06f2de6fc0afdb31c8b6544b1b7beda45a6"),
    ("private", "5c28962be865eaebf78752d4aca6cb7539c213c0"),
    ("web-seed", "8cb87e5271ee0b84875d77c26db8652dae56298f"),
    ("web-seed-multi", "6cc2145960d2281a16399a8140d60906559fb577"),
    ("magnet", "266461b15740e8a191a433a44161a72a23b13eb8"),
    ("magnet-v2", "04dfdc6fcb15ea7e976972faf9c505bafd54ba16"),
    ("magnet-hybrid", "dae6c4d4079905203c1fa3f3193060db5ed41211"),
];

/// Ports on 127.0.0.1. All of them have five digits, so that they can be found in texts.
#[derive(Clone, Copy, Debug)]
pub struct Ports {
    pub web: u16,
    pub torrents: u16,
    pub ssl_torrents: u16,
    pub seeder: u16,
    pub world: u16,
}

/// Where one of the two programs runs.
#[derive(Clone, Debug)]
pub struct Site {
    /// The directory of the application below the profile.
    pub application: &'static str,
    pub profile: PathBuf,
    /// `tests/parity/fixtures`.
    pub fixtures: PathBuf,
    pub ports: Ports,
}

impl Site {
    /// The container of upstream, which has the loopback interface for itself.
    pub fn upstream(fixtures: PathBuf) -> Self {
        let ports = Ports { web: 28080, torrents: 26881, ssl_torrents: 26882, seeder: 26883, world: 26884 };
        Self { application: "qBittorrent", profile: "/profile".into(), fixtures, ports }
    }
}

/// What a scenario needs besides the network.
pub trait Place {
    /// Waits until the program has ended and starts it again.
    fn restart(&mut self) -> Result<()>;

    /// Starts another peer on `Ports::seeder` with content from `<profile>/content`.
    fn start_seeder(&mut self, seeder: &Seeder) -> Result<()>;
}
