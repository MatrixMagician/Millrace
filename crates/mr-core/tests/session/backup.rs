//! Copies of torrent files.

use std::fs;

use anyhow::{Context, Result};
use mr_config::Utf8Path;
use mr_core::{AddOptions, AddOutcome, Event, TorrentId, TorrentState};
use mr_engine::AddParams;
use mr_swarm::{LIMITS, Seed};
use rusqlite::Connection;

use crate::{Rig, Running, fixture};

const TABLE: &str = "QBT_KeyValueDataStorage_BackupTorrentFiles";

fn id_of(torrent: &[u8]) -> Result<TorrentId> {
    Ok(TorrentId::new(&AddParams::from_torrent(torrent, LIMITS)?.info().info_hashes))
}

/// What the registry says about a torrent. The session has to be over.
fn entry(rig: &Rig, id: TorrentId) -> Option<String> {
    let registry = Connection::open(rig.path("test/data/BackupTorrentFiles.db")).ok()?;
    let query = format!("SELECT value FROM `{TABLE}` WHERE key = ?1");
    registry.query_row(&query, [id.to_string()], |row| row.get(0)).ok()
}

impl Running {
    async fn file(&self, path: &Utf8Path) -> Result<Vec<u8>> {
        self.wait(path.as_str(), |_| fs::read(path).ok()).await
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_added_file_is_copied_and_goes_with_its_torrent() -> Result<()> {
    let rig = Rig::new(
        "Session\\TorrentBackupEnabled=true\nSession\\TorrentBackupDirectory=copies\nSession\\RemoveTorrentFileBackup=true\n",
    )?;
    let mut torrent = fixture("v1").create(rig.path("source").as_std_path(), "http://127.0.0.1:9/announce", None)?;
    // A copy keeps what the engine would leave out.
    assert_eq!(torrent.pop(), Some(b'e'));
    torrent.extend(b"5:zzzzzi1ee");
    let (file, id) = (rig.path("a.torrent"), id_of(&torrent)?);
    fs::write(&file, &torrent)?;
    let mut running = rig.start().await?;
    let options = AddOptions { name: "a/b".to_owned(), stopped: Some(true), ..AddOptions::default() };
    assert_eq!(running.handle().add_source(file.as_str(), &options).await, AddOutcome::Added(id));
    running.event("added", |event| matches!(event, Event::TorrentAdded(_)).then_some(())).await?;
    let copy = rig.path("test/data/copies/a_b.torrent");
    assert_eq!(running.file(&copy).await?, torrent);

    // Another torrent of that name gets a number. It has no file, so one is written.
    let other = fixture("v1-multi").create(rig.path("other").as_std_path(), "http://127.0.0.1:9/announce", None)?;
    let second = running.add(AddParams::from_torrent(&other, LIMITS)?, options).await?.id;
    assert_eq!(second, id_of(&other)?);
    let numbered = rig.path("test/data/copies/a_b (1).torrent");
    assert_eq!(id_of(&running.file(&numbered).await?)?, second);

    running.call(move |session| session.remove(id, false)).await?;
    running.wait("removal of the copy", |_| (!copy.exists()).then_some(())).await?;
    running.stop().await?;
    assert!(numbered.exists());
    assert_eq!((entry(&rig, id), entry(&rig, second)), (None, Some("copies/a_b (1).torrent".to_owned())));
    Ok(())
}

/// The file of a v1 torrent is there with the metadata, and moves when the download is finished. With
/// a v2 part it is written then.
#[tokio::test(flavor = "multi_thread")]
async fn a_magnet_link_gets_its_file_later() -> Result<()> {
    for name in ["v1", "v2-multi", "hybrid"] {
        let source = Seed::start(name, 0)?;
        let rig = Rig::new("Session\\TorrentBackupEnabled=true\n")?;
        let mut running = rig.start().await?;
        let finished = rig.path("finished");
        let settings =
            [("FinishedTorrentBackupDirectoryEnabled", "true"), ("FinishedTorrentBackupDirectory", finished.as_str())];
        for (key, value) in settings {
            running.settings.set(&format!("BitTorrent/Session/{key}"), &value.to_owned());
        }
        let link = format!("{}&tr={}", source.magnet()?, source.tracker);
        running.handle().add_source(&link, &AddOptions::default()).await;
        let torrent = running
            .event("finished", |event| if let Event::TorrentFinished(torrent) = event { Some(torrent) } else { None })
            .await?;
        let copy = finished.join(format!("{}.torrent", torrent.name));
        let written = running.file(&copy).await.with_context(|| name.to_owned())?;
        assert_eq!(id_of(&written)?, id_of(&source.torrent)?, "{name}");
        let trackers = AddParams::from_torrent(&written, LIMITS)?.fields().trackers;
        assert!(matches!(&trackers[..], [tracker] if tracker.url == source.tracker), "{name}");
        running.state(torrent.id, TorrentState::StalledUploading).await?;
        running.stop().await?;
        assert_eq!(entry(&rig, torrent.id), Some(copy.into_string()), "{name}");
        let left = fs::read_dir(rig.path("test/data/backup")).map(Iterator::count).unwrap_or(0);
        assert_eq!(left, 0, "{name}");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn no_copies_by_default() -> Result<()> {
    let rig = Rig::new("")?;
    let mut running = rig.start().await?;
    let id = running.add_stopped(&rig, "v1", AddOptions::default()).await?;
    running.call(move |session| session.remove(id, false)).await?;
    running.stop().await?;
    assert!(!rig.path("test/data/backup").exists() && !rig.path("test/data/BackupTorrentFiles.db").exists());
    Ok(())
}
