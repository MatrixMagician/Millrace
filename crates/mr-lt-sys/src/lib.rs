//! Bridge to libtorrent-rasterbar 2.0.10+ and 2.1. Policy belongs in the crates above.
//!
//! Every torrent carries a caller-chosen `key` in libtorrent's user data. Alerts report the key,
//! because an info-hash can change when a hybrid torrent receives its metadata.
//!
//! Functions marked "Blocking" wait for libtorrent's network thread.

#[cxx::bridge(namespace = "mr")]
pub mod ffi {
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    struct InfoHashes {
        has_v1: bool,
        has_v2: bool,
        v1: [u8; 20],
        v2: [u8; 32],
    }

    /// `value` is 0 when there is no error.
    #[derive(Clone, Debug, Default, PartialEq, Eq)]
    struct ErrorInfo {
        value: i32,
        category: String,
        message: String,
    }

    #[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
    struct Endpoint {
        /// An IP address, or an I2P destination.
        address: String,
        port: u16,
    }

    #[derive(Clone, Debug)]
    struct Metric {
        name: String,
        index: i32,
        is_gauge: bool,
    }

    #[derive(Clone, Debug)]
    struct Versions {
        libtorrent: String,
        boost: String,
        openssl: String,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum DiskIo {
        Default,
        Mmap,
        Posix,
        /// Falls back to `Default` before libtorrent 2.1.
        Pread,
    }

