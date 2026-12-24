//! What a reader of the view and the next run see of each command on a torrent.

use std::collections::BTreeSet;
use std::fs;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use mr_core::{
    AddOptions, OperatingMode, QueueStep, RenameError, ShareLimitAction, ShareLimits, ShareLimitsMode, SslParameters,
    Tag, TorrentId, TorrentState, TorrentView, TrackerState,
};
use mr_engine::{AddParams, Endpoint, TorrentFlags, TrackerSpec};
use mr_swarm::{FileServer, LIMITS, Seed};

use crate::{Rig, Running};

/// So rare that the view can only show what the commands themselves put there.
const NO_REFRESH: &str = "Session\\RefreshInterval=60000\n";

fn trackers(list: &[(&str, u8)]) -> Vec<TrackerSpec> {
    list.iter().map(|(url, tier)| TrackerSpec { url: (*url).to_owned(), tier: *tier }).collect()
}

fn tracker_list(torrent: &TorrentView) -> Vec<(&str, u8)> {
    torrent.trackers.iter().map(|tracker| (tracker.url.as_str(), tracker.tier)).collect()
}

fn has_flag(torrent: &TorrentView, flag: TorrentFlags) -> bool {
    TorrentFlags::from_bits_retain(torrent.status.flags).contains(flag)
}

#[tokio::test(flavor = "multi_thread")]
async fn plain_values_change_at_once_and_for_good() -> Result<()> {
    let rig = Rig::new(NO_REFRESH)?;
    let mut running = rig.start().await?;
    let tag = |name| Tag::new(name).context("a tag");
    let options = AddOptions { tags: [tag("a")?, tag("b")?].into(), ..AddOptions::default() };
    let id = running.add_stopped(&rig, "v1-multi", options).await?;
    let limits =
        ShareLimits { ratio: 1.5, seeding_minutes: -7, inactive_seeding_minutes: 30, ..ShareLimits::default() };
    let tags = [tag("b")?, tag("c")?];
    let commands = running.call(move |session| {
        [
            session.rename(id, "another name"),
            session.set_comment(id, "a comment"),
            session.set_tags(id, &tags),
            session.set_torrent_limits(id, Some(5000), Some(-3)),
            session.set_share_limits(id, limits),
            session.toggle_sequential_download(id),
            session.toggle_first_last_piece_priority(id),
            session.set_peer_source_disabled(id, TorrentFlags::DISABLE_PEX, true),
        ]
    });
    assert_eq!(commands.await?, [true; 8]);

    let check = |torrent: &TorrentView| -> Result<()> {
        assert_eq!((torrent.name.as_str(), torrent.comment.as_str()), ("another name", "a comment"));
        assert_eq!(torrent.tags, BTreeSet::from([tag("b")?, tag("c")?]));
        assert_eq!((torrent.download_limit, torrent.upload_limit), (5000, 0));
        assert_eq!((torrent.share_limits.ratio, torrent.share_limits.seeding_minutes), (1.5, -1));
        // The rest comes from the session.
        let effective = torrent.effective_share_limits;
        assert_eq!((effective.ratio, effective.inactive_seeding_minutes), (1.5, 30));
        assert_eq!((effective.mode, effective.action), (ShareLimitsMode::MatchAny, ShareLimitAction::Stop));
        assert!(has_flag(torrent, TorrentFlags::SEQUENTIAL_DOWNLOAD) && torrent.has_first_last_piece_priority);
        assert_eq!((torrent.creator.as_str(), torrent.creation_date > 0), ("mr-swarm", true));
        Ok(())
    };
    check(&*running.torrent(id)?)?;
    let text = "Download first and last piece first: On, torrent: 'another name'";
    assert!(running.log_text().contains(text), "{}", running.log_text());
    // The engine reports what the commands above did. After that the torrent is idle.
    let mut unchanged = running.torrent(id)?;
    let mut since = Instant::now();
    let start = since;
    while since.elapsed() < Duration::from_millis(500) {
        tokio::time::sleep(Duration::from_millis(10)).await;
        let now = running.torrent(id)?;
        ensure!(start.elapsed() < Duration::from_secs(20), "the torrent never becomes idle");
        if !std::sync::Arc::ptr_eq(&unchanged, &now) {
            (unchanged, since) = (now, Instant::now());
        }
    }
    running.call(move |session| session.rename(id, "another name") && session.set_comment(id, "a comment")).await?;
    assert!(std::sync::Arc::ptr_eq(&unchanged, &running.torrent(id)?), "nothing changed, but the view did");
    running.stop().await?;

    let running = rig.start().await?;
    check(&*running.torrent(id)?)?;
    let gone: TorrentId = "0123456789abcdef0123456789abcdef01234567".parse()?;
    assert!(!running.call(move |session| session.rename(gone, "x") || session.reannounce(gone, None)).await?);
    running.stop().await
}

