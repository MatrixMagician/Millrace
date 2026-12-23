use std::collections::BTreeMap;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::num::NonZeroU64;
use std::ops::RangeInclusive;
use std::sync::Arc;

use bitflags::bitflags;
use mr_lt_sys::ffi;
pub use mr_lt_sys::ffi::RemoveMode;

use crate::{
    AddParams, Alert, Endpoint, PartialPiece, PeerInfo, PortProtocol, Result, TorrentInfo, TorrentStatus, TrackerEntry,
    TrackerSpec,
};

/// Names a torrent for the lifetime of a session. The caller chooses it and must not reuse it.
/// An info-hash cannot do this job, because metadata can add a second hash to a hybrid torrent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TorrentKey(NonZeroU64);

impl TorrentKey {
    /// `None` for 0, which stands for a torrent that no longer exists.
    pub const fn new(key: u64) -> Option<Self> {
        match NonZeroU64::new(key) {
            Some(key) => Some(Self(key)),
            None => None,
        }
    }

    pub(crate) fn get(self) -> u64 {
        self.0.get()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingValue {
    Int(i32),
    Bool(bool),
    Str(String),
}

/// Settings by their libtorrent `settings_pack` name.
pub type EngineSettings = BTreeMap<String, SettingValue>;

pub type IpRange<A> = RangeInclusive<A>;

/// Addresses to refuse.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IpFilter {
    pub v4: Vec<IpRange<Ipv4Addr>>,
    pub v6: Vec<IpRange<Ipv6Addr>>,
}

bitflags! {
    /// `lt::torrent_flags`, identical in libtorrent 2.0 and 2.1.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct TorrentFlags: u64 {
        const SEED_MODE = 1 << 0;
        const UPLOAD_MODE = 1 << 1;
        const SHARE_MODE = 1 << 2;
        const APPLY_IP_FILTER = 1 << 3;
        const PAUSED = 1 << 4;
        const AUTO_MANAGED = 1 << 5;
        const DUPLICATE_IS_ERROR = 1 << 6;
        const UPDATE_SUBSCRIBE = 1 << 7;
        const SUPER_SEEDING = 1 << 8;
        const SEQUENTIAL_DOWNLOAD = 1 << 9;
        const STOP_WHEN_READY = 1 << 10;
        const OVERRIDE_TRACKERS = 1 << 11;
        const OVERRIDE_WEB_SEEDS = 1 << 12;
        const NEED_SAVE_RESUME = 1 << 13;
        const DISABLE_DHT = 1 << 19;
        const DISABLE_LSD = 1 << 20;
        const DISABLE_PEX = 1 << 21;
        const NO_VERIFY_FILES = 1 << 22;
        const DEFAULT_DONT_DOWNLOAD = 1 << 23;
        const I2P_TORRENT = 1 << 24;
        const _ = !0;
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct ResumeFlags: u8 {
        const SAVE_INFO_DICT = 1 << 0;
        const ONLY_IF_MODIFIED = 1 << 1;
    }
}

/// What to do with files that already exist at the destination. Values match `lt::move_flags_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum MoveMode {
    ReplaceFiles = 0,
    FailIfExists = 1,
    KeepExisting = 2,
}

/// Commands return once libtorrent has queued them. Results arrive as alerts.
pub trait Engine: Send + Sync + 'static {
    fn apply_settings(&self, settings: &EngineSettings) -> Result<()>;
    /// The outcome arrives as `AlertBody::Added` with the same key.
    fn add_torrent(&self, params: &AddParams, key: TorrentKey) -> Result<()>;
    /// Returns false for a key without a handle, so also while the torrent is still being added.
    /// The torrent is gone once `TorrentEvent::Removed` arrives.
    fn remove_torrent(&self, key: TorrentKey, mode: RemoveMode) -> Result<bool>;
    /// Available from the `Added` alert until `remove_torrent`.
    fn handle(&self, key: TorrentKey) -> Option<Arc<dyn TorrentHandle>>;
    fn post_torrent_updates(&self) -> Result<()>;
    fn post_session_stats(&self) -> Result<()>;
    /// `waker` runs on an engine thread when alerts are waiting. It must return at once.
    fn set_alert_waker(&self, waker: Box<dyn Fn() + Send + Sync>);
    fn drain_alerts(&self, out: &mut Vec<Alert>) -> Result<()>;
    fn set_ip_filter(&self, filter: &IpFilter) -> Result<()>;
    /// Sets which rate limits apply to peers on local networks and to uTP peers.
    fn configure_peer_classes(&self, ignore_limits_on_lan: bool, limit_utp: bool) -> Result<()>;
    fn add_port_mapping(&self, protocol: PortProtocol, port: u16) -> Result<Vec<i32>>;
    fn delete_port_mapping(&self, mapping: i32) -> Result<()>;
    fn pause(&self) -> Result<()>;
    fn resume(&self) -> Result<()>;
    /// As of the last session statistics.
    fn is_listening(&self) -> bool;
    fn abort(self: Box<Self>) -> Result<SessionProxy>;
}

