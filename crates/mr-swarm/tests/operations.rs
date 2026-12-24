//! Operations on a session and its torrents, checked by what libtorrent reports back.

use std::fs;
use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, ensure};
use mr_engine::{
    AddFailure, AddParams, AlertBody, CreateRequest, DiskIo, Endpoint, EngineSettings, IpFilter, LibtorrentEngine,
    MoveMode, NewFile, PortProtocol, RemoveMode, RenamedFile, ResumeFlags, SessionEvent, SessionOptions, SettingValue,
    TorrentEvent, TorrentFlags, TorrentFormat, TorrentHandle, TorrentKey, TorrentState, TrackerSpec, create_torrent,
    session_metrics,
};
use mr_swarm::{LIMITS, Peer, Tracker, fixtures};
use tempfile::TempDir;

const KEY: TorrentKey = key(41);

const fn key(number: u64) -> TorrentKey {
    match TorrentKey::new(number) {
        Some(key) => key,
        None => panic!("keys start at 1"),
    }
}

fn finished(event: &TorrentEvent) -> Option<()> {
    matches!(event, TorrentEvent::Finished).then_some(())
}

/// A session that seeds the `v1-multi` fixture.
struct Seeding {
    peer: Peer,
    handle: Arc<dyn TorrentHandle>,
    torrent: Vec<u8>,
    tracker: String,
    root: TempDir,
}

fn seeding() -> Result<Seeding> {
    let root = tempfile::tempdir()?;
    let tracker = Tracker::start()?.url;
    let fixture = fixtures().find(|fixture| fixture.name == "v1-multi").expect("a known fixture");
    let torrent = fixture.create(root.path(), &tracker, None)?;
    let mut peer = Peer::start(DiskIo::Default)?;
    let handle = add(&mut peer, AddParams::from_torrent(&torrent, LIMITS)?, KEY, root.path())?;
    peer.wait_for_event("seeding", KEY, finished)?;
    Ok(Seeding { peer, handle, torrent, tracker, root })
}

fn add(peer: &mut Peer, params: AddParams, key: TorrentKey, path: &Path) -> Result<Arc<dyn TorrentHandle>> {
    peer.add(params, key, path)?.map_err(|failure| anyhow!("{failure:?}"))
}

fn remove(peer: &mut Peer, mode: RemoveMode) -> Result<()> {
    peer.engine.remove_torrent(KEY, mode)?;
    peer.wait_for_event("removal", KEY, |event| matches!(event, TorrentEvent::Removed(_)).then_some(()))
}

#[test]
fn unknown_or_mistyped_settings_are_refused() {
    let options = SessionOptions { disk_io: DiskIo::Default, pex: true, i2p_pex: true };
    for (name, value) in [
        ("no_such_setting", SettingValue::Int(1)),
        ("user_agent", SettingValue::Int(1)),
        ("enable_dht", SettingValue::Str("yes".to_owned())),
    ] {
        let settings = EngineSettings::from([(name.to_owned(), value)]);
        let error = LibtorrentEngine::new(&settings, options).err().expect("a refusal");
        assert_eq!(error.to_string(), format!("unknown setting {name}"));
    }
}

#[test]
fn a_duplicate_names_the_torrent_already_present() -> Result<()> {
    let mut seeding = seeding()?;
    let again = AddParams::from_torrent(&seeding.torrent, LIMITS)?;
    let failure = seeding.peer.add(again, key(42), seeding.root.path())?.err();
    assert_eq!(failure, Some(AddFailure::Duplicate(KEY)));
    assert!(seeding.peer.engine.handle(key(42)).is_none());
    assert!(seeding.peer.engine.handle(KEY).is_some());
    Ok(())
}