    #[derive(Clone, Copy, Debug)]
    struct SessionOptions {
        disk_io: DiskIo,
        pex: bool,
        /// No effect before libtorrent 2.1.
        i2p_pex: bool,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum RemoveMode {
        KeepAll,
        DeletePartfile,
        DeleteFiles,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum PortProtocol {
        Tcp,
        Udp,
    }

    #[derive(Clone, Copy, Debug)]
    struct IpRange4 {
        first: [u8; 4],
        last: [u8; 4],
    }

    #[derive(Clone, Copy, Debug)]
    struct IpRange6 {
        first: [u8; 16],
        last: [u8; 16],
    }

    #[derive(Clone, Copy, Debug)]
    struct LoadLimits {
        max_buffer_size: i32,
        max_pieces: i32,
        max_decode_depth: i32,
        max_decode_tokens: i32,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct TrackerSpec {
        url: String,
        tier: u8,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct RenamedFile {
        index: i32,
        path: String,
    }

    /// The parts of `lt::add_torrent_params` that callers edit.
    #[derive(Clone, Debug, PartialEq)]
    struct ParamsFields {
        name: String,
        save_path: String,
        flags: u64,
        preallocate: bool,
        trackers: Vec<TrackerSpec>,
        url_seeds: Vec<String>,
        file_priorities: Vec<u8>,
        piece_priorities: Vec<u8>,
        renamed_files: Vec<RenamedFile>,
        upload_limit: i32,
        download_limit: i32,
        max_connections: i32,
        max_uploads: i32,
        added_time: i64,
        completed_time: i64,
    }

    #[derive(Clone, Debug)]
    struct ParamsInfo {
        info_hashes: InfoHashes,
        has_metadata: bool,
        comment: String,
        created_by: String,
        creation_date: i64,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct FileEntry {
        path: String,
        size: i64,
        offset: i64,
        is_pad: bool,
    }

    #[derive(Clone, Debug)]
    struct Metadata {
        name: String,
        info_hashes: InfoHashes,
        piece_length: i32,
        num_pieces: i32,
        total_size: i64,
        is_private: bool,
        files: Vec<FileEntry>,
    }

    /// Times named `*_time` are Unix seconds. `last_upload` and `last_download` are on `clock_now`.
    #[derive(Clone, Debug, Default)]
    struct TorrentStatus {
        key: u64,
        info_hashes: InfoHashes,
        state: i32,
        flags: u64,
        error: ErrorInfo,
        name: String,
        save_path: String,
        current_tracker: String,
        has_metadata: bool,
        need_save_resume: bool,
        progress: f32,
        distributed_copies: f32,
        queue_position: i32,
        added_time: i64,
        completed_time: i64,
        last_seen_complete_time: i64,
        last_upload: i64,
        last_download: i64,
        active_seconds: i64,
        finished_seconds: i64,
        seeding_seconds: i64,
        next_announce_seconds: i64,
        all_time_upload: i64,
        all_time_download: i64,
        total_done: i64,
        total_wanted: i64,
        total_wanted_done: i64,
        total_payload_upload: i64,
        total_payload_download: i64,
        total_failed_bytes: i64,
        total_redundant_bytes: i64,
        upload_payload_rate: i32,
        download_payload_rate: i32,
        num_seeds: i32,
        num_peers: i32,
        num_complete: i32,
        num_incomplete: i32,
        list_seeds: i32,
        list_peers: i32,
        num_connections: i32,
        connections_limit: i32,
        uploads_limit: i32,
        num_pieces: i32,
        /// One bit per piece, most significant bit first.
        pieces: Vec<u8>,
    }

    /// A torrent as the session created it.
    #[derive(Clone, Debug, Default)]
    struct InitialState {
        status: TorrentStatus,
        trackers: Vec<TrackerSpec>,
        url_seeds: Vec<String>,
    }

    #[derive(Clone, Debug)]
    struct PeerInfo {
        endpoint: Endpoint,
        is_i2p: bool,
        client: Vec<u8>,
        peer_id: [u8; 20],
        flags: u32,
        source: u8,
        is_web_seed: bool,
        progress: f32,
        payload_up_speed: i32,
        payload_down_speed: i32,
        total_upload: i64,
        total_download: i64,
        downloading_piece: i32,
        pieces: Vec<u8>,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum AnnounceFailure {
        None,
        /// The tracker answered with a failure.
        Rejected,
        /// libtorrent did not send the announce.
        Skipped,
        Other,
    }

    /// `next_announce` and `min_announce` are on `clock_now`.
    #[derive(Clone, Debug)]
    struct AnnounceInfo {
        message: String,
        error: ErrorInfo,
        failure: AnnounceFailure,
        updating: bool,
        next_announce: i64,
        min_announce: i64,
        scrape_complete: i32,
        scrape_incomplete: i32,
        scrape_downloaded: i32,
    }

    #[derive(Clone, Debug)]
    struct TrackerEndpoint {
        local: Endpoint,
        v1: AnnounceInfo,
        v2: AnnounceInfo,
    }

    #[derive(Clone, Debug)]
    struct TrackerEntry {
        url: String,
        tier: u8,
        verified: bool,
        endpoints: Vec<TrackerEndpoint>,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct PartialPiece {
        index: i32,
        blocks: i32,
        finished: i32,
        writing: i32,
        requested: i32,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum AlertKind {
        Other,
        AddTorrent,
        AlertsDropped,
        ExternalIp,
        FastresumeRejected,
        FileCompleted,
        FileError,
        FilePriorities,
        FileRenameFailed,
        FileRenamed,
        I2pError,
        IpBan,
        ListenFailed,
        ListenSucceeded,
        MetadataReceived,
        PeerBan,
        PeerBlocked,
        Performance,
        Portmap,
        PortmapError,
        SaveResumeData,
        SaveResumeDataFailed,
        SessionError,
        SessionStats,
        Socks5,
        StateUpdate,
        StorageMoved,
        StorageMovedFailed,
        TorrentChecked,
        TorrentConflict,
        TorrentDeleteFailed,
        TorrentDeleted,
        TorrentFinished,
        TorrentNeedCert,
        TorrentRemoved,
        TrackerAnnounce,
        TrackerError,
        TrackerReply,
        TrackerWarning,
        UrlSeed,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum BlockReason {
        IpFilter,
        PortFilter,
        I2pMixed,
        PrivilegedPorts,
        UtpDisabled,
        TcpDisabled,
        Other,
    }

    #[derive(Clone, Debug)]
    struct TrackerEvent {
        url: String,
        local: Endpoint,
        /// 1 or 2. Set for `TrackerReply` only.
        protocol_version: u8,
        num_peers: i32,
    }

    #[derive(Clone, Debug)]
    struct ListenEvent {
        local: Endpoint,
        /// Such as `TCP` or `UTP_SSL`.
        protocol: String,
        interface: String,
    }

    #[derive(Clone, Debug)]
    struct PortmapEvent {
        is_upnp: bool,
        local_address: String,
        external_port: i32,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum TorrentFormat {
        V1,
        V2,
        Hybrid,
    }

    #[derive(Clone, Debug)]
    struct NewFile {
        /// Relative to `CreateRequest::parent_path`.
        path: String,
        size: i64,
        is_executable: bool,
    }

    #[derive(Clone, Debug)]
    struct CreateRequest {
        parent_path: String,
        files: Vec<NewFile>,
        /// 0 selects a size automatically.
        piece_size: i32,
        format: TorrentFormat,
        trackers: Vec<TrackerSpec>,
        url_seeds: Vec<String>,
        creator: String,
        comment: String,
        source: String,
        is_private: bool,
    }

    #[derive(Clone, Debug)]
    struct CreatedTorrent {
        data: Vec<u8>,
        piece_size: i32,
    }

    extern "Rust" {
        type AlertWaker;
        fn wake(self: &AlertWaker);

        type CreateProgress;
        /// Returns false to cancel.
        fn on_piece(self: &CreateProgress, done: i32, total: i32) -> bool;
    }

    unsafe extern "C++" {
        include!("mr-lt-sys/shim/shim.h");

        fn versions() -> Versions;
        /// Programs that start after this get none of our files and sockets but the standard three.
        fn close_descriptors_on_exec();
        /// From now on, SIGABRT and SIGSEGV print the heading and their name to stderr. Then this program runs again with
        /// the option, the name of the signal and the addresses of the stack, and the signal takes its usual course
        /// once that has ended. The addresses are those of this process, which is the parent of the new one.
        fn report_crashes(heading: &str, option: &str);
        /// Seconds on libtorrent's monotonic clock.
        fn clock_now() -> i64;
        fn session_metrics() -> Vec<Metric>;

        type SettingsPack;
        fn new_settings_pack() -> UniquePtr<SettingsPack>;
        fn has_setting(name: &str) -> bool;
        /// Fails when no setting of this type has this name.
        fn set_int(self: Pin<&mut SettingsPack>, name: &str, value: i32) -> Result<()>;
        fn set_bool(self: Pin<&mut SettingsPack>, name: &str, value: bool) -> Result<()>;
        fn set_str(self: Pin<&mut SettingsPack>, name: &str, value: &str) -> Result<()>;

        type TorrentInfo;
        fn duplicate(self: &TorrentInfo) -> UniquePtr<TorrentInfo>;
        fn describe(self: &TorrentInfo) -> Result<Metadata>;
        /// Concatenated SHA-1 hashes. Empty for a v2-only torrent.
        fn piece_hashes(self: &TorrentInfo) -> Vec<u8>;
        fn info_section(self: &TorrentInfo) -> Vec<u8>;

        type AddParams;
        fn params_from_torrent(data: &[u8], limits: LoadLimits) -> Result<UniquePtr<AddParams>>;
        fn params_from_magnet(uri: &str) -> Result<UniquePtr<AddParams>>;
        fn params_from_resume(data: &[u8], limits: LoadLimits) -> Result<UniquePtr<AddParams>>;
        fn duplicate(self: &AddParams) -> UniquePtr<AddParams>;
        fn fields(self: &AddParams) -> ParamsFields;
        fn set_fields(self: Pin<&mut AddParams>, fields: &ParamsFields);
        fn info(self: &AddParams) -> ParamsInfo;
        /// Null when the torrent has no metadata yet.
        fn metadata(self: &AddParams) -> UniquePtr<TorrentInfo>;
        fn set_metadata(self: Pin<&mut AddParams>, metadata: &TorrentInfo);
        /// Copies the metadata, comment, creator and creation date.
        fn copy_metadata(self: Pin<&mut AddParams>, from: &AddParams);
        /// Whether these parameters say which pieces are already complete.
        fn has_pieces(self: &AddParams) -> bool;
        fn clear_pieces(self: Pin<&mut AddParams>);
        /// Copies complete, verified and partial pieces.
        fn copy_pieces(self: Pin<&mut AddParams>, from: &AddParams);
        fn to_resume_data(self: &AddParams) -> Result<Vec<u8>>;
        fn to_torrent_file(self: &AddParams) -> Result<Vec<u8>>;

        /// Blocking. Reads and hashes every file.
        fn create_torrent(request: &CreateRequest, progress: &CreateProgress) -> Result<CreatedTorrent>;
        /// How many pieces `create_torrent` would make. Reads no file.
        fn count_pieces(request: &CreateRequest) -> Result<i32>;

        type Session;
        type SessionProxy;
        /// Starts paused.
        fn new_session(settings: &SettingsPack, options: SessionOptions) -> Result<UniquePtr<Session>>;
        /// The waker runs on a libtorrent thread and must return at once.
        fn set_alert_waker(self: &Session, waker: Box<AlertWaker>);
        fn apply_settings(self: &Session, settings: &SettingsPack) -> Result<()>;
        /// The outcome arrives as an `AddTorrent` alert with the same key.
        fn add_torrent(self: &Session, params: &AddParams, key: u64) -> Result<()>;
        fn remove_torrent(self: &Session, torrent: &TorrentHandle, mode: RemoveMode) -> Result<()>;
        fn pause(self: &Session) -> Result<()>;
        fn resume(self: &Session) -> Result<()>;
        fn is_listening(self: &Session) -> bool;
        fn post_torrent_updates(self: &Session) -> Result<()>;
        fn post_session_stats(self: &Session) -> Result<()>;
        fn set_ip_filter(self: &Session, v4: &[IpRange4], v6: &[IpRange6]) -> Result<()>;
        fn configure_peer_classes(self: &Session, ignore_limits_on_lan: bool, limit_utp: bool) -> Result<()>;
        fn add_port_mapping(self: &Session, protocol: PortProtocol, port: u16) -> Result<Vec<i32>>;
        fn delete_port_mapping(self: &Session, mapping: i32) -> Result<()>;
        /// Fails while an earlier batch is alive, because libtorrent reuses its storage.
        fn pop_alerts(self: &Session) -> Result<UniquePtr<AlertBatch>>;
        /// Blocking, up to `milliseconds`.
        fn wait_for_alert(self: &Session, milliseconds: i32) -> bool;
        /// Dropping the proxy blocks until the session has shut down.
        fn abort(self: &Session) -> Result<UniquePtr<SessionProxy>>;

        /// Each key answers once.
        fn take_initial_state(self: &Session, key: u64) -> Result<InitialState>;

        type AlertBatch;
        fn count(self: &AlertBatch) -> usize;
        fn kind(self: &AlertBatch, index: usize) -> Result<AlertKind>;
        fn message(self: &AlertBatch, index: usize) -> Result<String>;
        /// 0 for an alert without a torrent. `TorrentDeleted` and `TorrentDeleteFailed` have hashes only.
        fn torrent_key(self: &AlertBatch, index: usize) -> Result<u64>;
        fn info_hashes(self: &AlertBatch, index: usize) -> Result<InfoHashes>;
        fn error(self: &AlertBatch, index: usize) -> Result<ErrorInfo>;
        /// Null when the torrent is gone.
        fn handle(self: &AlertBatch, index: usize) -> Result<UniquePtr<TorrentHandle>>;
        /// Whether `SaveResumeDataFailed` only means that nothing changed.
        fn is_unmodified(self: &AlertBatch, index: usize) -> Result<bool>;
        fn file_index(self: &AlertBatch, index: usize) -> Result<i32>;
        /// The new file name, the new storage path, the path that failed or the URL of a web seed.
        fn path(self: &AlertBatch, index: usize) -> Result<String>;
        fn old_path(self: &AlertBatch, index: usize) -> Result<String>;
        /// What a web seed answered. Empty when the request itself failed.
        fn server_message(self: &AlertBatch, index: usize) -> Result<String>;
        /// Takes the parameters of `AddTorrent` and `SaveResumeData`.
        fn params(self: &AlertBatch, index: usize) -> Result<UniquePtr<AddParams>>;
        fn conflicting_metadata(self: &AlertBatch, index: usize) -> Result<UniquePtr<TorrentInfo>>;
        fn statuses(self: &AlertBatch, index: usize) -> Result<Vec<TorrentStatus>>;
        fn counters(self: &AlertBatch, index: usize) -> Result<Vec<i64>>;
        fn tracker(self: &AlertBatch, index: usize) -> Result<TrackerEvent>;
        fn listen(self: &AlertBatch, index: usize) -> Result<ListenEvent>;
        fn portmap(self: &AlertBatch, index: usize) -> Result<PortmapEvent>;
        fn peer(self: &AlertBatch, index: usize) -> Result<Endpoint>;
        fn block_reason(self: &AlertBatch, index: usize) -> Result<BlockReason>;

        type TorrentHandle;
        /// 0 when the torrent is gone.
        fn key(self: &TorrentHandle) -> u64;
        fn pause(self: &TorrentHandle) -> Result<()>;
        fn resume(self: &TorrentHandle) -> Result<()>;
        fn set_flags(self: &TorrentHandle, flags: u64, mask: u64) -> Result<()>;
        fn force_recheck(self: &TorrentHandle) -> Result<()>;
        /// A negative index announces to every tracker.
        fn force_reannounce(self: &TorrentHandle, tracker: i32) -> Result<()>;
        fn force_dht_announce(self: &TorrentHandle) -> Result<()>;
        fn move_storage(self: &TorrentHandle, path: &str, mode: u8) -> Result<()>;
        fn rename_file(self: &TorrentHandle, index: i32, path: &str) -> Result<()>;
        fn prioritize_files(self: &TorrentHandle, priorities: &[u8]) -> Result<()>;
        fn prioritize_pieces(self: &TorrentHandle, priorities: &[u8]) -> Result<()>;
        fn add_tracker(self: &TorrentHandle, tracker: &TrackerSpec) -> Result<()>;
        fn replace_trackers(self: &TorrentHandle, trackers: &[TrackerSpec]) -> Result<()>;
        fn add_url_seed(self: &TorrentHandle, url: &str) -> Result<()>;
        fn remove_url_seed(self: &TorrentHandle, url: &str) -> Result<()>;
        fn connect_peer(self: &TorrentHandle, peer: &Endpoint) -> Result<()>;
        fn clear_peers(self: &TorrentHandle) -> Result<()>;
        fn clear_error(self: &TorrentHandle) -> Result<()>;
        fn flush_cache(self: &TorrentHandle) -> Result<()>;
        fn set_upload_limit(self: &TorrentHandle, limit: i32) -> Result<()>;
        fn set_download_limit(self: &TorrentHandle, limit: i32) -> Result<()>;
        fn set_max_connections(self: &TorrentHandle, limit: i32) -> Result<()>;
        fn set_max_uploads(self: &TorrentHandle, limit: i32) -> Result<()>;
        fn set_ssl_certificate(
            self: &TorrentHandle,
            certificate: &str,
            private_key: &str,
            dh_params: &str,
        ) -> Result<()>;
        fn queue_position_up(self: &TorrentHandle) -> Result<()>;
        fn queue_position_down(self: &TorrentHandle) -> Result<()>;
        fn queue_position_top(self: &TorrentHandle) -> Result<()>;
        fn queue_position_bottom(self: &TorrentHandle) -> Result<()>;
        fn queue_position_set(self: &TorrentHandle, position: i32) -> Result<()>;
        fn save_resume_data(self: &TorrentHandle, save_info_dict: bool, only_if_modified: bool) -> Result<()>;

        /// Blocking.
        fn set_metadata(self: &TorrentHandle, metadata: &TorrentInfo) -> Result<bool>;
        /// Blocking.
        fn status(self: &TorrentHandle) -> Result<TorrentStatus>;
        /// Blocking. Null when the torrent has no metadata yet.
        fn metadata(self: &TorrentHandle) -> Result<UniquePtr<TorrentInfo>>;
        /// Blocking.
        fn trackers(self: &TorrentHandle) -> Result<Vec<TrackerEntry>>;
        /// Blocking.
        fn url_seeds(self: &TorrentHandle) -> Result<Vec<String>>;
        /// Blocking.
        fn peers(self: &TorrentHandle) -> Result<Vec<PeerInfo>>;
        /// Blocking.
        fn piece_availability(self: &TorrentHandle) -> Result<Vec<i32>>;
        /// Blocking.
        fn file_progress(self: &TorrentHandle, piece_granularity: bool) -> Result<Vec<i64>>;
        /// Blocking.
        fn download_queue(self: &TorrentHandle) -> Result<Vec<PartialPiece>>;
    }

    impl UniquePtr<AddParams> {}
    impl UniquePtr<AlertBatch> {}
    impl UniquePtr<Session> {}
    impl UniquePtr<SessionProxy> {}
    impl UniquePtr<SettingsPack> {}
    impl UniquePtr<TorrentHandle> {}
    impl UniquePtr<TorrentInfo> {}
}

pub struct AlertWaker(Box<dyn Fn() + Send + Sync>);

impl AlertWaker {
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Box<Self> {
        Box::new(Self(Box::new(wake)))
    }

    fn wake(&self) {
        (self.0)();
    }
}

type OnPiece = Box<dyn Fn(i32, i32) -> bool + Send + Sync>;

pub struct CreateProgress(OnPiece);

impl CreateProgress {
    pub fn new(on_piece: impl Fn(i32, i32) -> bool + Send + Sync + 'static) -> Self {
        Self(Box::new(on_piece))
    }

    fn on_piece(&self, done: i32, total: i32) -> bool {
        (self.0)(done, total)
    }
}

// SAFETY: `lt::session` and `lt::torrent_handle` post work to libtorrent's network thread, and
// libtorrent documents both as safe to use from several threads. `Session` adds an atomic counter.
unsafe impl Send for ffi::Session {}
unsafe impl Sync for ffi::Session {}
unsafe impl Send for ffi::TorrentHandle {}
unsafe impl Sync for ffi::TorrentHandle {}
// SAFETY: these own plain data, or shared data that nothing changes. `&self` methods only read.
unsafe impl Send for ffi::AddParams {}
unsafe impl Sync for ffi::AddParams {}
unsafe impl Send for ffi::SettingsPack {}
unsafe impl Sync for ffi::SettingsPack {}
unsafe impl Send for ffi::TorrentInfo {}
unsafe impl Sync for ffi::TorrentInfo {}
// SAFETY: the proxy only joins libtorrent's threads when it is dropped, which any thread may do.
unsafe impl Send for ffi::SessionProxy {}
