use std::fs;
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, ensure};
use mr_engine::{AddParams, DiskIo, Endpoint, TorrentEvent, TorrentHandle, TorrentKey};
use tempfile::TempDir;

use crate::{Fixture, LIMITS, Peer, Tracker, fixtures};

/// Another peer that has a fixture's files, and the torrent to get them with.
pub struct Seed {
    pub fixture: Fixture,
    pub torrent: Vec<u8>,
    pub tracker: String,
    pub port: u16,
    handle: Arc<dyn TorrentHandle>,
    _peer: Peer,
    _files: TempDir,
}

impl Seed {
    /// Blocks until the peer is ready and the tracker knows it. `upload_limit` is in bytes per
    /// second, and 0 means no limit.
    pub fn start(name: &str, upload_limit: i32) -> Result<Self> {
        let fixture = fixtures().find(|fixture| fixture.name == name).context("unknown fixture")?;
        let files = tempfile::tempdir()?;
        let tracker = Tracker::start()?.url;
        let torrent = fixture.create(files.path(), &tracker, None)?;
        let mut peer = Peer::start(DiskIo::Default)?;
        let key = TorrentKey::new(1).context("keys start at 1")?;
        let handle = peer.add(AddParams::from_torrent(&torrent, LIMITS)?, key, files.path())?;
        let handle = handle.map_err(|failure| anyhow!("{failure:?}"))?;
        handle.set_upload_limit(upload_limit)?;
        peer.wait_for_event("seeding", key, |event| matches!(event, TorrentEvent::Finished).then_some(()))?;
        let replied = |event: &TorrentEvent| matches!(event, TorrentEvent::TrackerReply(_)).then_some(());
        peer.wait_for_event("tracker reply", key, replied)?;
        Ok(Self { fixture, torrent, tracker, port: peer.port, handle, _peer: peer, _files: files })
    }

    /// What a downloader adds.
    pub fn params(&self) -> Result<AddParams> {
        self.fixture.params(&self.torrent, &self.tracker)
    }

    /// A link that names this peer.
    pub fn magnet(&self) -> Result<String> {
        magnet(&self.torrent, self.port)
    }

    /// Connects to a downloader on this machine. One that has just stopped does not come back by
    /// itself for a minute.
    pub fn connect_to(&self, port: u16) -> Result<()> {
        connect(&*self.handle, port)
    }

    /// Checks a download. `name` gives the path below `root` for a file of the fixture.
    pub fn check_files(&self, root: &Path, name: impl Fn(&str) -> String) -> Result<()> {
        for (path, expected) in self.fixture.files() {
            let path = root.join(name(path));
            let actual = fs::read(&path).with_context(|| path.display().to_string())?;
            ensure!(actual == expected, "{} differs", path.display());
        }
        Ok(())
    }
}

/// A link to a torrent that a peer on this machine has. It names the v1 hash if there is one.
pub fn magnet(torrent: &[u8], port: u16) -> Result<String> {
    let hashes = AddParams::from_torrent(torrent, LIMITS)?.info().info_hashes;
    let hex = |hash: &[u8]| hash.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
    let topic =
        if hashes.has_v1 { format!("btih:{}", hex(&hashes.v1)) } else { format!("btmh:1220{}", hex(&hashes.v2)) };
    Ok(format!("magnet:?xt=urn:{topic}&x.pe=127.0.0.1:{port}"))
}

pub fn connect(handle: &dyn TorrentHandle, port: u16) -> Result<()> {
    Ok(handle.connect_peer(&Endpoint { address: "127.0.0.1".to_owned(), port })?)
}