#[test]
fn files_can_be_renamed_and_moved() -> Result<()> {
    let mut seeding = seeding()?;
    let target = tempfile::tempdir()?;
    seeding.handle.rename_file(0, "multi/renamed.bin")?;
    let renamed = seeding.peer.wait_for_event("rename", KEY, |event| match event {
        TorrentEvent::FileRenamed { index, path, old_path } => Some((*index, path.clone(), old_path.clone())),
        _ => None,
    })?;
    assert_eq!(renamed, (0, "multi/renamed.bin".to_owned(), "multi/a.bin".to_owned()));

    let path = target.path().to_str().expect("a UTF-8 path");
    seeding.handle.move_storage(path, MoveMode::ReplaceFiles)?;
    let moved = seeding.peer.wait_for_event("move", KEY, |event| match event {
        TorrentEvent::StorageMoved { path, .. } => Some(path.clone()),
        _ => None,
    })?;
    assert_eq!(moved, path);
    assert_eq!(seeding.handle.status()?.save_path, path);
    assert_eq!(fs::metadata(target.path().join("multi/renamed.bin"))?.len(), 700_001);
    assert!(!seeding.root.path().join("multi/a.bin").exists());
    Ok(())
}

#[test]
fn resume_data_restores_a_torrent_without_a_check() -> Result<()> {
    let mut seeding = seeding()?;
    seeding.handle.save_resume_data(ResumeFlags::SAVE_INFO_DICT)?;
    let data = seeding.peer.wait_for_event("resume data", KEY, |event| match event {
        TorrentEvent::ResumeData(params) => Some(params.to_resume_data()),
        _ => None,
    })??;

    let params = AddParams::from_resume_data(&data, LIMITS)?;
    assert_eq!(params.fields().save_path, seeding.root.path().to_str().expect("a UTF-8 path"));
    assert!(params.info().has_metadata);

    let mut cleared = params.clone();
    cleared.clear_pieces();
    assert!(params.has_pieces() && !cleared.has_pieces());
    cleared.copy_pieces(&params);
    assert_eq!(cleared.to_resume_data()?, data);

    let mut peer = Peer::start(DiskIo::Default)?;
    let handle = add(&mut peer, params, key(5), seeding.root.path())?;
    // A file check would pass through a state with less than full progress.
    let deadline = Instant::now() + Duration::from_secs(10);
    while TorrentState::from(&handle.status()?) == TorrentState::CheckingResumeData {
        ensure!(Instant::now() < deadline, "still reading resume data");
        thread::sleep(Duration::from_millis(5));
    }
    let status = handle.status()?;
    assert_eq!((TorrentState::from(&status), status.progress), (TorrentState::Seeding, 1.0));
    Ok(())
}

fn is_paused(handle: &Arc<dyn TorrentHandle>) -> Result<bool> {
    Ok(TorrentFlags::from_bits_retain(handle.status()?.flags).contains(TorrentFlags::PAUSED))
}

/// The session above decides what follows a check, so the bridge must not let the torrent run on.
#[test]
fn a_torrent_stops_after_its_check() -> Result<()> {
    let root = tempfile::tempdir()?;
    let fixture = fixtures().find(|fixture| fixture.name == "v1").expect("a known fixture");
    let torrent = fixture.create(root.path(), "http://127.0.0.1:1/announce", None)?;
    let mut params = AddParams::from_torrent(&torrent, LIMITS)?;
    let mut fields = params.fields();
    fields.flags =
        (TorrentFlags::from_bits_retain(fields.flags) - TorrentFlags::PAUSED - TorrentFlags::AUTO_MANAGED).bits();
    params.set_fields(&fields);
    let mut peer = Peer::start(DiskIo::Default)?;
    peer.resume_stopped = false;
    let handle = add(&mut peer, params, KEY, root.path())?;
    peer.wait_for_event("check", KEY, |event| matches!(event, TorrentEvent::Checked).then_some(()))?;
    assert!(is_paused(&handle)?);
    Ok(())
}

#[test]
fn a_torrent_with_missing_files_stops() -> Result<()> {
    let mut seeding = seeding()?;
    seeding.handle.save_resume_data(ResumeFlags::SAVE_INFO_DICT)?;
    let params = seeding.peer.wait_for_event("resume data", KEY, |event| match event {
        TorrentEvent::ResumeData(params) => Some(params.clone()),
        _ => None,
    })?;
    let empty = tempfile::tempdir()?;
    let mut peer = Peer::start(DiskIo::Default)?;
    let handle = add(&mut peer, params, KEY, empty.path())?;
    peer.wait_for_event("rejection", KEY, |event| {
        matches!(event, TorrentEvent::ResumeDataRejected { .. }).then_some(())
    })?;
    assert!(is_paused(&handle)?);
    Ok(())
}

