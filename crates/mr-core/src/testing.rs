//! Building blocks for unit tests.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use mr_config::{Profile, ProfileOptions, SettingsStore, Utf8PathBuf};
use mr_engine::{
    AddParams, Added, Alert, AlertBody, AnnounceFailure, AnnounceInfo, Endpoint, Engine, EngineSettings, ErrorInfo,
    FileEntry, InitialState, IpFilter, Metadata, MoveMode, PartialPiece, PeerInfo, PortProtocol, RemoveMode, Result,
    ResumeFlags, SessionProxy, TorrentEvent, TorrentFlags, TorrentHandle, TorrentInfo, TorrentKey, TorrentQueries,
    TorrentStatus, TrackerEndpoint, TrackerEntry, TrackerSpec,
};

use crate::content::FileSearch;
use crate::resume::ResumeStore;
use crate::session::{Job, Session};
use crate::torrent::Torrent;
use crate::view::SessionView;
use crate::{AddOptions, Log, SessionSettings, TorrentParams};

/// What a session told the engine, in order. Commands on a torrent start with its key.
pub type Calls = Arc<Mutex<Vec<String>>>;

pub fn take(calls: &Calls) -> Vec<String> {
    std::mem::take(&mut *calls.lock().expect("no test panicked"))
}

/// Accepts and records everything. The test plays the alerts.
#[derive(Clone, Default)]
struct MockEngine {
    calls: Calls,
    /// Adds that no alert has answered.
    added: Arc<Mutex<VecDeque<(TorrentKey, AddParams)>>>,
    handles: Arc<Mutex<HashMap<TorrentKey, Arc<dyn TorrentHandle>>>>,
}

impl MockEngine {
    fn record(&self, call: String) -> Result<()> {
        self.calls.lock().expect("no test panicked").push(call);
        Ok(())
    }
}

impl Engine for MockEngine {
    fn apply_settings(&self, settings: &EngineSettings) -> Result<()> {
        let names: Vec<_> = settings.keys().filter(|name| name.contains("socket_buffer")).cloned().collect();
        if names.len() == settings.len() || settings.contains_key("enable_upnp") {
            return self.record(format!("apply_settings {settings:?}"));
        }
        let listens = settings.contains_key("listen_interfaces");
        let note = if names.is_empty() { " without buffer sizes" } else { "" };
        self.record(format!("apply_settings listen={listens}{note}"))
    }

    fn add_torrent(&self, params: &AddParams, key: TorrentKey) -> Result<()> {
        self.added.lock().expect("no test panicked").push_back((key, params.clone()));
        self.record(format!("add {key:?}"))
    }

    fn remove_torrent(&self, key: TorrentKey, mode: RemoveMode) -> Result<bool> {
        self.record(format!("remove {key:?} {mode:?}"))?;
        Ok(self.handles.lock().expect("no test panicked").remove(&key).is_some())
    }

    fn handle(&self, key: TorrentKey) -> Option<Arc<dyn TorrentHandle>> {
        self.handles.lock().expect("no test panicked").get(&key).cloned()
    }

    fn post_torrent_updates(&self) -> Result<()> {
        Ok(())
    }

    fn post_session_stats(&self) -> Result<()> {
        Ok(())
    }

    fn set_alert_waker(&self, _: Box<dyn Fn() + Send + Sync>) {}

    fn drain_alerts(&self, _: &mut Vec<Alert>) -> Result<()> {
        Ok(())
    }

    fn set_ip_filter(&self, filter: &IpFilter) -> Result<()> {
        self.record(format!("set_ip_filter {:?} {:?}", filter.v4, filter.v6))
    }

    fn configure_peer_classes(&self, ignore_limits_on_lan: bool, limit_utp: bool) -> Result<()> {
        self.record(format!("configure_peer_classes {ignore_limits_on_lan} {limit_utp}"))
    }

    /// The mapping gets the number of the port.
    fn add_port_mapping(&self, protocol: PortProtocol, port: u16) -> Result<Vec<i32>> {
        self.record(format!("add_port_mapping {protocol:?} {port}"))?;
        Ok(vec![port.into()])
    }

    fn delete_port_mapping(&self, mapping: i32) -> Result<()> {
        self.record(format!("delete_port_mapping {mapping}"))
    }

