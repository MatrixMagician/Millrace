//! Torrents that are looked at before they are added.

use std::fs;

use anyhow::{Context, Result};
use mr_core::{AddOptions, AddOutcome, Event};

use crate::{Rig, fixture};

#[tokio::test(flavor = "multi_thread")]
async fn a_torrent_file_goes_unless_the_user_keeps_it() -> Result<()> {
    let rig = Rig::new("\n[Core]\nAutoDeleteAddedTorrentFile=Always\n")?;
    let torrent = fixture("v1").create(rig.path("source").as_std_path(), "http://127.0.0.1:9/announce", None)?;
    let file = rig.path("a.torrent");
    let mut running = rig.start().await?;
    let options = AddOptions { stopped: Some(true), ..AddOptions::default() };

    for keeps_file in [true, false] {
        fs::write(&file, &torrent)?;
        let mut loaded = running.handle().load_source(file.as_str()).await.context("a valid file")?;
        loaded.keeps_file = keeps_file;
        running.handle().discard(loaded);
        assert_eq!(file.exists(), keeps_file);
    }
    assert!(running.handle().view().torrents.is_empty());

    fs::write(&file, &torrent)?;
    let mut loaded = running.handle().load_source(file.as_str()).await.context("a valid file")?;
    loaded.keeps_file = true;
    assert!(matches!(running.handle().add_loaded(loaded, &options).await, AddOutcome::Added(_)));
    running.event("added", |event| matches!(event, Event::TorrentAdded(_)).then_some(())).await?;
    assert!(file.exists());

    let loaded = running.handle().load_source(file.as_str()).await.context("a valid file")?;
    assert_eq!(running.handle().add_loaded(loaded, &options).await, AddOutcome::Duplicate);
    assert!(!file.exists());
    running.stop().await
}

#[tokio::test(flavor = "multi_thread")]
async fn only_named_sources_are_announced() -> Result<()> {
    let rig = Rig::new("")?;
    let torrent = fixture("v1").create(rig.path("source").as_std_path(), "http://127.0.0.1:9/announce", None)?;
    let (file, broken) = (rig.path("a.torrent"), rig.path("broken.torrent"));
    fs::write(&file, &torrent)?;
    fs::write(&broken, "nothing")?;
    let mut running = rig.start().await?;
    let options = AddOptions { stopped: Some(true), ..AddOptions::default() };
    let news = |event| match event {
        Event::SourceAdded { source, torrent } => Some((source, Ok(torrent.id))),
        Event::SourceRefused { source, reason } => Some((source, Err(reason))),
        _ => None,
    };

    // The first has no name, so the news starts with the second.
    let id = running.add_stopped(&rig, "v2", AddOptions::default()).await?;
    assert_eq!(running.handle().add_source(broken.as_str(), &options).await, AddOutcome::Refused);
    let (source, outcome) = running.event("refused", news).await?;
    assert_eq!(source, broken);
    assert!(outcome.is_err_and(|reason| !reason.is_empty()));
    assert!(matches!(running.handle().add_source(file.as_str(), &options).await, AddOutcome::Added(_)));
    let (source, outcome) = running.event("added", news).await?;
    assert_eq!(source, file);
    assert!(outcome.is_ok_and(|added| added != id));
    running.stop().await
}