#[test]
fn editing_one_field_keeps_the_bytes_of_the_others() -> Result<()> {
    let torrent = b"d8:announce10:http://\xff/a4:infod6:lengthi1e4:name1:a12:piece lengthi16384e6:pieces20:aaaaaaaaaaaaaaaaaaaaee";
    let mut params = AddParams::from_torrent(torrent, LIMITS)?;
    let before = params.to_resume_data()?;
    for save_path in ["/somewhere", ""] {
        let mut fields = params.fields();
        fields.save_path = save_path.to_owned();
        params.set_fields(&fields);
    }
    assert_eq!(params.to_resume_data()?, before);
    Ok(())
}

/// Upstream's `customstorage.cpp` rule for files that finished outside the program.
#[test]
fn a_complete_file_replaces_its_incomplete_copy() -> Result<()> {
    for disk_io in [DiskIo::Mmap, DiskIo::Posix] {
        let root = tempfile::tempdir()?;
        let fixture = fixtures().find(|fixture| fixture.name == "v1").expect("a known fixture");
        let torrent = fixture.create(root.path(), "http://127.0.0.1:1/announce", None)?;
        fs::write(root.path().join("single.bin.!qB"), b"a stale partial download")?;
        let mut params = AddParams::from_torrent(&torrent, LIMITS)?;
        let mut fields = params.fields();
        fields.renamed_files = vec![RenamedFile { index: 0, path: "single.bin.!qB".to_owned() }];
        params.set_fields(&fields);

        // A file that is not wanted stays as it is.
        fields.file_priorities = vec![0];
        let mut unwanted = params.clone();
        unwanted.set_fields(&fields);
        let mut peer = Peer::start(disk_io)?;
        add(&mut peer, unwanted, key(9), root.path())?;
        peer.wait_for_event("check", key(9), |event| matches!(event, TorrentEvent::Checked).then_some(()))?;
        assert!(root.path().join("single.bin").exists());
        peer.engine.remove_torrent(key(9), RemoveMode::KeepAll)?;
        peer.wait_for_event("removal", key(9), |event| matches!(event, TorrentEvent::Removed(_)).then_some(()))?;

        add(&mut peer, params, KEY, root.path())?;
        peer.wait_for_event("completion", KEY, finished)?;
        assert!(!root.path().join("single.bin").exists());
        assert_eq!(fs::metadata(root.path().join("single.bin.!qB"))?.len(), 1_500_000);
    }
    Ok(())
}

#[test]
fn removal_keeps_or_deletes_the_files_as_asked() -> Result<()> {
    let mut kept = seeding()?;
    remove(&mut kept.peer, RemoveMode::KeepAll)?;
    assert!(kept.root.path().join("multi/a.bin").exists());

    let mut deleted = seeding()?;
    let expected = AddParams::from_torrent(&deleted.torrent, LIMITS)?.info().info_hashes;
    deleted.peer.engine.remove_torrent(KEY, RemoveMode::DeleteFiles)?;
    let hashes = deleted.peer.wait_for("deletion", |alert| match &alert.body {
        AlertBody::FilesDeleted { hashes, error: None } => Some(*hashes),
        _ => None,
    })?;
    assert_eq!(hashes, expected);
    assert!(!deleted.root.path().join("multi/a.bin").exists());
    Ok(())
}

#[test]
fn a_removed_torrent_answers_with_errors() -> Result<()> {
    let mut seeding = seeding()?;
    seeding.peer.engine.remove_torrent(KEY, RemoveMode::KeepAll)?;
    // At once, so that an event already on its way cannot start the torrent again.
    assert!(seeding.peer.engine.handle(KEY).is_none());
    seeding.peer.wait_for_event("removal", KEY, |event| matches!(event, TorrentEvent::Removed(_)).then_some(()))?;
    // libtorrent frees the torrent a little after the alert.
    let handle = &seeding.handle;
    let deadline = Instant::now() + Duration::from_secs(10);
    while handle.status().is_ok() {
        ensure!(Instant::now() < deadline, "the torrent never went away");
        thread::sleep(Duration::from_millis(10));
    }
    assert!(handle.pause().is_err());
    assert!(handle.trackers().is_err());
    assert!(handle.peers().is_err());
    assert!(handle.file_progress(false).is_err());
    assert_eq!(handle.key(), None);
    assert!(!seeding.peer.engine.remove_torrent(KEY, RemoveMode::KeepAll)?);
    Ok(())
}