    fn pause(&self) -> Result<()> {
        self.record("pause".to_owned())
    }

    fn resume(&self) -> Result<()> {
        self.record("resume".to_owned())
    }

    fn is_listening(&self) -> bool {
        true
    }

    fn abort(self: Box<Self>) -> Result<SessionProxy> {
        unimplemented!("unit tests do not end the engine")
    }
}

struct MockHandle {
    key: TorrentKey,
    calls: Calls,
}

macro_rules! accept {
    ($($name:ident($($argument:ident: $type:ty),*);)*) => {
        $(fn $name(&self, $($argument: $type),*) -> Result<()> {
            let arguments: &[String] = &[$(format!("{:?}", $argument)),*];
            let call = format!("{:?} {} {}", self.key, stringify!($name), arguments.join(" "));
            self.calls.lock().expect("no test panicked").push(call.trim_end().to_owned());
            Ok(())
        })*
    };
}

impl TorrentHandle for MockHandle {
    fn key(&self) -> Option<TorrentKey> {
        Some(self.key)
    }

    accept! {
        pause();
        resume();
        set_flags(flags: TorrentFlags, mask: TorrentFlags);
        force_recheck();
        force_reannounce(index: Option<u16>);
        force_dht_announce();
        move_storage(path: &str, mode: MoveMode);
        rename_file(index: i32, path: &str);
        prioritize_files(priorities: &[u8]);
        prioritize_pieces(priorities: &[u8]);
        add_tracker(tracker: &TrackerSpec);
        replace_trackers(trackers: &[TrackerSpec]);
        add_url_seed(url: &str);
        remove_url_seed(url: &str);
        connect_peer(peer: &Endpoint);
        clear_peers();
        clear_error();
        flush_cache();
        set_upload_limit(limit: i32);
        set_download_limit(limit: i32);
        set_max_connections(limit: i32);
        set_max_uploads(limit: i32);
        set_ssl_certificate(certificate: &str, private_key: &str, dh_params: &str);
        queue_position_up();
        queue_position_down();
        queue_position_top();
        queue_position_bottom();
        queue_position_set(position: i32);
        save_resume_data(flags: ResumeFlags);
    }
}

macro_rules! refuse {
    ($($name:ident($($type:ty),*) -> $result:ty;)*) => {
        $(fn $name(&self, $(_: $type),*) -> Result<$result> {
            unimplemented!("unit tests have no engine to ask")
        })*
    };
}

impl TorrentQueries for MockHandle {
    refuse! {
        set_metadata(&TorrentInfo) -> bool;
        status() -> TorrentStatus;
        url_seeds() -> Vec<String>;
        peers() -> Vec<PeerInfo>;
        piece_availability() -> Vec<i32>;
        file_progress(bool) -> Vec<i64>;
        download_queue() -> Vec<PartialPiece>;
    }

    fn metadata(&self) -> Result<Option<TorrentInfo>> {
        Ok(None)
    }

    fn trackers(&self) -> Result<Vec<TrackerEntry>> {
        let info = AnnounceInfo {
            message: String::new(),
            error: ErrorInfo::default(),
            failure: AnnounceFailure::None,
            updating: false,
            next_announce: 0,
            min_announce: 0,
            scrape_complete: -1,
            scrape_incomplete: -1,
            scrape_downloaded: -1,
        };
        let endpoint = TrackerEndpoint { local: Endpoint::default(), v1: info.clone(), v2: info };
        let url = "http://a/".to_owned();
        Ok(vec![TrackerEntry { url, tier: 0, verified: true, endpoints: vec![endpoint] }])
    }
}

/// Files of these sizes, in pieces of 16 KiB.
pub fn metadata(sizes: &[i64]) -> Metadata {
    let mut offset = 0;
    let files = sizes.iter().enumerate().map(|(index, size)| {
        let file = FileEntry { path: format!("t/{index}"), size: *size, offset, is_pad: false };
        offset += size;
        file
    });
    let files: Vec<_> = files.collect();
    Metadata {
        name: "t".to_owned(),
        info_hashes: Default::default(),
        piece_length: 16384,
        num_pieces: i32::try_from(offset.div_euclid(16384)).expect("a small torrent"),
        total_size: offset,
        is_private: false,
        files,
    }
}