#[tokio::test(flavor = "multi_thread")]
async fn super_seeding_shows_with_the_next_status() -> Result<()> {
    let rig = Rig::new("")?;
    let mut running = rig.start().await?;
    // libtorrent turns it off again for a torrent that is not complete.
    let id = running.add_complete(&rig, "v1").await?;
    running.call(move |session| session.set_super_seeding(id, true)).await?;
    running.until(id, "super seeding", |torrent| has_flag(torrent, TorrentFlags::SUPER_SEEDING)).await?;
    running.stop().await?;
    let running = rig.start().await?;
    running.until(id, "super seeding", |torrent| has_flag(torrent, TorrentFlags::SUPER_SEEDING)).await?;
    running.stop().await
}

#[tokio::test(flavor = "multi_thread")]
async fn trackers_and_url_seeds_change_at_once_and_for_good() -> Result<()> {
    let rig = Rig::new(NO_REFRESH)?;
    let mut running = rig.start().await?;
    let id = running.add_stopped(&rig, "v1", AddOptions::default()).await?;
    let first = "http://127.0.0.1:9/announce";
    assert_eq!(tracker_list(&*running.torrent(id)?), [(first, 0)]);

    // A known URL stays as it is, an empty one is none, and tiers sort.
    let new = trackers(&[("udp://a:1", 3), ("", 0), (first, 9), ("http://b/", 1), ("udp://a:1", 0)]);
    running.call(move |session| session.add_trackers(id, &new)).await?;
    let all = [(first, 0), ("http://b/", 1), ("udp://a:1", 3)];
    assert_eq!(tracker_list(&*running.torrent(id)?), all);
    let log = running.log_text();
    assert!(log.contains("Added tracker to torrent. Torrent: \"single.bin\". Tracker: \"http://b/\""), "{log}");
    assert!(!log.contains("Tracker: \"http://127.0.0.1:9"), "{log}");

    let removed = vec!["http://b/".to_owned(), "http://unknown/".to_owned()];
    running.call(move |session| session.remove_trackers(id, &removed)).await?;
    assert_eq!(tracker_list(&*running.torrent(id)?), [(first, 0), ("udp://a:1", 3)]);
    let log = running.log_text();
    assert!(log.contains("Removed tracker from torrent. Torrent: \"single.bin\". Tracker: \"http://b/\""), "{log}");
    assert!(!log.contains("http://unknown/"));

    let new = trackers(&[("http://c/", 2), ("http://d/", 1), ("http://c/", 0)]);
    running.call(move |session| session.replace_trackers(id, &new)).await?;
    assert_eq!(tracker_list(&*running.torrent(id)?), [("http://d/", 1), ("http://c/", 2)]);

    let seeds = |urls: &[&str]| urls.iter().map(|url| (*url).to_owned()).collect::<Vec<_>>();
    let urls = seeds(&["http://127.0.0.1:9/x", "http://127.0.0.1:9/y", "http://127.0.0.1:9/x"]);
    running.call(move |session| session.add_url_seeds(id, &urls)).await?;
    assert_eq!(running.torrent(id)?.url_seeds[..], seeds(&["http://127.0.0.1:9/x", "http://127.0.0.1:9/y"]));
    running.call(move |session| session.remove_url_seeds(id, &["http://127.0.0.1:9/x".to_owned()])).await?;
    assert_eq!(running.torrent(id)?.url_seeds[..], seeds(&["http://127.0.0.1:9/y"]));
    let text = "Removed URL seed from torrent. Torrent: \"single.bin\". URL: \"http://127.0.0.1:9/x\"";
    assert!(running.log_text().contains(text));
    let magnet = running.torrent(id)?.magnet_uri();
    assert!(
        magnet.ends_with("&tr=http%3A%2F%2Fd%2F&tr=http%3A%2F%2Fc%2F&ws=http%3A%2F%2F127.0.0.1%3A9%2Fy"),
        "{magnet}"
    );
    running.stop().await?;

    let running = rig.start().await?;
    assert_eq!(tracker_list(&*running.torrent(id)?), [("http://d/", 1), ("http://c/", 2)]);
    assert_eq!(running.torrent(id)?.url_seeds[..], seeds(&["http://127.0.0.1:9/y"]));
    running.stop().await
}