#[test]
fn edits_show_up_in_the_torrent() -> Result<()> {
    let seeding = seeding()?;
    let handle = &seeding.handle;

    let trackers = |handle: &Arc<dyn TorrentHandle>| -> Result<Vec<(String, u8)>> {
        Ok(handle.trackers()?.into_iter().map(|entry| (entry.url, entry.tier)).collect())
    };
    handle.add_tracker(&TrackerSpec { url: "http://127.0.0.1:2/announce".to_owned(), tier: 3 })?;
    assert_eq!(trackers(handle)?, [(seeding.tracker.clone(), 0), ("http://127.0.0.1:2/announce".to_owned(), 3)]);
    handle.replace_trackers(&[TrackerSpec { url: "http://127.0.0.1:3/announce".to_owned(), tier: 1 }])?;
    assert_eq!(trackers(handle)?, [("http://127.0.0.1:3/announce".to_owned(), 1)]);

    handle.add_url_seed("http://127.0.0.1:4/")?;
    assert_eq!(handle.url_seeds()?, ["http://127.0.0.1:4/"]);
    handle.remove_url_seed("http://127.0.0.1:4/")?;
    assert!(handle.url_seeds()?.is_empty());

    let mask = TorrentFlags::SEQUENTIAL_DOWNLOAD | TorrentFlags::DISABLE_PEX | TorrentFlags::SUPER_SEEDING;
    handle.set_flags(TorrentFlags::SEQUENTIAL_DOWNLOAD | TorrentFlags::DISABLE_PEX, mask)?;
    let flags = TorrentFlags::from_bits_retain(handle.status()?.flags);
    assert_eq!(flags & mask, TorrentFlags::SEQUENTIAL_DOWNLOAD | TorrentFlags::DISABLE_PEX);

    handle.set_max_connections(17)?;
    handle.set_max_uploads(9)?;
    let status = handle.status()?;
    assert_eq!((status.connections_limit, status.uploads_limit), (17, 9));

    let sizes: Vec<i64> = seeding_files().map(|(_, bytes)| bytes.len() as i64).collect();
    assert_eq!(handle.file_progress(false)?, sizes);
    // libtorrent does not count availability for a torrent that is complete.
    assert!(handle.piece_availability()?.is_empty());
    assert!(handle.download_queue()?.is_empty());
    assert!(handle.connect_peer(&Endpoint { address: "not an address".to_owned(), port: 1 }).is_err());
    assert!(handle.queue_position_set(-1).is_err());
    Ok(())
}

fn seeding_files() -> impl Iterator<Item = (&'static str, Vec<u8>)> {
    fixtures()
        .find(|fixture| fixture.name == "v1-multi")
        .expect("a known fixture")
        .files()
        .collect::<Vec<_>>()
        .into_iter()
}

#[test]
fn filtered_addresses_are_blocked() -> Result<()> {
    let mut seeding = seeding()?;
    let v4 = |a, b| Ipv4Addr::from_bits(a)..=Ipv4Addr::from_bits(b);
    let reversed = IpFilter { v4: vec![v4(2, 1)], v6: vec![] };
    assert_eq!(seeding.peer.engine.set_ip_filter(&reversed).unwrap_err().to_string(), "reversed address range");

    let filter = IpFilter { v4: vec![v4(0x0A00_0000, 0x0AFF_FFFF)], v6: vec![] };
    seeding.peer.engine.set_ip_filter(&filter)?;
    seeding.handle.connect_peer(&Endpoint { address: "10.1.2.3".to_owned(), port: 6881 })?;
    let blocked = seeding.peer.wait_for("blocked peer", |alert| match &alert.body {
        AlertBody::Session(SessionEvent::PeerBlocked { peer, reason }) => Some((peer.address.clone(), *reason)),
        _ => None,
    })?;
    assert_eq!(blocked, ("10.1.2.3".to_owned(), mr_engine::BlockReason::IpFilter));
    Ok(())
}

