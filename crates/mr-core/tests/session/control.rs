//! What changed settings do to the running session.

use std::fs;
use std::sync::Arc;

use anyhow::{Context, Result};
use mr_config::{Value, Variant};
use mr_core::{
    AddOptions, CategoryOptions, CreatorParams, Event, OperatingMode, Tag, TorrentCreator, TorrentId, TorrentState,
    TorrentView, TrackerState,
};
use mr_engine::{AddParams, TorrentFormat};
use mr_swarm::{LIMITS, Seed};

use crate::tracker_list::serve_once;
use crate::{Rig, Running, fixture};

const KEY: &str = "BitTorrent/Session/";

impl Running {
    async fn set(&self, values: &[(&str, &str)]) -> Result<()> {
        for (key, value) in values {
            self.settings.set(&format!("{KEY}{key}"), &(*value).to_owned());
        }
        self.call(|session| session.apply_settings()).await
    }

    async fn at(&self, id: TorrentId, path: &mr_config::Utf8Path) -> Result<()> {
        self.until(id, path.as_str(), |torrent| torrent.location == path).await.map(drop)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn new_default_paths_move_automatic_torrents() -> Result<()> {
    let rig = Rig::new(
        "Session\\DisableAutoTMMByDefault=false\nSession\\DisableAutoTMMTriggers\\DefaultSavePathChanged=false\n",
    )?;
    let mut running = rig.start().await?;
    let plain = running.add_stopped(&rig, "v1", AddOptions::default()).await?;
    let options = AddOptions { category: "films".to_owned(), ..AddOptions::default() };
    let filed = running.add_stopped(&rig, "v1-multi", options).await?;
    let options = AddOptions { save_path: rig.path("own"), ..AddOptions::default() };
    let manual = running.add_stopped(&rig, "v2", options).await?;

    running.set(&[("DefaultSavePath", rig.path("new").as_str())]).await?;
    assert_eq!(running.torrent(plain)?.save_path, rig.path("new"));
    running.at(plain, &rig.path("new")).await?;
    running.at(filed, &rig.path("new/films")).await?;
    running.set(&[("TempPathEnabled", "true"), ("TempPath", rig.path("part").as_str())]).await?;
    assert_eq!(running.torrent(filed)?.download_path, rig.path("part/films"));
    running.at(plain, &rig.path("part")).await?;
    running.at(filed, &rig.path("part/films")).await?;
    let torrent = running.torrent(manual)?;
    assert_eq!((&torrent.save_path, &torrent.location), (&rig.path("own"), &rig.path("own")));
    running.stop().await
}

/// Upstream's default for the trigger.
#[tokio::test(flavor = "multi_thread")]
async fn new_default_paths_leave_files_in_place() -> Result<()> {
    let rig = Rig::new("Session\\DisableAutoTMMByDefault=false\n")?;
    let mut running = rig.start().await?;
    let absolute = CategoryOptions { save_path: rig.path("films"), ..CategoryOptions::default() };
    running.call(|session| session.add_category("films", absolute)).await?;
    let plain = running.add_stopped(&rig, "v1", AddOptions::default()).await?;
    let options = AddOptions { category: "films".to_owned(), ..AddOptions::default() };
    let filed = running.add_stopped(&rig, "v1-multi", options).await?;

    running.set(&[("DefaultSavePath", rig.path("new").as_str())]).await?;
    let torrent = running.torrent(plain)?;
    let old = rig.path("test/downloads");
    assert_eq!((torrent.is_auto_tmm, &torrent.save_path, &torrent.location), (false, &old, &old));
    let torrent = running.torrent(filed)?;
    assert_eq!((torrent.is_auto_tmm, &torrent.save_path), (true, &rig.path("films")));
    running.stop().await?;

    let running = rig.start().await?;
    assert_eq!(running.torrent(plain)?.save_path, old);
    running.stop().await
}

#[tokio::test(flavor = "multi_thread")]
async fn names_of_incomplete_files_follow_the_settings() -> Result<()> {
    let rig = Rig::new("")?;
    let mut running = rig.start().await?;
    let options = AddOptions { file_priorities: vec![1, 1, 0, 1, 1], ..AddOptions::default() };
    let id = running.add_stopped(&rig, "v1-multi", options).await?;
    let disk = |torrent: &mr_core::TorrentView| {
        torrent.files.iter().take(3).map(|file| file.disk_path.to_string()).collect::<Vec<_>>()
    };
    running.set(&[("AddExtensionToIncompleteFiles", "true"), ("UseUnwantedFolder", "true")]).await?;
    let expected = ["multi/a.bin.!qB", "multi/empty", "multi/.unwanted/one.!qB"];
    running.until(id, "new names", |torrent| disk(torrent) == expected).await?;
    running.set(&[("AddExtensionToIncompleteFiles", "false"), ("UseUnwantedFolder", "false")]).await?;
    running.until(id, "old names", |torrent| disk(torrent) == ["multi/a.bin", "multi/empty", "multi/one"]).await?;
    running.stop().await
}

/// A file without the extension takes the place of the incomplete one before a check, unless nobody wants it.
#[tokio::test(flavor = "multi_thread")]
async fn a_check_finds_files_without_the_extension() -> Result<()> {
    let rig = Rig::new("")?;
    let mut running = rig.start().await?;
    let options = AddOptions { file_priorities: vec![1, 1, 0, 1, 1], ..AddOptions::default() };
    let id = running.add_stopped(&rig, "v1-multi", options).await?;
    let folder = rig.path("test/downloads/multi");
    let (complete, incomplete) = (folder.join("a.bin"), folder.join("a.bin.!qB"));
    let adopted = |_: &mr_core::CoreHandle| (incomplete.exists() && !complete.exists()).then_some(());
    fs::create_dir_all(&folder)?;

    // The names change while the torrent is there.
    running.set(&[("AddExtensionToIncompleteFiles", "true")]).await?;
    running.until(id, "extension", |torrent| torrent.files[2].disk_path.as_str() == "multi/one.!qB").await?;
    fs::write(&complete, "other data")?;
    fs::write(folder.join("one"), "x")?;
    running.call(move |session| session.recheck(id)).await?;
    running.wait("adopted file", adopted).await?;
    assert!(folder.join("one").exists() && !folder.join("one.!qB").exists());
    running.until(id, "end of the check", |torrent| torrent.is_stopped).await?;
    running.stop().await?;

    // The names come with the torrent.
    fs::rename(&incomplete, &complete)?;
    let running = rig.start().await?;
    running.wait("adopted file after a restart", adopted).await?;

    // A file that lost the extension keeps its name.
    running.set(&[("AddExtensionToIncompleteFiles", "false")]).await?;
    running.until(id, "no extension", |torrent| torrent.files[0].disk_path.as_str() == "multi/a.bin").await?;
    fs::copy(rig.path("source/multi/a.bin"), &complete)?;
    running.call(move |session| session.recheck(id)).await?;
    running.until(id, "found data", |torrent| torrent.files[0].progress > 0.0).await?;
    assert!(complete.exists() && !incomplete.exists());
    running.stop().await
}

/// The engine pauses a torrent that leaves the check it waits for.
#[tokio::test(flavor = "multi_thread")]
async fn a_check_asked_for_during_the_check_at_the_start_ends() -> Result<()> {
    let rig = Rig::new("")?;
    let mut running = rig.start().await?;
    let id = running.add_stopped(&rig, "v1-multi", AddOptions::default()).await?;
    fs::create_dir_all(rig.path("test/downloads/multi"))?;
    fs::copy(rig.path("source/multi/a.bin"), rig.path("test/downloads/multi/a.bin"))?;
    running.call(move |session| session.recheck(id)).await?;
    running.stop().await?;

    let running = rig.start().await?;
    running.call(move |session| session.recheck(id)).await?;
    running.until(id, "end of the check", |torrent| torrent.is_stopped && torrent.progress > 0.0).await?;
    running.stop().await
}

#[tokio::test(flavor = "multi_thread")]
async fn limits_and_switches_show_at_once() -> Result<()> {
    let rig = Rig::new("Session\\AlternativeGlobalUPSpeedLimit=7\n")?;
    let running = rig.start().await?;
    let status = |running: &Running| running.handle().view().status.clone();
    let before = status(&running);
    assert_eq!((before.download_limit, before.is_queueing, before.is_paused), (0, false, false));
    assert_eq!(before.refresh_interval_ms, 100);

    running.call(|session| session.set_speed_limits(false, Some(5000), None)).await?;
    assert_eq!((status(&running).download_limit, status(&running).upload_limit), (4096, 0));
    running.call(|session| session.set_speed_limits(true, Some(1), None)).await?;
    assert_eq!(status(&running).download_limit, 4096);
    running.call(|session| session.use_alternative_limits(true)).await?;
    let limits = status(&running);
    assert_eq!((limits.uses_alternative_limits, limits.download_limit, limits.upload_limit), (true, 1024, 7168));

    running.set(&[("QueueingSystemEnabled", "true"), ("RefreshInterval", "60000"), ("DHTEnabled", "true")]).await?;
    assert_eq!((status(&running).is_queueing, status(&running).refresh_interval_ms), (true, 60000));
    let log = running.log_text();
    assert!(log.contains("Distributed Hash Table (DHT) support: ON"), "{log}");
    assert_eq!(log.matches("Trying to listen on").count(), 1, "{log}");
    running.set(&[("Port", "26883"), ("PeXEnabled", "false"), ("DHTEnabled", "false")]).await?;
    let log = running.log_text();
    assert_eq!(log.matches("Trying to listen on the following list of IP addresses: \"127.0.0.1:26883\"").count(), 1);
    assert!(log.contains("Restart is required to toggle Peer Exchange (PeX) support"), "{log}");

    running.call(|session| session.pause()).await?;
    assert!(status(&running).is_paused);
    running.call(|session| session.resume()).await?;
    assert!(!status(&running).is_paused);
    running.stop().await?;
    let running = rig.start().await?;
    let after = status(&running);
    assert_eq!((after.uses_alternative_limits, after.download_limit, after.is_queueing), (true, 1024, true));
    running.stop().await
}

#[tokio::test(flavor = "multi_thread")]
async fn share_limits_of_the_session_and_the_category_reach_the_torrent() -> Result<()> {
    let rig = Rig::new("")?;
    let mut running = rig.start().await?;
    let options = AddOptions { category: "a/b".to_owned(), ..AddOptions::default() };
    let id = running.add_stopped(&rig, "v1", options).await?;
    let ratio = |running: &Running| running.torrent(id).map(|torrent| torrent.effective_share_limits.ratio);
    assert_eq!(ratio(&running)?, -1.0);
    running.set(&[("GlobalMaxRatio", "3")]).await?;
    assert_eq!(ratio(&running)?, 3.0);
    let mut options = CategoryOptions::default();
    options.share_limits.ratio = 2.0;
    running.call(|session| session.edit_category("a", options)).await?;
    assert_eq!(ratio(&running)?, 2.0);
    assert_eq!(running.torrent(id)?.share_limits.ratio, -2.0);
    running.stop().await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_banned_peer_is_refused_and_logged() -> Result<()> {
    let source = Seed::start("v1", 0)?;
    let rig = Rig::new("")?;
    let mut running = rig.start().await?;
    running.settings.set("State/BannedIPs", &vec!["10.1.2.3/8".to_owned(), "nonsense".to_owned()]);
    running.call(|session| session.apply_settings()).await?;
    let address = "127.0.0.1".parse()?;
    running.call(move |session| session.ban(address)).await?;
    let banned = |running: &Running| running.settings.get("State/BannedIPs", Vec::<String>::new());
    assert_eq!(banned(&running), ["10.0.0.0 - 10.255.255.255", "127.0.0.1"]);
    let text =
        "Rejected invalid IP address range while applying the list of banned IP addresses. IP range: \"nonsense\"";
    assert!(running.log_text().contains(text));

    let id = running.add(source.params()?, AddOptions::default()).await?.id;
    let peer = running.wait("refused peer", |_| running.log.peers_since(None).into_iter().next()).await?;
    assert_eq!((peer.address.as_str(), peer.blocked, peer.reason.as_str()), ("127.0.0.1", true, "IP filter"));
    assert_eq!(running.torrent(id)?.progress, 0.0);
    running.stop().await?;

    // The ban holds in the next run too.
    let running = rig.start().await?;
    source.connect_to(26884).ok();
    running.call(move |session| session.reannounce(id, None)).await?;
    running.wait("refused peer", |_| running.log.peers_since(None).into_iter().next()).await?;
    running.settings.set("State/BannedIPs", &Vec::<String>::new());
    running.call(move |session| session.apply_settings()).await?;
    running.call(move |session| session.stop(id) && session.start(id, OperatingMode::AutoManaged)).await?;
    running.state(id, TorrentState::StalledUploading).await?;
    running.stop().await
}

#[tokio::test(flavor = "multi_thread")]
async fn additional_trackers_go_to_public_torrents() -> Result<()> {
    let rig = Rig::new("")?;
    let mut running = rig.start().await?;
    running.set(&[("AddTrackersEnabled", "true"), ("AdditionalTrackers", "http://x/\n\nhttp://y/")]).await?;
    let list = |running: &Running, id| -> Result<Vec<(String, u8)>> {
        Ok(running.torrent(id)?.trackers.iter().map(|tracker| (tracker.url.clone(), tracker.tier)).collect())
    };
    let own = ("http://127.0.0.1:9/announce".to_owned(), 0);
    let public = running.add_stopped(&rig, "v1", AddOptions::default()).await?;
    assert_eq!(list(&running, public)?, [own.clone(), ("http://x/".to_owned(), 1), ("http://y/".to_owned(), 2)]);
    let private = running.add_stopped(&rig, "private", AddOptions::default()).await?;
    assert_eq!(list(&running, private)?, [own]);
    running.stop().await
}

#[tokio::test(flavor = "multi_thread")]
async fn duplicates_bring_their_trackers() -> Result<()> {
    let rig = Rig::new("MergeTrackersEnabled=true\n")?;
    let mut running = rig.start().await?;
    let id = running.add_stopped(&rig, "v1", AddOptions::default()).await?;
    let magnet = running.torrent(id)?.magnet_uri() + "&tr=http%3A%2F%2Fnew%2F&tr=ftp%3A%2F%2Fbad%2F";
    let outcome = running.handle().add_source(&magnet, &AddOptions::default()).await;
    assert_eq!(outcome, mr_core::AddOutcome::Duplicate);
    let urls: Vec<_> = running.torrent(id)?.trackers.iter().map(|tracker| tracker.url.clone()).collect();
    assert_eq!(urls, ["http://127.0.0.1:9/announce", "http://new/"]);
    let text = format!(
        "Detected an attempt to add a duplicate torrent. Source: {magnet}. Existing torrent: \"single.bin\". Torrent infohash: {id}. Result: Trackers are merged from new source"
    );
    assert!(running.log_text().contains(&text), "{}", running.log_text());
    running.stop().await
}

/// The session tells its trackers that it stops, and this one does not answer.
#[tokio::test(flavor = "multi_thread")]
async fn the_end_waits_no_longer_than_the_user_wants() -> Result<()> {
    for (settings, text) in [
        ("", "BitTorrent session successfully finished."),
        ("Session\\ShutdownTimeout=0\n", "Session shutdown timed out."),
    ] {
        let (tracker, _) = serve_once("d8:intervali1800e5:peers0:e")?;
        let rig = Rig::new(settings)?;
        let mut running = rig.start().await?;
        let torrent = fixture("v1").create(rig.path("complete").as_std_path(), &tracker, None)?;
        let options = AddOptions { save_path: rig.path("complete"), ..AddOptions::default() };
        let id = running.add(AddParams::from_torrent(&torrent, LIMITS)?, options).await?.id;
        let is_working = |torrent: &TorrentView| torrent.trackers[0].status.state == TrackerState::Working;
        running.until(id, "answer of the tracker", is_working).await?;
        let log = Arc::clone(&running.log);
        running.stop().await?;
        assert_eq!(log.since(None).pop().map(|message| message.text).as_deref(), Some(text));
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn the_filter_file_can_be_read_again() -> Result<()> {
    let rig = Rig::new("")?;
    let running = rig.start().await?;
    let file = rig.path("filter.p2p");
    for rules in [1, 2] {
        fs::write(
            &file,
            "some:1.0.0.0-1.0.0.9\nmore:2.0.0.0-2.0.0.9\n".lines().take(rules).collect::<Vec<_>>().join("\n"),
        )?;
        assert_eq!(running.core.handle.reload_ip_filter(file.clone()).await, Some(rules));
    }
    assert!(running.settings.get(&format!("{KEY}IPFilteringEnabled"), false));
    running.stop().await
}

#[tokio::test(flavor = "multi_thread")]
async fn tags_belong_to_the_session() -> Result<()> {
    let rig = Rig::new("")?;
    let mut running = rig.start().await?;
    let tag = Tag::new("x").context("a tag")?;
    let options = AddOptions { tags: [tag.clone()].into(), ..AddOptions::default() };
    let id = running.add_stopped(&rig, "v1", options).await?;
    let other = Tag::new("y").context("a tag")?;
    let new = other.clone();
    assert_eq!(running.call(move |s| (s.create_tag(&new), s.create_tag(&new))).await?, (true, false));
    let gone = tag.clone();
    assert_eq!(running.call(move |s| (s.delete_tag(&gone), s.delete_tag(&gone))).await?, (true, false));
    let removed = running.event("removed tag", |event| match event {
        Event::TagRemoved(tag) => Some(tag),
        _ => None,
    });
    assert_eq!(removed.await?, tag);
    assert!(running.torrent(id)?.tags.is_empty());
    running.stop().await?;
    let running = rig.start().await?;
    assert_eq!(running.handle().view().tags.iter().collect::<Vec<_>>(), [&other]);
    assert_eq!(running.settings.get(&format!("{KEY}Tags"), Vec::<String>::new()), ["y"]);
    assert!(running.torrent(id)?.tags.is_empty());
    running.stop().await
}

#[tokio::test(flavor = "multi_thread")]
async fn statistics_outlive_the_session() -> Result<()> {
    let source = Seed::start("v1", 0)?;
    let rig = Rig::new("")?;
    // What upstream wrote for 1 and 2 bytes, with a value that is not ours.
    let data = rig.path("test/config/test-data.conf");
    fs::write(
        &data,
        "[Stats]\nAllStats=@Variant(\\0\\0\\0\\x1c\\0\\0\\0\\x2\\0\\0\\0\\x12\\0\\x41\\0l\\0l\\0t\\0i\\0m\\0\\x65\\0\\x44\\0L\\0\\0\\0\\x4\\0\\0\\0\\0\\0\\0\\0\\x1\\0\\0\\0\\x12\\0\\x41\\0l\\0l\\0t\\0i\\0m\\0\\x65\\0U\\0L\\0\\0\\0\\x4\\0\\0\\0\\0\\0\\0\\0\\x2)\nOther=kept\n",
    )?;
    let mut running = rig.start().await?;
    let status = |running: &Running| running.handle().view().status.clone();
    let id = running.add(source.params()?, AddOptions::default()).await?.id;
    running.state(id, TorrentState::StalledUploading).await?;
    let downloaded =
        |handle: &mr_core::CoreHandle| (handle.view().status.total_payload_download >= 1_500_000).then_some(());
    running.wait("statistics", downloaded).await?;
    let first = status(&running);
    assert!(first.is_listening && first.all_time_download > first.total_payload_download, "{first:?}");
    assert!(first.all_time_upload > 2, "{first:?}");
    assert!(first.free_disk_space > 0, "{first:?}");
    running.stop().await?;
    assert!(fs::read_to_string(&data)?.contains("Other=kept"));

    let running = rig.start().await?;
    let known = |handle: &mr_core::CoreHandle| (handle.view().status.all_time_download > 0).then_some(());
    running.wait("statistics", known).await?;
    let second = status(&running);
    assert!(second.all_time_download >= first.all_time_download, "{second:?}");
    assert!(second.total_payload_download < 1_500_000, "{second:?}");
    running.stop().await
}

/// What a session does with stored totals, after a small download.
async fn totals_after_a_download(stored: &str) -> Result<(mr_core::SessionStatus, String)> {
    let source = Seed::start("v1", 0)?;
    let rig = Rig::new("")?;
    let data = rig.path("test/config/test-data.conf");
    fs::write(&data, format!("[Stats]\nAllStats={stored}\n"))?;
    let mut running = rig.start().await?;
    let id = running.add(source.params()?, AddOptions::default()).await?.id;
    running.state(id, TorrentState::StalledUploading).await?;
    let downloaded =
        |handle: &mr_core::CoreHandle| (handle.view().status.total_payload_download >= 1_500_000).then_some(());
    running.wait("statistics", downloaded).await?;
    let status = running.handle().view().status.clone();
    running.stop().await?;
    Ok((status, fs::read_to_string(&data)?))
}

#[tokio::test(flavor = "multi_thread")]
async fn totals_of_an_older_qbittorrent_count() -> Result<()> {
    // Until 4.4 they were unsigned. 1 and 2 TiB.
    let stored = r"@Variant(\0\0\0\x1c\0\0\0\x2\0\0\0\x12\0\x41\0l\0l\0t\0i\0m\0\x65\0\x44\0L\0\0\0\x5\0\0\x1\0\0\0\0\0\0\0\0\x12\0\x41\0l\0l\0t\0i\0m\0\x65\0U\0L\0\0\0\x5\0\0\x2\0\0\0\0\0)";
    let (status, _) = totals_after_a_download(stored).await?;
    let known = (status.all_time_download >> 40, status.all_time_upload >> 40);
    assert_eq!(known, (1, 2), "{status:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn totals_that_cannot_be_read_are_never_overwritten() -> Result<()> {
    let stored = r"@Variant(\0\0\0\x1c\0\0\0\x1\0\0\0\x2\0Z\0\0\0\x7f)";
    let (_, written) = totals_after_a_download(stored).await?;
    assert!(written.contains(stored), "{written}");
    Ok(())
}

/// A torrent whose trackers and limits change while the engine takes it back.
#[tokio::test(flavor = "multi_thread")]
async fn commands_reach_a_torrent_that_is_reloading() -> Result<()> {
    let rig = Rig::new("")?;
    let files = rig.path("files");
    let torrent = fixture("v1").create(files.as_std_path(), "http://127.0.0.1:9/announce", None)?;
    let mut running = rig.start().await?;
    let options = AddOptions { save_path: files.clone(), ..AddOptions::default() };
    let id = running.add(AddParams::from_torrent(&torrent, LIMITS)?, options).await?.id;
    running.state(id, TorrentState::StalledUploading).await?;
    running.stop().await?;
    fs::rename(&files, rig.path("away"))?;
    let running = rig.start().await?;
    running.state(id, TorrentState::MissingFiles).await?;
    fs::rename(rig.path("away"), &files)?;
    let new = vec![mr_engine::TrackerSpec { url: "http://late/".to_owned(), tier: 4 }];
    running
        .call(move |session| {
            session.start(id, OperatingMode::AutoManaged);
            session.add_trackers(id, &new);
            session.set_torrent_limits(id, Some(4321), None);
        })
        .await?;
    running.state(id, TorrentState::StalledUploading).await?;
    running.stop().await?;
    let saved = AddParams::from_resume_data(&fs::read(rig.backup(id, "fastresume"))?, LIMITS)?.fields();
    assert_eq!((saved.trackers.len(), saved.download_limit), (2, 4321));
    Ok(())
}

/// Before 4.4, qBittorrent kept categories in the settings and had one download path for all torrents.
#[tokio::test(flavor = "multi_thread")]
async fn an_old_profile_gets_categories_and_download_paths() -> Result<()> {
    let rig = Rig::new("")?;
    let mut running = rig.start().await?;
    let id = running.add_stopped(&rig, "v1", AddOptions::default()).await?;
    let old = [("films/new", Some("/data/new")), ("books", None)];
    let old = old.map(|(name, path)| (name.to_owned(), path.map(str::to_owned)));
    running.settings.set(&format!("{KEY}Categories"), &Value::Variant(Variant::TextMap(old.into())));
    running.settings.set(&format!("{KEY}TempPathEnabled"), &true);
    running.settings.set(&format!("{KEY}TempPath"), &rig.path("part"));
    running.stop().await?;
    fs::remove_file(rig.path("test/config/categories.json"))?;

    for _ in 0..2 {
        let running = rig.start().await?;
        let categories = running.handle().view().categories.clone();
        let paths: Vec<_> = categories.iter().map(|(name, options)| (&**name, options.save_path.as_str())).collect();
        assert_eq!(paths, [("books", ""), ("films", ""), ("films/new", "/data/new")]);
        assert_eq!(running.torrent(id)?.download_path, rig.path("part"));
        running.stop().await?;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_can_start_paused() -> Result<()> {
    for (settings, is_paused) in [("", false), ("Session\\StartPaused=true\n", true)] {
        let rig = Rig::new(settings)?;
        let running = rig.start().await?;
        assert_eq!(running.handle().view().status.is_paused, is_paused);
        running.stop().await?;
    }
    Ok(())
}

/// The recorded profile has a category with a path, one with a limit and one without its own download path.
#[tokio::test(flavor = "multi_thread")]
async fn the_file_of_the_categories_is_upstreams() -> Result<()> {
    let recorded = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/corpus/upstream-profile/config/categories.json");
    let recorded = fs::read_to_string(recorded)?;
    let rig = Rig::new("Session\\DefaultSavePath=/default\n")?;
    let file = rig.path("test/config/categories.json");
    fs::write(&file, &recorded)?;
    let running = rig.start().await?;
    let categories = running.handle().view().categories.clone();
    let known: Vec<_> = categories
        .iter()
        .map(|(name, options)| (&**name, options.save_path.as_str(), options.share_limits.ratio))
        .collect();
    assert_eq!(known, [("films", "/data/films", -2.0), ("films/old \u{e9}", "", 1.5), ("plain", "", -2.0)]);
    // Another category makes the program write all of them.
    let add = |session: &mut mr_core::Session| session.add_category("new", CategoryOptions::default());
    assert_eq!(running.handle().call(add).await, Some(true));
    assert_ne!(fs::read_to_string(&file)?, recorded);
    assert_eq!(running.handle().call(|session| session.remove_category("new")).await, Some(true));
    running.stop().await?;
    assert_eq!(fs::read_to_string(&file)?, recorded);
    Ok(())
}

/// An empty file would hide them from a version that can read them.
#[tokio::test(flavor = "multi_thread")]
async fn old_categories_that_cannot_be_read_are_kept() -> Result<()> {
    let rig = Rig::new("Session\\Categories=nonsense\n")?;
    let running = rig.start().await?;
    assert!(running.log_text().contains("Failed to load Categories."), "{}", running.log_text());
    running.stop().await?;
    assert!(!rig.path("test/config/categories.json").exists());
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn as_many_torrents_are_created_at_once_as_the_settings_say() -> Result<()> {
    for (setting, expected) in [("", 1), ("\n[TorrentCreator]\nManager\\NumThreads=2\n", 2)] {
        let rig = Rig::new(setting)?;
        // Large enough that the tasks overlap.
        let source = rig.path("large");
        fs::File::create(&source)?.set_len(256 << 20)?;
        let running = rig.start().await?;
        let creator = TorrentCreator::new(running.handle().clone(), &running.settings);
        for number in 0..3 {
            let params = CreatorParams {
                source: source.clone(),
                torrent_file: rig.path(&format!("{number}.torrent")),
                format: TorrentFormat::V1,
                piece_size: 0,
                is_private: false,
                ignore_dotfiles: false,
                comment: String::new(),
                source_tag: String::new(),
                trackers: Vec::new(),
                url_seeds: Vec::new(),
            };
            creator.create(params, false).context("no room for the task")?;
        }
        let mut most = 0;
        let all_finished = |_: &mr_core::CoreHandle| {
            let tasks = creator.tasks();
            most = most.max(tasks.iter().filter(|task| task.started.is_some() && task.finished.is_none()).count());
            tasks.iter().all(|task| task.finished.is_some()).then_some(())
        };
        running.wait("the torrents", all_finished).await?;
        assert_eq!(most, expected, "{setting}");
        running.stop().await?;
    }
    Ok(())
}