/// Dropping this blocks until the engine has told trackers that it stopped.
pub struct SessionProxy(
    #[expect(dead_code, reason = "held for its destructor")] pub(crate) cxx::UniquePtr<ffi::SessionProxy>,
);

/// Commands on one torrent. They do not wait for the engine.
pub trait TorrentHandle: TorrentQueries {
    /// `None` once the torrent is gone.
    fn key(&self) -> Option<TorrentKey>;
    fn pause(&self) -> Result<()>;
    fn resume(&self) -> Result<()>;
    /// Sets each flag in `mask` to its value in `flags`.
    fn set_flags(&self, flags: TorrentFlags, mask: TorrentFlags) -> Result<()>;
    fn force_recheck(&self) -> Result<()>;
    /// Announces to the tracker at `index`, or to all of them.
    fn force_reannounce(&self, index: Option<u16>) -> Result<()>;
    fn force_dht_announce(&self) -> Result<()>;
    fn move_storage(&self, path: &str, mode: MoveMode) -> Result<()>;
    fn rename_file(&self, index: i32, path: &str) -> Result<()>;
    fn prioritize_files(&self, priorities: &[u8]) -> Result<()>;
    fn prioritize_pieces(&self, priorities: &[u8]) -> Result<()>;
    fn add_tracker(&self, tracker: &TrackerSpec) -> Result<()>;
    fn replace_trackers(&self, trackers: &[TrackerSpec]) -> Result<()>;
    fn add_url_seed(&self, url: &str) -> Result<()>;
    fn remove_url_seed(&self, url: &str) -> Result<()>;
    fn connect_peer(&self, peer: &Endpoint) -> Result<()>;
    fn clear_peers(&self) -> Result<()>;
    fn clear_error(&self) -> Result<()>;
    fn flush_cache(&self) -> Result<()>;
    fn set_upload_limit(&self, limit: i32) -> Result<()>;
    fn set_download_limit(&self, limit: i32) -> Result<()>;
    fn set_max_connections(&self, limit: i32) -> Result<()>;
    fn set_max_uploads(&self, limit: i32) -> Result<()>;
    fn set_ssl_certificate(&self, certificate: &str, private_key: &str, dh_params: &str) -> Result<()>;
    fn queue_position_up(&self) -> Result<()>;
    fn queue_position_down(&self) -> Result<()>;
    fn queue_position_top(&self) -> Result<()>;
    fn queue_position_bottom(&self) -> Result<()>;
    fn queue_position_set(&self, position: i32) -> Result<()>;
    fn save_resume_data(&self, flags: ResumeFlags) -> Result<()>;
}

/// Calls that wait for the engine's network thread. Use them only on a thread that may block.
pub trait TorrentQueries: Send + Sync {
    /// Returns false when the metadata does not match the torrent.
    fn set_metadata(&self, metadata: &TorrentInfo) -> Result<bool>;
    fn status(&self) -> Result<TorrentStatus>;
    fn metadata(&self) -> Result<Option<TorrentInfo>>;
    fn trackers(&self) -> Result<Vec<TrackerEntry>>;
    fn url_seeds(&self) -> Result<Vec<String>>;
    fn peers(&self) -> Result<Vec<PeerInfo>>;
    fn piece_availability(&self) -> Result<Vec<i32>>;
    /// Bytes done per file. Counting whole pieces only is cheaper.
    fn file_progress(&self, whole_pieces_only: bool) -> Result<Vec<i64>>;
    fn download_queue(&self) -> Result<Vec<PartialPiece>>;
}