#[test]
fn statistics_match_the_metric_list() -> Result<()> {
    let mut peer = Peer::start(DiskIo::Default)?;
    let metrics = session_metrics();
    assert!(metrics.iter().any(|metric| metric.name == "net.recv_payload_bytes"));
    peer.engine.post_session_stats()?;
    let counters = peer.wait_for("statistics", |alert| match &alert.body {
        AlertBody::SessionStats(counters) => Some(counters.len()),
        _ => None,
    })?;
    assert_eq!(counters, metrics.len());
    assert!(peer.engine.is_listening());
    Ok(())
}

#[test]
fn session_controls_are_accepted() -> Result<()> {
    let peer = Peer::start(DiskIo::Default)?;
    for (ignore_limits_on_lan, limit_utp) in [(false, false), (true, true)] {
        peer.engine.configure_peer_classes(ignore_limits_on_lan, limit_utp)?;
    }
    for mapping in peer.engine.add_port_mapping(PortProtocol::Tcp, peer.port)? {
        peer.engine.delete_port_mapping(mapping)?;
    }
    peer.engine.apply_settings(&EngineSettings::from([("upload_rate_limit".to_owned(), SettingValue::Int(1000))]))?;
    peer.engine.pause()?;
    drop(peer.engine.abort()?);
    Ok(())
}

#[test]
fn torrent_creation_can_be_cancelled_and_reports_missing_files() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut request = CreateRequest {
        parent_path: root.path().to_str().expect("a UTF-8 path").to_owned(),
        files: vec![NewFile { path: "data".to_owned(), size: 100_000, is_executable: false }],
        piece_size: 16384,
        format: TorrentFormat::V1,
        trackers: vec![],
        url_seeds: vec![],
        creator: String::new(),
        comment: String::new(),
        source: String::new(),
        is_private: false,
    };
    assert!(create_torrent(&request, |_, _| true).is_err());
    fs::write(root.path().join("data"), vec![1; 100_000])?;
    assert_eq!(create_torrent(&request, |_, _| false).unwrap_err().to_string(), "cancelled");
    let created = create_torrent(&request, |_, _| true)?;
    assert_eq!(created.piece_size, 16384);
    let metadata = AddParams::from_torrent(&created.data, LIMITS)?.metadata().expect("metadata").describe()?;
    assert_eq!((metadata.num_pieces, metadata.total_size), (7, 100_000));
    let refusal = |request: &CreateRequest| create_torrent(request, |_, _| true).unwrap_err().to_string();
    // libtorrent 2.0.10 has no upper limit, so none is checked here.
    for size in [-1, -16384, 1000] {
        request.piece_size = size;
        assert_eq!(refusal(&request), "invalid piece size [libtorrent:48]", "{size}");
    }
    request.files.clear();
    assert_eq!(refusal(&request), "no files in torrent [libtorrent:16]");
    Ok(())
}

/// Pieces are still being hashed when the caller cancels. They must not outlive the torrent.
#[test]
fn cancelling_a_creation_waits_for_the_running_hashes() -> Result<()> {
    let root = tempfile::tempdir()?;
    fs::write(root.path().join("data"), vec![1; 32 << 20])?;
    let request = CreateRequest {
        parent_path: root.path().to_str().expect("a UTF-8 path").to_owned(),
        files: vec![NewFile { path: "data".to_owned(), size: 32 << 20, is_executable: false }],
        piece_size: 1 << 20,
        format: TorrentFormat::V1,
        trackers: vec![],
        url_seeds: vec![],
        creator: String::new(),
        comment: String::new(),
        source: String::new(),
        is_private: false,
    };
    for _ in 0..500 {
        assert_eq!(create_torrent(&request, |_, _| false).unwrap_err().to_string(), "cancelled");
    }
    Ok(())
}