#[tokio::test(flavor = "multi_thread")]
async fn files_are_renamed_on_disk_and_conflicts_refused() -> Result<()> {
    let rig = Rig::new("Session\\AddExtensionToIncompleteFiles=true\nSession\\UseUnwantedFolder=true\n")?;
    let mut running = rig.start().await?;
    let id = running.add_stopped(&rig, "v1-multi", AddOptions::default()).await?;
    let paths = |torrent: &TorrentView, disk: bool| -> Vec<String> {
        let files = torrent.files.iter();
        files.map(|file| if disk { &file.disk_path } else { &file.path }.to_string()).collect()
    };
    let original = paths(&*running.torrent(id)?, false);
    assert_eq!(original[..3], ["multi/a.bin", "multi/empty", "multi/one"]);

    for (old, new, reason) in [
        ("", "x", "The old path is invalid: ''."),
        ("multi/one", "", "The new path is invalid: ''."),
        ("multi/one", "multi/a\u{7}", "The new path is invalid: 'multi/a\u{7}'."),
        ("multi/one", "/multi/x", "Absolute path isn't allowed: '/multi/x'."),
        ("multi/one", "multi/a.bin", "The file already exists: 'multi/a.bin'."),
        ("multi/two", "multi/x", "No such file: 'multi/two'."),
    ] {
        let result = running.call(move |session| session.rename_file(id, old.into(), new.into())).await?;
        assert_eq!(result, Err(RenameError::Refused(reason.to_owned())));
    }
    for (old, new, reason) in [
        ("multi/sub", "multi", "The folder already exists: 'multi'."),
        ("multi/one", "x", "No such folder: 'multi/one'."),
        ("mult", "x", "No such folder: 'mult'."),
    ] {
        let result = running.call(move |session| session.rename_folder(id, old.into(), new.into())).await?;
        assert_eq!(result, Err(RenameError::Refused(reason.to_owned())));
    }

    // Unwanted, incomplete files are hidden, and the pieces of the others keep their priority.
    let priorities = [1, 1, 0, 6, 0];
    assert!(!running.call(move |session| session.prioritize_files(id, &[1])).await?);
    assert!(running.call(move |session| session.prioritize_files(id, &priorities)).await?);
    let shown: Vec<u8> = running.torrent(id)?.files.iter().map(|file| file.priority).collect();
    assert_eq!(shown, priorities);
    running.until(id, "unwanted folder", |t| paths(t, true)[2] == "multi/.unwanted/one.!qB").await?;
    assert_eq!(paths(&*running.torrent(id)?, false), original);

    running.call(move |session| session.rename_file(id, "multi/one".into(), "multi/uno".into())).await??;
    running.until(id, "renamed file", |t| paths(t, false)[2] == "multi/uno").await?;
    running.call(move |session| session.rename_folder(id, "multi".into(), "new/deep".into())).await??;
    let renamed = running.until(id, "renamed folder", |t| paths(t, false).iter().all(|p| p.starts_with("new/deep/")));
    let renamed = renamed.await?;
    assert_eq!(paths(&renamed, false)[..3], ["new/deep/a.bin", "new/deep/empty", "new/deep/uno"]);
    let disk = ["new/deep/a.bin.!qB", "new/deep/empty", "new/deep/.unwanted/uno.!qB"];
    assert_eq!(paths(&renamed, true)[..3], disk);
    assert_eq!(renamed.content_path(), rig.path("test/downloads/new"));
    running.stop().await?;

    let running = rig.start().await?;
    let torrent = running.torrent(id)?;
    assert_eq!((paths(&torrent, false), paths(&torrent, true)), (paths(&renamed, false), paths(&renamed, true)));
    assert_eq!(torrent.files.iter().map(|file| file.priority).collect::<Vec<_>>(), priorities);
    running.stop().await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_newly_wanted_file_finishes_the_torrent_again() -> Result<()> {
    let source = Seed::start("v1-multi", 0)?;
    const PORT: u16 = 26885;
    let rig = Rig::new(&format!("Session\\Port={PORT}\n"))?;
    let mut running = rig.start().await?;
    let options = AddOptions { file_priorities: vec![1, 1, 1, 0, 1], ..AddOptions::default() };
    let id = running.add(source.params()?, options).await?.id;
    let finished = |event| matches!(event, mr_core::Event::TorrentFinished(_)).then_some(());
    running.event("finished", finished).await?;
    let torrent = running.state(id, TorrentState::StalledUploading).await?;
    let progress: Vec<bool> = torrent.files.iter().map(|file| file.progress == 1.0).collect();
    assert_eq!(progress, [true, true, true, false, true]);
    assert!(torrent.was_finished);

    running.call(move |session| session.prioritize_files(id, &[1; 5])).await?;
    assert!(!running.torrent(id)?.was_finished);
    // Two complete peers part, and neither comes back by itself for a while.
    let connect = async {
        loop {
            let _ = source.connect_to(PORT);
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
    };
    tokio::select! {
        result = running.event("second finish", finished) => result?,
        () = connect => {}
    }
    running.until(id, "every file", |torrent| torrent.files.iter().all(|file| file.progress == 1.0)).await?;
    source.check_files(rig.path("test/downloads").as_std_path(), str::to_owned)?;
    running.stop().await
}

#[tokio::test(flavor = "multi_thread")]
async fn trackers_report_what_they_answered() -> Result<()> {
    let source = Seed::start("v1", 0)?;
    let rig = Rig::new("Session\\AnnounceToAllTrackers=true\n")?;
    let mut running = rig.start().await?;
    let id = running.add(source.params()?, AddOptions::default()).await?.id;
    let answered = running
        .until(id, "tracker answer", |torrent| {
            let status = &torrent.trackers[0].status;
            status.state == TrackerState::Working && status.num_peers > 0 && !status.is_updating
        })
        .await?;
    let tracker = &answered.trackers[0];
    assert_eq!(answered.current_tracker(), source.tracker);
    assert_eq!((tracker.endpoints.len(), tracker.endpoints[0].bt_version), (1, 1));
    assert!(tracker.endpoints[0].name.starts_with("127.0.0.1:"), "{}", tracker.endpoints[0].name);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs() as i64;
    // libtorrent asks again after 5 minutes at the earliest, whatever the tracker says.
    assert!((1..=600).contains(&(tracker.status.next_announce - now)), "{:?}", tracker.status);

    let dead = "http://127.0.0.1:9/announce".to_owned();
    let new = trackers(&[(&dead, 1)]);
    running.call(move |session| session.add_trackers(id, &new) && session.reannounce(id, Some(&[dead]))).await?;
    let failed = running.until(id, "failure", |t| t.trackers[1].status.state == TrackerState::NotWorking).await?;
    assert_eq!(failed.trackers[1].status.message, "Connection refused");
    assert_eq!(failed.trackers[0].status.state, TrackerState::Working);

    running.call(move |session| session.stop(id)).await?;
    let states: Vec<_> = running.torrent(id)?.trackers.iter().map(|tracker| tracker.status.clone()).collect();
    assert_eq!(states, vec![mr_core::AnnounceStatus::default(); 2]);
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(running.torrent(id)?.trackers[0].status.state, TrackerState::NotContacted);
    running.stop().await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_url_seed_delivers() -> Result<()> {
    let rig = Rig::new("Session\\SSRFMitigation=false\n")?;
    let mut running = rig.start().await?;
    let id = running.add_stopped(&rig, "v1", AddOptions::default()).await?;
    let server = FileServer::start(rig.path("source").into_std_path_buf())?;
    let urls = vec![server.url.clone()];
    running
        .call(move |session| session.add_url_seeds(id, &urls) && session.start(id, OperatingMode::AutoManaged))
        .await?;
    running.state(id, TorrentState::StalledUploading).await?;
    assert_eq!(running.torrent(id)?.url_seeds[..], [server.url]);
    running.stop().await
}

#[tokio::test(flavor = "multi_thread")]
async fn questions_to_the_engine() -> Result<()> {
    let source = Seed::start("v1", 200_000)?;
    let rig = Rig::new("")?;
    let mut running = rig.start().await?;
    let id = running.add(source.params()?, AddOptions::default()).await?.id;
    let handle = running.handle().clone();
    let peer = Endpoint { address: "127.0.0.1".to_owned(), port: source.port };
    let bad = Endpoint { address: "localhost".to_owned(), port: 1 };
    let connected = running.call(move |session| (session.connect_peer(id, &peer), session.connect_peer(id, &bad)));
    assert_eq!(connected.await?, (true, false));
    let text = format!("Peer \"127.0.0.1:{}\" is added to torrent \"single.bin\"", source.port);
    assert!(running.log_text().contains(&text));

    running.until(id, "speed", |torrent| torrent.status.download_payload_rate > 0).await?;
    let torrent = running.until(id, "an estimate", |torrent| torrent.eta < mr_core::MAX_ETA).await?;
    assert!(torrent.eta > 0, "{}", torrent.eta);
    let peers = handle.peers(id).await.context("peers")?;
    assert!(peers.iter().any(|peer| peer.endpoint.port == source.port && peer.progress == 1.0), "{peers:?}");
    // 1,500,000 bytes in pieces of 64 KiB.
    assert_eq!(handle.piece_availability(id).await.context("availability")?.len(), 23);
    assert!(!handle.downloading_pieces(id).await.context("pieces")?.is_empty());
    assert_eq!(handle.piece_hashes(id).await.context("hashes")?.len(), 23 * 20);

    let file = handle.export(id).await.context("export")?.map_err(anyhow::Error::msg)?;
    let exported = AddParams::from_torrent(&file, LIMITS)?;
    let original = AddParams::from_torrent(&source.torrent, LIMITS)?;
    assert_eq!(exported.info().info_hashes, original.info().info_hashes);
    assert_eq!(exported.fields().trackers, original.fields().trackers);

    let magnet = AddParams::from_magnet("magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567")?;
    let empty = running.add(magnet, AddOptions::default()).await?.id;
    assert_eq!(handle.export(empty).await, Some(Err("Missing metadata".to_owned())));
    assert_eq!(handle.piece_hashes(empty).await, Some(Vec::new()));
    running.call(move |session| session.remove(empty, false)).await?;
    assert!(handle.peers(empty).await.is_none() && handle.export(empty).await.is_none());
    running.stop().await
}

#[tokio::test(flavor = "multi_thread")]
async fn the_queue_keeps_its_order() -> Result<()> {
    let rig = Rig::new("Session\\QueueingSystemEnabled=true\n")?;
    let mut running = rig.start().await?;
    let mut ids = Vec::new();
    for number in 1..=4 {
        let magnet = AddParams::from_magnet(&format!("magnet:?xt=urn:btih:{number:040x}"))?;
        ids.push(running.add(magnet, AddOptions::default()).await?.id);
    }
    let order = |running: &Running| {
        let view = running.handle().view();
        let mut order: Vec<_> = view.torrents.values().map(|t| (t.status.queue_position, t.id)).collect();
        order.sort_unstable();
        order.into_iter().map(|(_, id)| ids.iter().position(|known| *known == id)).collect::<Option<Vec<_>>>()
    };
    let [a, b, c, d] = ids[..] else { unreachable!("four torrents") };
    for (moved, step, expected) in [
        (vec![d, c], QueueStep::Top, [2, 3, 0, 1]),
        (vec![a, b], QueueStep::Up, [2, 0, 1, 3]),
        (vec![c, a], QueueStep::Down, [1, 2, 0, 3]),
        (vec![b, c], QueueStep::Bottom, [0, 3, 1, 2]),
    ] {
        running.call(move |session| session.move_in_queue(&moved, step)).await?;
        running
            .wait("queue order", |_| (order(&running).as_deref() == Some(&expected[..])).then_some(()))
            .await
            .with_context(|| format!("{step:?}: {:?}", order(&running)))?;
    }
    running.stop().await?;
    let queue = fs::read_to_string(rig.path("test/data/BT_backup/queue"))?;
    assert_eq!(queue.lines().collect::<Vec<_>>(), [a, d, b, c].map(|id| id.to_string()));
    let running = rig.start().await?;
    running.wait("queue order", |_| (order(&running).as_deref() == Some(&[0, 3, 1, 2][..])).then_some(())).await?;
    running.stop().await
}

#[tokio::test(flavor = "multi_thread")]
async fn ssl_parameters_are_kept() -> Result<()> {
    let rig = Rig::new("")?;
    let mut running = rig.start().await?;
    let id = running.add_stopped(&rig, "v1", AddOptions::default()).await?;
    let ssl = SslParameters { certificate: b"c".to_vec(), private_key: b"k".to_vec(), dh_params: Vec::new() };
    let new = ssl.clone();
    ensure!(running.call(move |session| session.set_ssl_parameters(id, new)).await?);
    assert_eq!(running.call(move |session| session.ssl_parameters(id)).await?, Some(ssl.clone()));
    running.stop().await?;
    let running = rig.start().await?;
    assert_eq!(running.call(move |session| session.ssl_parameters(id)).await?, Some(ssl));
    running.stop().await
}

/// `sync/maindata` compares by pointer.
#[tokio::test(flavor = "multi_thread")]
async fn an_idle_torrent_keeps_its_view() -> Result<()> {
    let rig = Rig::new("")?;
    let mut running = rig.start().await?;
    let id = running.add_complete(&rig, "v1-multi").await?;
    let first = running.torrent(id)?;
    running.call(move |session| session.set_comment(id, "x")).await?;
    let second = running.torrent(id)?;
    assert!(std::sync::Arc::ptr_eq(&first.files, &second.files) && !std::sync::Arc::ptr_eq(&first, &second));

    running.call(move |session| session.stop(id)).await?;
    running.state(id, TorrentState::StoppedUploading).await?;
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    let before = running.torrent(id)?;
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    assert!(std::sync::Arc::ptr_eq(&before, &running.torrent(id)?));
    running.stop().await
}