/// A running torrent with metadata and nothing downloaded.
pub fn torrent() -> Torrent {
    let magnet = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567";
    let params = TorrentParams::new(AddParams::from_magnet(magnet).expect("a valid link"));
    let status = TorrentStatus { state: 3, ..Default::default() };
    let state = InitialState { status, ..Default::default() };
    let key = TorrentKey::new(1).expect("not 0");
    let handle = Arc::new(MockHandle { key, calls: Calls::default() });
    let mut torrent = Torrent::new(key, handle, state, params);
    torrent.set_metadata(metadata(&[16384]));
    torrent
}

/// A session that has restored nothing, with an engine that only listens.
pub struct Rig {
    pub session: Session,
    pub calls: Calls,
    engine: MockEngine,
    pub log: Arc<Log>,
    pub settings: Arc<SettingsStore>,
    _root: tempfile::TempDir,
}

impl Rig {
    pub fn new() -> Self {
        let root = tempfile::tempdir().expect("a directory");
        let path = Utf8PathBuf::from_path_buf(root.path().to_owned()).expect("a UTF-8 path");
        let options = ProfileOptions { root: Some(path), ..ProfileOptions::default() };
        let profile = Arc::new(Profile::open("test", &options).expect("a profile"));
        let settings = Arc::new(SettingsStore::open(profile.settings_path()).expect("settings"));
        let (log, engine) = (Arc::new(Log::default()), MockEngine::default());
        let calls = Arc::clone(&engine.calls);
        let store =
            ResumeStore::open(Arc::clone(&profile), false, mr_swarm::LIMITS, Arc::clone(&log)).expect("a store");
        let session_settings = SessionSettings::new(Arc::clone(&settings), profile.directories.downloads.clone());
        let mut session =
            Session::new(Box::new(engine.clone()), session_settings, profile, Arc::new(store), Arc::clone(&log));
        session.finish_restoring();
        take(&calls);
        Self { session, calls, engine, log, settings, _root: root }
    }

    /// Adds a magnet link and plays the engine's answer.
    pub fn add(&mut self, magnet: &str) -> TorrentKey {
        self.session.add_torrent(magnet_params(magnet), &AddOptions::default()).expect("a new torrent");
        self.confirm_add().expect("one torrent was added")
    }

    /// Answers the oldest add that waits.
    pub fn confirm_add(&mut self) -> Option<TorrentKey> {
        let (key, params) = self.engine.added.lock().expect("no test panicked").pop_front()?;
        let handle: Arc<dyn TorrentHandle> = Arc::new(MockHandle { key, calls: Arc::clone(&self.calls) });
        self.engine.handles.lock().expect("no test panicked").insert(key, Arc::clone(&handle));
        let fields = params.fields();
        let status = TorrentStatus {
            key: key.get(),
            info_hashes: params.info().info_hashes,
            state: 2,
            queue_position: -1,
            ..TorrentStatus::default()
        };
        let state = InitialState { status, trackers: fields.trackers, url_seeds: fields.url_seeds };
        self.alert(AlertBody::Added { key, result: Ok(Added { handle, state: Box::new(state) }) });
        Some(key)
    }

    /// Answers the questions to the engine so far.
    pub fn answer_questions(&mut self) -> usize {
        let mut count = 0;
        for job in std::mem::take(&mut self.session.jobs) {
            if let Job::Engine(question) = job {
                count += 1;
                if let Some(result) = question() {
                    self.session.job_done(result);
                }
            }
        }
        count
    }

    /// The searches for files that wait to be carried out.
    pub fn searches(&mut self) -> Vec<(u64, FileSearch)> {
        let jobs = std::mem::take(&mut self.session.jobs).into_iter();
        jobs.filter_map(|job| if let Job::FindFiles { token, search } = job { Some((token, search)) } else { None })
            .collect()
    }

    pub fn view(&mut self) -> SessionView {
        self.session.take_view().expect("something changed")
    }

    pub fn alert(&mut self, body: AlertBody) {
        self.session.handle_alert(Alert { message: String::new(), body });
    }

    pub fn event(&mut self, key: TorrentKey, event: TorrentEvent) {
        self.alert(AlertBody::Torrent { key: Some(key), event });
    }
}

pub fn magnet_params(magnet: &str) -> AddParams {
    AddParams::from_magnet(magnet).expect("a valid link")
}
