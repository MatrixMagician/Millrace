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
