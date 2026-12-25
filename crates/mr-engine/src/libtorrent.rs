use std::collections::HashMap;
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

use cxx::UniquePtr;
use mr_lt_sys::AlertWaker;
use mr_lt_sys::ffi::{self, AlertKind};

use crate::{
    AddFailure, AddParams, Added, Alert, AlertBody, Endpoint, Engine, EngineError, EngineSettings, IpFilter, Metric,
    MoveMode, PartialPiece, PeerInfo, PortProtocol, RemoveMode, Result, ResumeFlags, SessionOptions, SessionProxy,
    SettingValue, TorrentFlags, TorrentHandle, TorrentInfo, TorrentKey, TorrentQueries, TorrentStatus, TrackerEntry,
    TrackerSpec, Versions,
};

pub fn versions() -> Versions {
    ffi::versions()
}

/// Programs that start after this get none of our files and sockets but the standard three.
pub fn close_descriptors_on_exec() {
    ffi::close_descriptors_on_exec();
}

/// From now on, SIGABRT and SIGSEGV print the heading and their name to stderr. Then this program runs again with the
/// option, the name of the signal and the addresses of the stack, and the signal takes its usual course once that has
/// ended. The addresses are those of this process, which is the parent of the new one.
pub fn report_crashes(heading: &str, option: &str) {
    ffi::report_crashes(heading, option);
}

/// Seconds on libtorrent's monotonic clock, for comparison with the times in `TorrentStatus` and
/// `AnnounceInfo` that use it.
pub fn clock_now() -> i64 {
    ffi::clock_now()
}

pub fn session_metrics() -> Vec<Metric> {
    ffi::session_metrics()
}

/// Whether this libtorrent knows a setting. Some are newer than the oldest supported version.
pub fn has_setting(name: &str) -> bool {
    ffi::has_setting(name)
}

type Handles = HashMap<TorrentKey, Arc<Handle>>;

pub struct LibtorrentEngine {
    session: UniquePtr<ffi::Session>,
    handles: RwLock<Handles>,
}

impl LibtorrentEngine {
    /// The session starts paused.
    pub fn new(settings: &EngineSettings, options: SessionOptions) -> Result<Self> {
        let session = ffi::new_session(&*pack(settings)?, options)?;
        Ok(Self { session, handles: RwLock::default() })
    }

    // A panic cannot leave the map half-changed, so a poisoned lock is still good.
    fn read_handles(&self) -> RwLockReadGuard<'_, Handles> {
        self.handles.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write_handles(&self) -> RwLockWriteGuard<'_, Handles> {
        self.handles.write().unwrap_or_else(PoisonError::into_inner)
    }

    fn read_added(&self, batch: &ffi::AlertBatch, index: usize) -> Result<AlertBody> {
        let key =
            TorrentKey::new(batch.torrent_key(index)?).ok_or_else(|| EngineError::new("a torrent without a key"))?;
        let error = batch.error(index)?;
        let handle = batch.handle(index)?;
        let result = if error.value != 0 || handle.is_null() {
            Err(AddFailure::Error(error))
        } else if let Some(existing) = TorrentKey::new(handle.key()).filter(|existing| *existing != key) {
            // libtorrent answers a duplicate with the torrent it already has.
            Err(AddFailure::Duplicate(existing))
        } else {
            let handle = Arc::new(Handle(handle));
            self.write_handles().insert(key, Arc::clone(&handle));
            Ok(Added { handle, state: Box::new(self.session.take_initial_state(key.get())?) })
        };
        Ok(AlertBody::Added { key, result })
    }
}

fn pack(settings: &EngineSettings) -> Result<UniquePtr<ffi::SettingsPack>> {
    let mut pack = ffi::new_settings_pack();
    for (name, value) in settings {
        match value {
            SettingValue::Int(value) => pack.pin_mut().set_int(name, *value)?,
            SettingValue::Bool(value) => pack.pin_mut().set_bool(name, *value)?,
            SettingValue::Str(value) => pack.pin_mut().set_str(name, value)?,
        }
    }
    Ok(pack)
}

impl Engine for LibtorrentEngine {
    fn apply_settings(&self, settings: &EngineSettings) -> Result<()> {
        Ok(self.session.apply_settings(&*pack(settings)?)?)
    }

    fn add_torrent(&self, params: &AddParams, key: TorrentKey) -> Result<()> {
        Ok(self.session.add_torrent(&params.0, key.get())?)
    }

    fn remove_torrent(&self, key: TorrentKey, mode: RemoveMode) -> Result<bool> {
        // Later commands must not reach the torrent. If one resumes it now, libtorrent 2.1 keeps the
        // removed torrent alive until a tracker timer fires a minute later.
        let handle = self.write_handles().remove(&key);
        if let Some(handle) = &handle {
            self.session.remove_torrent(&handle.0, mode)?;
        }
        Ok(handle.is_some())
    }

    fn handle(&self, key: TorrentKey) -> Option<Arc<dyn TorrentHandle>> {
        self.read_handles().get(&key).map(|handle| Arc::clone(handle) as Arc<dyn TorrentHandle>)
    }

    fn post_torrent_updates(&self) -> Result<()> {
        Ok(self.session.post_torrent_updates()?)
    }

    fn post_session_stats(&self) -> Result<()> {
        Ok(self.session.post_session_stats()?)
    }

