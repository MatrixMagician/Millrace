//! Metadata of magnet links that are not added.

use anyhow::{Context, Result};
use mr_core::{AddOptions, TorrentId, TorrentState};
use mr_engine::{AddParams, InfoHashes};
use mr_swarm::{LIMITS, Seed};
use tokio::time::timeout;

use crate::{PATIENCE, Rig};

#[tokio::test(flavor = "multi_thread")]
async fn metadata_arrives_without_a_torrent() -> Result<()> {
    let source = Seed::start("magnet-hybrid", 0)?;
    let rig = Rig::new("")?;
    let running = rig.start().await?;
    let magnet = source.params()?;
    let whole = AddParams::from_torrent(&source.torrent, LIMITS)?.info().info_hashes;
    let v2_only = InfoHashes { has_v1: false, ..whole };
    let (first, second) = (magnet.clone(), magnet.clone());
    let v1 = magnet.info().info_hashes;
    let (receiver, repeated, known) = running
        .call(move |session| {
            let known = |hashes: &InfoHashes, session: &mr_core::Session| session.is_known(hashes);
            let receiver = session.download_metadata(first);
            let repeated = session.download_metadata(second).is_some();
            (receiver, repeated, (known(&v1, session), known(&whole, session), known(&v2_only, session)))
        })
        .await?;
    // The link names the v1 hash only.
    assert_eq!((repeated, known), (false, (true, true, false)));
    let metadata = timeout(PATIENCE, receiver.context("the link is new")?).await??;
    assert_eq!(metadata.describe()?.info_hashes, whole);
    assert_eq!(metadata.describe()?.files.iter().filter(|file| !file.is_pad).count(), 5);
    assert!(running.handle().view().torrents.is_empty());
    assert!(!running.call(move |session| session.is_known(&whole)).await?);
    let folder = std::env::temp_dir().join(format!(".millrace/{}", TorrentId::new(&v1)));
    running.wait("an empty folder", |_| crate::is_empty(&folder).then_some(())).await?;
    running.stop().await?;
    assert_eq!(std::fs::read_dir(rig.path("test/data/BT_backup"))?.count(), 0);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn adding_the_torrent_ends_its_metadata_download() -> Result<()> {
    let source = Seed::start("magnet", 0)?;
    // At once, before the engine has the hidden torrent, and after it.
    for wait in [false, true] {
        let rig = Rig::new("")?;
        let mut running = rig.start().await?;
        let unreachable = AddParams::from_magnet(source.magnet()?.split('&').next().context("a link")?)?;
        let receiver = if wait {
            let receiver = running.call(move |session| session.download_metadata(unreachable)).await?;
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            let added = running.add(source.params()?, AddOptions::default()).await?;
            running.state(added.id, TorrentState::StalledUploading).await?;
            receiver
        } else {
            let real = source.params()?;
            let id = TorrentId::new(&real.info().info_hashes);
            let both = running.call(move |session| {
                let receiver = session.download_metadata(unreachable);
                session.add_torrent(real, &AddOptions::default()).map(|()| receiver)
            });
            let receiver = both.await??;
            running.state(id, TorrentState::StalledUploading).await?;
            receiver
        };
        assert!(timeout(PATIENCE, receiver.context("the link is new")?).await?.is_err());
        source.check_files(rig.path("test/downloads").as_std_path(), str::to_owned)?;
        assert!(!running.log_text().contains("Failed"), "{}", running.log_text());
        running.stop().await?;
    }
    Ok(())
}
