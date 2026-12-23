//! Every fixture torrent downloads from the local swarm, byte for byte.

use std::fs;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, ensure};
use mr_engine::{AddParams, DiskIo, TorrentEvent, TorrentFlags, TorrentKey};
use mr_swarm::{FileServer, Fixture, LIMITS, Peer, Tracker, fixtures};

const KEY: TorrentKey = match TorrentKey::new(7) {
    Some(key) => key,
    None => panic!("keys start at 1"),
};

fn finished(event: &TorrentEvent) -> Option<()> {
    matches!(event, TorrentEvent::Finished).then_some(())
}

fn download(fixture: Fixture, disk_io: DiskIo) -> Result<()> {
    let (source, target) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let tracker = Tracker::start()?;
    let server = fixture.web_seed.then(|| FileServer::start(source.path().to_owned())).transpose()?;
    let web_seed = server
        .map(|server| if fixture.files().count() == 1 { format!("{}single.bin", server.url) } else { server.url });
    let torrent = fixture.create(source.path(), &tracker.url, web_seed.as_deref())?;

    let mut seeder = Peer::start(disk_io)?;
    if !fixture.web_seed {
        seeder
            .add(AddParams::from_torrent(&torrent, LIMITS)?, KEY, source.path())?
            .map_err(|failure| anyhow!("{failure:?}"))?;
        seeder.wait_for_event("seeding", KEY, finished)?;
        seeder.wait_for_event("tracker reply", KEY, |event| {
            matches!(event, TorrentEvent::TrackerReply(_)).then_some(())
        })?;
    }

    let mut leecher = Peer::start(disk_io)?;
    let handle = leecher
        .add(fixture.params(&torrent, &tracker.url)?, KEY, target.path())?
        .map_err(|failure| anyhow!("{failure:?}"))?;
    leecher.wait_for_event("finished download", KEY, finished)?;

    for (path, expected) in fixture.files() {
        let file = target.path().join(path);
        // libtorrent 2.1 can report the end of a download a moment before the last blocks are on the disk.
        let deadline = Instant::now() + Duration::from_secs(2);
        while fs::read(&file).ok().as_ref() != Some(&expected) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(1));
        }
        let actual = fs::read(&file).with_context(|| path.to_owned())?;
        ensure!(actual == expected, "{path} differs from the source");
    }
    let expected = AddParams::from_torrent(&torrent, LIMITS)?;
    let status = handle.status()?;
    ensure!(handle.key() == Some(KEY), "the key changed to {:?}", handle.key());
    ensure!(status.info_hashes == expected.info().info_hashes, "info-hashes differ");
    ensure!(!TorrentFlags::from_bits_retain(status.flags).contains(TorrentFlags::PAUSED), "the torrent is paused");
    let metadata = handle.metadata()?.context("no metadata after the download")?;
    ensure!(metadata.info_section() == expected.metadata().context("no metadata")?.info_section(), "metadata differs");
    Ok(())
}

/// Runs every fixture at once and reports all failures by name.
fn download_all(disk_io: DiskIo) {
    let runs: Vec<_> =
        fixtures().map(|fixture| (fixture.name, thread::spawn(move || download(fixture, disk_io)))).collect();
    assert_eq!(runs.len(), 12);
    let failures: Vec<_> = runs
        .into_iter()
        .filter_map(|(name, run)| run.join().expect("no panic").err().map(|error| format!("{name}: {error:#}")))
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n\n"));
}

#[test]
fn default_disk_io() {
    download_all(DiskIo::Default);
}

#[test]
fn mmap_disk_io() {
    download_all(DiskIo::Mmap);
}

#[test]
fn posix_disk_io() {
    download_all(DiskIo::Posix);
}

#[test]
fn pread_disk_io() {
    download_all(DiskIo::Pread);
}