    fn set_alert_waker(&self, waker: Box<dyn Fn() + Send + Sync>) {
        self.session.set_alert_waker(AlertWaker::new(waker));
    }

    fn drain_alerts(&self, out: &mut Vec<Alert>) -> Result<()> {
        let batch = self.session.pop_alerts()?;
        for index in 0..batch.count() {
            let body = match batch.kind(index)? {
                AlertKind::Other => None,
                AlertKind::AddTorrent => Some(self.read_added(&batch, index)?),
                kind => AlertBody::read(&batch, index, kind)?,
            };
            let Some(body) = body else { continue };
            out.push(Alert { message: batch.message(index)?, body });
        }
        Ok(())
    }

    fn set_ip_filter(&self, filter: &IpFilter) -> Result<()> {
        let v4: Vec<_> = filter
            .v4
            .iter()
            .map(|range| ffi::IpRange4 { first: range.start().octets(), last: range.end().octets() })
            .collect();
        let v6: Vec<_> = filter
            .v6
            .iter()
            .map(|range| ffi::IpRange6 { first: range.start().octets(), last: range.end().octets() })
            .collect();
        Ok(self.session.set_ip_filter(&v4, &v6)?)
    }

    fn configure_peer_classes(&self, ignore_limits_on_lan: bool, limit_utp: bool) -> Result<()> {
        Ok(self.session.configure_peer_classes(ignore_limits_on_lan, limit_utp)?)
    }

    fn add_port_mapping(&self, protocol: PortProtocol, port: u16) -> Result<Vec<i32>> {
        Ok(self.session.add_port_mapping(protocol, port)?)
    }

    fn delete_port_mapping(&self, mapping: i32) -> Result<()> {
        Ok(self.session.delete_port_mapping(mapping)?)
    }

    fn pause(&self) -> Result<()> {
        Ok(self.session.pause()?)
    }

    fn resume(&self) -> Result<()> {
        Ok(self.session.resume()?)
    }

    fn is_listening(&self) -> bool {
        self.session.is_listening()
    }

    fn abort(self: Box<Self>) -> Result<SessionProxy> {
        Ok(SessionProxy(self.session.abort()?))
    }
}

struct Handle(UniquePtr<ffi::TorrentHandle>);

/// Implements methods whose arguments the bridge takes unchanged.
macro_rules! forward {
    ($($name:ident($($argument:ident: $type:ty),*) -> $result:ty;)*) => {
        $(fn $name(&self, $($argument: $type),*) -> Result<$result> {
            Ok(self.0.$name($($argument),*)?)
        })*
    };
}

impl TorrentHandle for Handle {
    fn key(&self) -> Option<TorrentKey> {
        TorrentKey::new(self.0.key())
    }

    fn set_flags(&self, flags: TorrentFlags, mask: TorrentFlags) -> Result<()> {
        Ok(self.0.set_flags(flags.bits(), mask.bits())?)
    }

    fn force_reannounce(&self, index: Option<u16>) -> Result<()> {
        Ok(self.0.force_reannounce(index.map_or(-1, i32::from))?)
    }

    fn move_storage(&self, path: &str, mode: MoveMode) -> Result<()> {
        Ok(self.0.move_storage(path, mode as u8)?)
    }

    fn save_resume_data(&self, flags: ResumeFlags) -> Result<()> {
        let only_if_modified = flags.contains(ResumeFlags::ONLY_IF_MODIFIED);
        Ok(self.0.save_resume_data(flags.contains(ResumeFlags::SAVE_INFO_DICT), only_if_modified)?)
    }

    forward! {
        pause() -> ();
        resume() -> ();
        force_recheck() -> ();
        force_dht_announce() -> ();
        rename_file(index: i32, path: &str) -> ();
        prioritize_files(priorities: &[u8]) -> ();
        prioritize_pieces(priorities: &[u8]) -> ();
        add_tracker(tracker: &TrackerSpec) -> ();
        replace_trackers(trackers: &[TrackerSpec]) -> ();
        add_url_seed(url: &str) -> ();
        remove_url_seed(url: &str) -> ();
        connect_peer(peer: &Endpoint) -> ();
        clear_peers() -> ();
        clear_error() -> ();
        flush_cache() -> ();
        set_upload_limit(limit: i32) -> ();
        set_download_limit(limit: i32) -> ();
        set_max_connections(limit: i32) -> ();
        set_max_uploads(limit: i32) -> ();
        set_ssl_certificate(certificate: &str, private_key: &str, dh_params: &str) -> ();
        queue_position_up() -> ();
        queue_position_down() -> ();
        queue_position_top() -> ();
        queue_position_bottom() -> ();
        queue_position_set(position: i32) -> ();
    }
}

impl TorrentQueries for Handle {
    fn set_metadata(&self, metadata: &TorrentInfo) -> Result<bool> {
        Ok(self.0.set_metadata(&metadata.0)?)
    }

    fn metadata(&self) -> Result<Option<TorrentInfo>> {
        Ok(TorrentInfo::new(self.0.metadata()?))
    }

    forward! {
        status() -> TorrentStatus;
        trackers() -> Vec<TrackerEntry>;
        url_seeds() -> Vec<String>;
        peers() -> Vec<PeerInfo>;
        piece_availability() -> Vec<i32>;
        file_progress(whole_pieces_only: bool) -> Vec<i64>;
        download_queue() -> Vec<PartialPiece>;
    }
}
