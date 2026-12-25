//! Reads upstream's session settings and turns them into libtorrent's. Keys, defaults and
//! conversions are those of `sessionimpl.cpp`.

use std::net::IpAddr;
use std::sync::Arc;

use mr_config::{Setting, SettingsStore, Utf8Path, Utf8PathBuf, Value, Variant, clean_path};
use mr_engine::{DiskIo, EngineSettings, LoadLimits, SessionOptions, SettingValue, TrackerSpec, has_setting, versions};

use crate::categories::DefaultPaths;
use crate::content::ExcludedNames;
use crate::params::AutoDelete;
use crate::{ContentLayout, Log, LogKind, ShareLimitAction, ShareLimits, ShareLimitsMode, StopCondition};

/// The key of a session setting.
macro_rules! key {
    ($name:literal) => {
        concat!("BitTorrent/Session/", $name)
    };
}

#[derive(Clone)]
pub struct SessionSettings {
    store: Arc<SettingsStore>,
    downloads: Utf8PathBuf,
}

impl SessionSettings {
    /// `downloads` is the default save path of the profile.
    pub fn new(store: Arc<SettingsStore>, downloads: Utf8PathBuf) -> Self {
        // Upstream picks a port once and keeps it.
        let port: i32 = store.get(key!("Port"), -1);
        let port = if port < 0 { rand::random_range(1024..65535) } else { port };
        store.set(key!("Port"), &port);
        if store.get(key!("SSL/Port"), -1) < 0 {
            let other = std::iter::repeat_with(|| rand::random_range(1024..65535)).find(|other| *other != port);
            store.set(key!("SSL/Port"), &other.expect("the iterator does not end"));
        }
        Self { store, downloads }
    }

    fn flag(&self, key: &str, default: bool) -> bool {
        self.store.get(key, default)
    }

    pub(crate) fn value<T: Setting>(&self, key: &str, default: T) -> T {
        self.store.get(key, default)
    }

    fn int(&self, key: &str, default: i32) -> i32 {
        self.store.get(key, default)
    }

    fn text(&self, key: &str) -> String {
        self.store.get(key, String::new())
    }

    pub fn set_torrenting_port(&self, port: u16) {
        self.store.set(key!("Port"), &i32::from(port));
    }

    pub fn default_paths(&self) -> DefaultPaths {
        let save: Utf8PathBuf = self.store.get(key!("DefaultSavePath"), self.downloads.clone());
        DefaultPaths {
            download: self.store.get(key!("TempPath"), save.join("temp")),
            download_enabled: self.flag(key!("TempPathEnabled"), false),
            save,
        }
    }

    /// Without one, the download path follows the save path at the next start only.
    pub fn has_download_path(&self) -> bool {
        self.store.contains(key!("TempPath"))
    }

    pub fn leave_auto_tmm_on_default_path_change(&self) -> bool {
        self.flag(key!("DisableAutoTMMTriggers/DefaultSavePathChanged"), true)
    }

    pub fn auto_tmm_by_default(&self) -> bool {
        !self.flag(key!("DisableAutoTMMByDefault"), true)
    }

    pub fn category_paths_in_manual_mode(&self) -> bool {
        self.flag(key!("UseCategoryPathsInManualMode"), false)
    }

    pub fn leave_auto_tmm_on_category_change(&self) -> bool {
        self.flag(key!("DisableAutoTMMTriggers/CategoryChanged"), false)
    }

    pub fn leave_auto_tmm_on_category_path_change(&self) -> bool {
        self.flag(key!("DisableAutoTMMTriggers/CategorySavePathChanged"), true)
    }

    pub fn uses_database(&self) -> bool {
        self.text(key!("ResumeDataStorageType")) == "SQLite"
    }

    /// Whether the files of a removed torrent go to the trash. Otherwise they are deleted.
    pub(crate) fn trashes_content(&self) -> bool {
        self.text(key!("TorrentContentRemoveOption")) == "MoveToTrash"
    }

    pub fn append_extension(&self) -> bool {
        self.flag(key!("AddExtensionToIncompleteFiles"), false)
    }

    pub fn unwanted_folder(&self) -> bool {
        self.flag(key!("UseUnwantedFolder"), false)
    }

    pub fn preallocate(&self) -> bool {
        self.flag(key!("Preallocation"), false)
    }

    pub fn queueing(&self) -> bool {
        self.flag(key!("QueueingSystemEnabled"), false)
    }

    pub fn add_stopped(&self) -> bool {
        self.flag(key!("AddTorrentStopped"), false)
    }

    pub fn add_to_queue_top(&self) -> bool {
        self.flag(key!("AddTorrentToTopOfQueue"), false)
    }

    pub fn stop_condition(&self) -> StopCondition {
        self.store.get(key!("TorrentStopCondition"), StopCondition::None)
    }

    pub fn content_layout(&self) -> ContentLayout {
        self.store.get(key!("TorrentContentLayout"), ContentLayout::Original)
    }

    pub fn merge_trackers(&self) -> bool {
        self.flag("BitTorrent/MergeTrackersEnabled", false)
    }

    pub fn recheck_on_completion(&self) -> bool {
        self.flag("Preferences/Advanced/RecheckOnCompletion", false)
    }

    pub fn start_paused(&self) -> bool {
        self.flag(key!("StartPaused"), false)
    }

    pub fn refresh_interval_ms(&self) -> u64 {
        self.int(key!("RefreshInterval"), 1500).max(1).unsigned_abs().into()
    }

    /// `None` turns regular saving off.
    pub fn save_interval_minutes(&self) -> Option<u64> {
        u64::try_from(self.int(key!("SaveResumeDataInterval"), 60)).ok().filter(|minutes| *minutes > 0)
    }

    /// `None` waits as long as it takes.
    pub fn shutdown_timeout_seconds(&self) -> Option<u64> {
        u64::try_from(self.int(key!("ShutdownTimeout"), -1)).ok()
    }

    pub fn max_connections_per_torrent(&self) -> i32 {
        limit(self.int(key!("MaxConnectionsPerTorrent"), 100))
    }

    pub fn max_uploads_per_torrent(&self) -> i32 {
        limit(self.int(key!("MaxUploadsPerTorrent"), 4))
    }

    /// `None` when no names are excluded.
    pub fn excluded_names(&self) -> Option<ExcludedNames> {
        let enabled = self.flag("BitTorrent/ExcludedFileNamesEnabled", false);
        enabled.then(|| ExcludedNames::new(&self.store.get(key!("ExcludedFileNames"), Vec::new())))
    }

    pub fn tags(&self) -> Vec<String> {
        self.store.get(key!("Tags"), Vec::new())
    }

    /// Names and save paths from before qBittorrent 4.4, which gave them a file. `None` if there is
    /// something else in their place.
    pub(crate) fn old_categories(&self) -> Option<Vec<(String, Utf8PathBuf)>> {
        let categories = match self.value(key!("Categories"), Value::Invalid) {
            Value::Variant(Variant::TextMap(categories)) => categories,
            Value::Invalid => return Some(Vec::new()),
            _ => return None,
        };
        Some(categories.into_iter().map(|(name, path)| (name, clean_path(&path.unwrap_or_default()))).collect())
    }

    pub fn set_tags(&self, tags: &Vec<String>) {
        self.store.set(key!("Tags"), tags);
    }

    /// Whether a torrent file may go once its torrent was added.
    pub fn deletes_torrent_files(&self) -> bool {
        self.auto_delete() != AutoDelete::Never
    }

    pub(crate) fn auto_delete(&self) -> AutoDelete {
        self.store.get("Core/AutoDeleteAddedTorrentFile", AutoDelete::Never)
    }

    /// The limits for torrents that neither have their own nor get some from their category.
    pub fn share_limits(&self) -> ShareLimits {
        let minutes = |key| self.int(key, ShareLimits::UNLIMITED).max(ShareLimits::UNLIMITED);
        let ratio: f64 = self.store.get(key!("GlobalMaxRatio"), -1.0);
        let mode = self.store.get(key!("ShareLimitsMode"), ShareLimitsMode::MatchAny);
        let action = self.store.get(key!("ShareLimitAction"), ShareLimitAction::Stop);
        ShareLimits {
            ratio: if ratio < 0.0 { -1.0 } else { ratio },
            seeding_minutes: minutes(key!("GlobalMaxSeedingMinutes")),
            inactive_seeding_minutes: minutes(key!("GlobalMaxInactiveSeedingMinutes")),
            mode: if mode == ShareLimitsMode::Default { ShareLimitsMode::MatchAny } else { mode },
            action: if action == ShareLimitAction::Default { ShareLimitAction::Stop } else { action },
        }
    }

    /// `None` saves the all-time totals at the end only.
    pub fn statistics_interval_minutes(&self) -> Option<u64> {
        u64::try_from(self.int(key!("SaveStatisticsInterval"), 15)).ok().filter(|minutes| *minutes > 0)
    }

    pub fn reannounces_on_address_change(&self) -> bool {
        self.flag(key!("ReannounceWhenAddressChanged"), false)
    }

    pub fn uses_alternative_limits(&self) -> bool {
        self.flag(key!("UseAlternativeGlobalSpeedLimit"), false)
    }

    pub fn use_alternative_limits(&self, enabled: bool) {
        self.store.set(key!("UseAlternativeGlobalSpeedLimit"), &enabled);
    }

    fn speed_limit(&self, alternative: bool, download: bool) -> (&'static str, i32) {
        let (key, default) = match (alternative, download) {
            (false, true) => (key!("GlobalDLSpeedLimit"), 0),
            (false, false) => (key!("GlobalUPSpeedLimit"), 0),
            (true, true) => (key!("AlternativeGlobalDLSpeedLimit"), 10),
            (true, false) => (key!("AlternativeGlobalUPSpeedLimit"), 10),
        };
        // Upstream keeps these in KiB/s on disk and passes them around in bytes.
        (key, self.int(key, default).max(0).saturating_mul(1024))
    }

    /// Download and upload in bytes per second. 0 means no limit.
    pub fn speed_limits(&self, alternative: bool) -> (i32, i32) {
        (self.speed_limit(alternative, true).1, self.speed_limit(alternative, false).1)
    }

    /// Ported from `SessionImpl::setGlobalDownloadSpeedLimit`.
    pub fn set_speed_limit(&self, alternative: bool, download: bool, limit: i32) {
        let (key, current) = self.speed_limit(alternative, download);
        if limit != current {
            self.store.set(key, &if limit <= 0 { 0 } else { (limit / 1024).max(1) });
        }
    }

    pub fn banned_addresses(&self) -> Vec<String> {
        self.store.get("State/BannedIPs", Vec::new())
    }

    pub fn set_banned_addresses(&self, addresses: &Vec<String>) {
        self.store.set("State/BannedIPs", addresses);
    }

    /// Trackers for every new torrent that is not private. An empty line starts the next tier.
    pub fn additional_trackers(&self) -> Vec<TrackerSpec> {
        if !self.flag(key!("AddTrackersEnabled"), false) {
            return Vec::new();
        }
        parse_trackers(&self.text(key!("AdditionalTrackers")))
    }

    /// Where to fetch more trackers from, or `None` if that is off.
    pub(crate) fn tracker_list_url(&self) -> Option<String> {
        self.flag(key!("AddTrackersFromURLEnabled"), false).then(|| self.text(key!("AdditionalTrackersURL")))
    }

    /// Settings whose change upstream logs.
    pub(crate) fn switches(&self) -> Switches {
        Switches {
            dht: self.flag(key!("DHTEnabled"), true),
            lsd: self.flag(key!("LSDEnabled"), true),
            pex: self.flag(key!("PeXEnabled"), true),
            anonymous: self.flag(key!("AnonymousModeEnabled"), false),
            encryption: self.int(key!("Encryption"), 0),
        }
    }

    pub(crate) fn network(&self) -> Network {
        Network {
            port: self.int(key!("Port"), -1),
            ssl_port: self.flag(key!("SSL/Enabled"), false).then(|| self.int(key!("SSL/Port"), -1)),
            interface: self.text(key!("Interface")),
            address: self.text(key!("InterfaceAddress")),
        }
    }

    /// In bytes.
    pub fn torrent_size_limit(&self) -> i64 {
        self.store.get("BitTorrent/TorrentFileSizeLimit", 100 * 1024 * 1024)
    }

    pub fn load_limits(&self) -> LoadLimits {
        LoadLimits {
            max_buffer_size: i32::try_from(self.torrent_size_limit()).unwrap_or(i32::MAX),
            max_pieces: 0x20_0000,
            max_decode_depth: self.int("BitTorrent/BdecodeDepthLimit", 100),
            max_decode_tokens: self.int("BitTorrent/BdecodeTokenLimit", 10_000_000),
        }
    }

    /// The file of addresses to refuse, or `None` if that is off.
    pub fn ip_filter_file(&self) -> Option<Utf8PathBuf> {
        self.flag(key!("IPFilteringEnabled"), false).then(|| self.text(key!("IPFilter")).into())
    }

    pub(crate) fn set_ip_filter_file(&self, file: &Utf8Path) {
        self.store.set(key!("IPFilteringEnabled"), &true);
        self.store.set(key!("IPFilter"), &file.to_owned());
    }

    pub fn has_schedule(&self) -> bool {
        self.flag(key!("BandwidthSchedulerEnabled"), false)
    }

    fn backup_folder(&self, switch: &str, key: &str) -> Option<Utf8PathBuf> {
        let folder = || Some(self.text(key)).filter(|path| !path.is_empty()).unwrap_or_else(|| "backup".to_owned());
        self.flag(switch, false).then(|| folder().into())
    }

    /// Where copies of torrent files go, or `None` if that is off. It may be relative.
    pub(crate) fn backups(&self) -> Option<Utf8PathBuf> {
        self.backup_folder(key!("TorrentBackupEnabled"), key!("TorrentBackupDirectory"))
    }

    /// Where those copies go once the torrent is complete, or `None` if they stay.
    pub(crate) fn finished_backups(&self) -> Option<Utf8PathBuf> {
        self.backup_folder(key!("FinishedTorrentBackupDirectoryEnabled"), key!("FinishedTorrentBackupDirectory"))
    }

    pub(crate) fn removes_backups(&self) -> bool {
        self.flag(key!("RemoveTorrentFileBackup"), false)
    }

    pub fn ignores_limits_on_lan(&self) -> bool {
        self.flag(key!("IgnoreLimitsOnLAN"), false)
    }

    pub fn limits_utp(&self) -> bool {
        self.flag(key!("uTPRateLimited"), true)
    }

    pub(crate) fn forwards_ports(&self) -> bool {
        self.flag("Network/PortForwardingEnabled", true)
    }

    /// The port of the embedded tracker, if it is on. A number out of range wraps, as in upstream.
    pub(crate) fn embedded_tracker_port(&self) -> Option<u16> {
        let port = || self.int("Preferences/Advanced/trackerPort", 9000) as u16;
        self.flag("BitTorrent/TrackerEnabled", false).then(port)
    }

    pub(crate) fn forwards_tracker_port(&self) -> bool {
        self.flag("Preferences/Advanced/trackerPortForwarding", false)
    }

    pub fn session_options(&self) -> SessionOptions {
        let disk_io = match self.text(key!("DiskIOType")).as_str() {
            "MMap" | "SimplePreadPwrite" => DiskIo::Mmap,
            "Posix" => DiskIo::Posix,
            "PreadPwrite" => DiskIo::Pread,
            _ => DiskIo::Default,
        };
        SessionOptions {
            disk_io,
            pex: self.flag(key!("PeXEnabled"), true),
            i2p_pex: self.flag(key!("I2P/PeXEnabled"), true),
        }
    }

    /// Settings that upstream gives a new session on top of `engine_settings`.
    pub fn startup_settings(&self, fingerprint: &str, user_agent: &str, log: &Log) -> EngineSettings {
        let mut pack = Pack(self.engine_settings());
        pack.0.extend(self.network().engine_settings(log));
        pack.text("peer_fingerprint", fingerprint);
        pack.text("user_agent", user_agent);
        pack.flag("listen_system_port_fallback", false);
        pack.flag("use_dht_as_fallback", false);
        pack.int("auto_scrape_interval", 1200);
        pack.int("auto_scrape_min_interval", 900);
        pack.0.extend(port_forwarding(self.forwards_ports()));
        pack.flag("enable_set_file_valid_data", true);
        if self.text(key!("DiskIOType")) == "SimplePreadPwrite" {
            pack.int("mmap_file_size_cutoff", i32::MAX);
            pack.int("disk_write_mode", ALWAYS_PWRITE);
        }
        pack.0
    }

    /// Everything but the settings of `Network`. Ported from `SessionImpl::loadLTSettings`.
    pub fn engine_settings(&self) -> EngineSettings {
        let is_2_1 = !versions().libtorrent.starts_with("2.0.");
        let mut pack = Pack::default();
        let pass_int = |pack: &mut Pack, name: &str, key: &str, default: i32| pack.int(name, self.int(key, default));
        let pass_flag =
            |pack: &mut Pack, name: &str, key: &str, default: bool| pack.flag(name, self.flag(key, default));

        let performance = if self.flag(key!("PerformanceWarning"), false) { 1 << 9 } else { 0 };
        // Errors, peers, port mapping, storage, trackers, status, IP block, file progress.
        pack.int("alert_mask", [0, 1, 2, 3, 4, 6, 8, 21].iter().fold(performance, |mask, bit| mask | 1 << bit));

        pass_int(&mut pack, "connection_speed", key!("ConnectionSpeed"), 30);
        pass_flag(&mut pack, "seeding_outgoing_connections", key!("SeedingOutgoingConnectionsEnabled"), true);
        pass_int(&mut pack, "send_socket_buffer_size", key!("SocketSendBufferSize"), 0);
        pass_int(&mut pack, "recv_socket_buffer_size", key!("SocketReceiveBufferSize"), 0);
        pass_int(&mut pack, "listen_queue_size", key!("SocketBacklogSize"), 30);

        let (download, upload) = self.speed_limits(self.uses_alternative_limits());
        pack.int("download_rate_limit", download);
        pack.int("upload_rate_limit", upload);

        pack.int("allowed_enc_level", 2);
        pack.flag("prefer_rc4", true);
        // libtorrent: 0 forced, 1 enabled, 2 disabled.
        let policy = match self.int(key!("Encryption"), 0) {
            0 => 1,
            1 => 0,
            _ => 2,
        };
        pack.int("out_enc_policy", policy);
        pack.int("in_enc_policy", policy);
        pass_int(&mut pack, "active_checking", key!("MaxActiveCheckingTorrents"), 1);

        let i2p = self.flag(key!("I2P/Enabled"), false);
        let i2p_address = self.store.get(key!("I2P/Address"), "127.0.0.1".to_owned());
        pack.text("i2p_hostname", if i2p { &i2p_address } else { "" });
        pack.int("i2p_port", if i2p { self.int(key!("I2P/Port"), 7656) } else { 0 });
        pack.flag("allow_i2p_mixed", i2p && self.flag(key!("I2P/MixedMode"), false));
        pack.int("i2p_inbound_quantity", self.int(key!("I2P/InboundQuantity"), 3).clamp(1, 16));
        pack.int("i2p_outbound_quantity", self.int(key!("I2P/OutboundQuantity"), 3).clamp(1, 16));
        pack.int("i2p_inbound_length", self.int(key!("I2P/InboundLength"), 3).clamp(0, 7));
        pack.int("i2p_outbound_length", self.int(key!("I2P/OutboundLength"), 3).clamp(0, 7));
        pack.newer_int("i2p_inbound_length_variance", self.int(key!("I2P/InboundLengthVariance"), 0).clamp(-7, 7));
        pack.newer_int("i2p_outbound_length_variance", self.int(key!("I2P/OutboundLengthVariance"), 0).clamp(-7, 7));

        self.proxy(&mut pack);

        pass_flag(&mut pack, "announce_to_all_trackers", key!("AnnounceToAllTrackers"), false);
        pass_flag(&mut pack, "announce_to_all_tiers", key!("AnnounceToAllTiers"), true);
        pass_int(&mut pack, "peer_turnover", key!("PeerTurnover"), 4);
        pass_int(&mut pack, "peer_turnover_cutoff", key!("PeerTurnoverCutOff"), 90);
        pass_int(&mut pack, "peer_turnover_interval", key!("PeerTurnoverInterval"), 300);
        // Upstream raised the default with libtorrent 2.1.3.
        let queue_size = if is_2_1 && patch_version() >= 3 { 1500 } else { 500 };
        pass_int(&mut pack, "max_out_request_queue", key!("RequestQueueSize"), queue_size);
        pass_int(&mut pack, "max_allowed_in_request_queue", key!("MaxOutstandingBlockRequests"), 2000);
        pass_int(&mut pack, "metadata_token_limit", "BitTorrent/BdecodeTokenLimit", 10_000_000);

        pass_int(&mut pack, "aio_threads", key!("AsyncIOThreadsCount"), 10);
        pass_int(&mut pack, "hashing_threads", key!("HashingThreadsCount"), 1);
        // Below 0, libtorrent takes memory until the system ends the program.
        pack.int("file_pool_size", self.int(key!("FilePoolSize"), 100).max(0));
        pack.int("checking_mem_usage", self.int(key!("CheckingMemUsageSize"), 32).saturating_mul(64));
        let disk_queue = if is_2_1 { 100 * 1024 * 1024 } else { 1024 * 1024 };
        pass_int(&mut pack, "max_queued_disk_bytes", key!("DiskQueueSize"), disk_queue);
        let cache_mode = |key| match self.text(key).as_str() {
            "DisableOSCache" => 2,
            "WriteThrough" => 3,
            _ => 0,
        };
        // Write-through is not a read mode.
        pack.int("disk_io_read_mode", cache_mode(key!("DiskIOReadMode")) % 3);
        pack.int("disk_io_write_mode", cache_mode(key!("DiskIOWriteMode")));
        pass_flag(&mut pack, "piece_extent_affinity", key!("PieceExtentAffinity"), false);
        pack.int("suggest_mode", self.flag(key!("SuggestMode"), false).into());
        pack.int("send_buffer_watermark", self.int(key!("SendBufferWatermark"), 500).saturating_mul(1024));
        pack.int("send_buffer_low_watermark", self.int(key!("SendBufferLowWatermark"), 10).saturating_mul(1024));
        pass_int(&mut pack, "send_buffer_watermark_factor", key!("SendBufferWatermarkFactor"), 50);
        pass_flag(&mut pack, "anonymous_mode", key!("AnonymousModeEnabled"), false);

        if self.queueing() {
            pack.int("active_downloads", self.int(key!("MaxActiveDownloads"), 3).max(-1));
            pack.int("active_limit", self.int(key!("MaxActiveTorrents"), 5).max(-1));
            pack.int("active_seeds", self.int(key!("MaxActiveUploads"), 3).max(-1));
            pass_flag(&mut pack, "dont_count_slow_torrents", key!("IgnoreSlowTorrentsForQueueing"), false);
            pack.int("inactive_down_rate", self.int(key!("SlowTorrentsDownloadRate"), 2).saturating_mul(1024));
            pack.int("inactive_up_rate", self.int(key!("SlowTorrentsUploadRate"), 2).saturating_mul(1024));
            pass_int(&mut pack, "auto_manage_startup", key!("SlowTorrentsInactivityTimer"), 60);
        } else {
            for name in ["active_downloads", "active_seeds", "active_limit"] {
                pack.int(name, -1);
            }
        }
        for name in ["active_tracker_limit", "active_dht_limit", "active_lsd_limit"] {
            pack.int(name, -1);
        }
        pack.int("alert_queue_size", i32::MAX / 2);

        let (first_port, last_port) = (self.int(key!("OutgoingPortsMin"), 0), self.int(key!("OutgoingPortsMax"), 0));
        pack.int("outgoing_port", first_port);
        pack.int("num_outgoing_ports", last_port.saturating_sub(first_port));
        let lease = self.int(key!("UPnPLeaseDuration"), 0);
        pack.int("upnp_lease_duration", lease);
        pack.newer_int("natpmp_lease_duration", lease);
        pass_int(&mut pack, "peer_dscp", key!("PeerToS"), 1);
        pass_flag(&mut pack, "rate_limit_ip_overhead", key!("IncludeOverheadInLimits"), false);
        pack.text("announce_ip", &self.text(key!("AnnounceIP")));
        pack.newer_int("announce_port", self.int(key!("AnnouncePort"), 0));
        pass_int(&mut pack, "max_concurrent_http_announces", key!("MaxConcurrentHTTPAnnounces"), 50);
        pass_int(&mut pack, "stop_tracker_timeout", key!("StopTrackerTimeout"), 2);
        pack.int("connections_limit", limit(self.int(key!("MaxConnections"), 500)));
        pack.int("unchoke_slots_limit", limit(self.int(key!("MaxUploads"), 20)));

        let protocol = self.text(key!("BTProtocol"));
        for (name, enabled) in [("tcp", protocol != "UTP"), ("utp", protocol != "TCP")] {
            pack.flag(&format!("enable_incoming_{name}"), enabled);
            pack.flag(&format!("enable_outgoing_{name}"), enabled);
        }
        pack.int("mixed_mode_algorithm", (self.text(key!("uTPMixedMode")) == "Proportional").into());
        pass_int(&mut pack, "resolver_cache_timeout", key!("HostnameCacheTTL"), 1200);
        pass_flag(&mut pack, "allow_idna", key!("IDNSupportEnabled"), false);
        pass_flag(&mut pack, "allow_multiple_connections_per_ip", key!("MultiConnectionsPerIp"), false);
        pack.newer_flag("allow_multiple_connections_per_pid", self.flag(key!("MultiConnectionsPerPeerID"), false));
        pass_flag(&mut pack, "validate_https_trackers", key!("ValidateHTTPSTrackerCertificate"), true);
        pass_flag(&mut pack, "ssrf_mitigation", key!("SSRFMitigation"), true);
        pass_flag(&mut pack, "no_connect_privileged_ports", key!("BlockPeersOnPrivilegedPorts"), false);
        pass_flag(&mut pack, "apply_ip_filter_to_trackers", key!("TrackerFilteringEnabled"), false);
        let nodes = self.text(key!("DHTBootstrapNodes"));
        pack.text("dht_bootstrap_nodes", if nodes.is_empty() { DHT_BOOTSTRAP_NODES } else { &nodes });
        if has_setting("webtorrent_stun_server") {
            let server = self.store.get(key!("WebTorrentSTUNServer"), "stun.l.google.com:19302".to_owned());
            pack.text("webtorrent_stun_server", &server);
        }
        pass_flag(&mut pack, "enable_dht", key!("DHTEnabled"), true);
        pass_flag(&mut pack, "enable_lsd", key!("LSDEnabled"), true);
        pack.int("choking_algorithm", if self.text(key!("ChokingAlgorithm")) == "RateBased" { 2 } else { 0 });
        let seed_choking = match self.text(key!("SeedChokingAlgorithm")).as_str() {
            "RoundRobin" => 0,
            "AntiLeech" => 2,
            _ => 1,
        };
        pack.int("seed_choking_algorithm", seed_choking);
        pack.0
    }

    /// Whether peers are reached through the proxy. The session then has no TCP socket to listen on.
    pub(crate) fn proxies_peers(&self) -> bool {
        self.flag("Network/Proxy/Profiles/BitTorrent", false)
            && self.flag(key!("ProxyPeerConnections"), false)
            && !matches!(self.text("Network/Proxy/Type").as_str(), "" | "None")
    }

    fn proxy(&self, pack: &mut Pack) {
        let get = |name: &str| self.text(&format!("Network/Proxy/{name}"));
        let authenticated = self.flag("Network/Proxy/AuthEnabled", false);
        let kind = match (get("Type").as_str(), authenticated) {
            _ if !self.flag("Network/Proxy/Profiles/BitTorrent", false) => 0,
            ("SOCKS4", _) => 1,
            ("SOCKS5", false) => 2,
            ("SOCKS5", true) => 3,
            ("HTTP", false) => 4,
            ("HTTP", true) => 5,
            _ => 0,
        };
        pack.int("proxy_type", kind);
        if kind == 0 {
            return;
        }
        pack.text("proxy_hostname", &self.store.get("Network/Proxy/IP", "0.0.0.0".to_owned()));
        pack.int("proxy_port", self.int("Network/Proxy/Port", 8080));
        if authenticated {
            pack.text("proxy_username", &get("Username"));
            pack.text("proxy_password", &get("Password"));
        }
        pack.flag("proxy_peer_connections", self.flag(key!("ProxyPeerConnections"), false));
        pack.flag("proxy_hostnames", self.flag("Network/Proxy/HostnameLookupEnabled", true));
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Switches {
    pub dht: bool,
    pub lsd: bool,
    pub pex: bool,
    pub anonymous: bool,
    encryption: i32,
}

impl Switches {
    /// Each switch as upstream logs it.
    pub fn describe(&self) -> [(&'static str, &'static str); 5] {
        let on = |enabled| if enabled { "ON" } else { "OFF" };
        let encryption = match self.encryption {
            0 => "ON",
            1 => "FORCED",
            _ => "OFF",
        };
        [
            ("Distributed Hash Table (DHT) support", on(self.dht)),
            ("Local Peer Discovery support", on(self.lsd)),
            ("Peer Exchange (PeX) support", on(self.pex)),
            ("Anonymous mode", on(self.anonymous)),
            ("Encryption support", encryption),
        ]
    }
}

/// What the session listens on. Applying it again without a change would only repeat the log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Network {
    port: i32,
    ssl_port: Option<i32>,
    interface: String,
    address: String,
}

impl Network {
    /// Ported from `SessionImpl::applyNetworkInterfacesSettings`.
    pub fn engine_settings(&self, log: &Log) -> EngineSettings {
        let mut pack = Pack::default();
        if self.port > 0 {
            pack.int("max_retry_port_bind", 0);
        }
        let mut ports = vec![self.port.to_string()];
        ports.extend(self.ssl_port.map(|port| format!("{port}s")));
        let addresses = listen_addresses(&self.interface, &self.address, &interface_addresses(), log);
        let endpoint = |address: &String, port: &String| match address.parse::<IpAddr>() {
            Ok(IpAddr::V6(address)) => format!("[{address}]:{port}"),
            _ => format!("{address}:{port}"),
        };
        let endpoints: Vec<String> =
            addresses.iter().flat_map(|address| ports.iter().map(move |port| endpoint(address, port))).collect();
        let endpoints = endpoints.join(",");
        log.add(LogKind::Normal, format!("Trying to listen on the following list of IP addresses: \"{endpoints}\""));
        pack.text("listen_interfaces", &endpoints);
        let outgoing: Vec<String> =
            addresses.into_iter().filter(|address| address != "0.0.0.0" && address != "::").collect();
        pack.text("outgoing_interfaces", &outgoing.join(","));
        pack.0
    }
}

/// One URL per line. An empty line begins the next tier. Ported from `parseTrackerEntries`.
pub fn parse_trackers(text: &str) -> Vec<TrackerSpec> {
    let mut tier = 0_u8;
    let mut trackers = Vec::new();
    for line in text.split('\n').map(str::trim) {
        if line.is_empty() {
            tier = tier.saturating_add(1);
        } else {
            trackers.push(TrackerSpec { url: line.to_owned(), tier });
        }
    }
    trackers
}

/// Ported from `SessionImpl::enablePortMapping` and `disablePortMapping`.
pub(crate) fn port_forwarding(enabled: bool) -> EngineSettings {
    let mut pack = Pack::default();
    pack.flag("enable_upnp", enabled);
    pack.flag("enable_natpmp", enabled);
    pack.0
}

/// `lt::settings_pack::mmap_write_mode_t::always_pwrite`.
const ALWAYS_PWRITE: i32 = 0;
const DHT_BOOTSTRAP_NODES: &str = "dht.libtorrent.org:25401, dht.transmissionbt.com:6881, router.bt.ouinet.work:6881";

fn patch_version() -> u32 {
    versions().libtorrent.split('.').nth(2).and_then(|patch| patch.parse().ok()).unwrap_or(0)
}

/// Upstream stores "no limit" as -1 and reads anything below 1 as that.
fn limit(value: i32) -> i32 {
    if value > 0 { value } else { -1 }
}

/// Each address of this machine with the name of its interface.
fn interface_addresses() -> Vec<(String, IpAddr)> {
    let interfaces = nix::ifaddrs::getifaddrs().into_iter().flatten();
    let address = |storage: nix::sys::socket::SockaddrStorage| {
        let v4 = storage.as_sockaddr_in().map(|address| IpAddr::V4(address.ip()));
        v4.or_else(|| storage.as_sockaddr_in6().map(|address| IpAddr::V6(address.ip())))
    };
    interfaces.filter_map(|entry| Some((entry.interface_name, address(entry.address?)?))).collect()
}

/// What to listen on. When the configured interface or address is missing, the result still names
/// it. libtorrent then listens nowhere until it appears, and no traffic takes another way out.
/// Ported from `SessionImpl::getListeningIPs`.
fn listen_addresses(interface: &str, address: &str, present: &[(String, IpAddr)], log: &Log) -> Vec<String> {
    let every_v4 = address == "0.0.0.0";
    let every_v6 = address == "::";
    let configured: Option<IpAddr> = address.parse().ok();
    if !address.is_empty() && configured.is_none() {
        log.add(LogKind::Critical, format!("The configured network address is invalid. Address: \"{address}\""));
        return vec![address.to_owned()];
    }
    if interface.is_empty() {
        match address {
            "" => return vec!["0.0.0.0".to_owned(), "::".to_owned()],
            _ if every_v4 || every_v6 => return vec![address.to_owned()],
            _ => {}
        }
    } else if !present.iter().any(|(name, _)| name == interface) {
        log.add(LogKind::Critical, format!("The configured network interface is invalid. Interface: \"{interface}\""));
        return vec![interface.to_owned()];
    } else if address.is_empty() {
        return vec![interface.to_owned()];
    }
    let wanted =
        |found: &IpAddr| (every_v4 && found.is_ipv4()) || (every_v6 && found.is_ipv6()) || configured == Some(*found);
    let on_interface = present.iter().filter(|(name, _)| interface.is_empty() || name == interface);
    let found: Vec<String> =
        on_interface.map(|(_, found)| found).filter(|found| wanted(found)).map(IpAddr::to_string).collect();
    if found.is_empty() {
        let text = format!("Failed to find the configured network address to listen on. Address: \"{address}\"");
        log.add(LogKind::Critical, text);
        // Upstream returns the address here too. For "every address" of an interface that has none,
        // it would then listen on the other interfaces. See V13 in docs/spec-review.md.
        let every = every_v4 || every_v6;
        return vec![if every { interface } else { address }.to_owned()];
    }
    found
}

#[derive(Default)]
struct Pack(EngineSettings);

impl Pack {
    fn int(&mut self, name: &str, value: i32) {
        self.0.insert(name.to_owned(), SettingValue::Int(value));
    }

    fn flag(&mut self, name: &str, value: bool) {
        self.0.insert(name.to_owned(), SettingValue::Bool(value));
    }

    fn text(&mut self, name: &str, value: &str) {
        self.0.insert(name.to_owned(), SettingValue::Str(value.to_owned()));
    }

    /// For a setting that the oldest supported libtorrent lacks.
    fn newer_int(&mut self, name: &str, value: i32) {
        if has_setting(name) {
            self.int(name, value);
        }
    }

    fn newer_flag(&mut self, name: &str, value: bool) {
        if has_setting(name) {
            self.flag(name, value);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Arc;

    use mr_config::{SettingsStore, Utf8PathBuf};
    use mr_engine::{EngineSettings, LibtorrentEngine, SettingValue};

    use super::{SessionSettings, listen_addresses};
    use crate::{Log, ShareLimitAction, ShareLimitsMode};

    fn settings(text: &str) -> (tempfile::TempDir, SessionSettings) {
        let directory = tempfile::tempdir().unwrap();
        let path = Utf8PathBuf::from_path_buf(directory.path().join("a.conf")).unwrap();
        fs::write(&path, format!("[BitTorrent]\n{text}")).unwrap();
        let store = Arc::new(SettingsStore::open(path).unwrap());
        (directory, SessionSettings::new(store, "/downloads".into()))
    }

    fn int(settings: &EngineSettings, name: &str) -> i32 {
        match settings.get(name) {
            Some(SettingValue::Int(value)) => *value,
            other => panic!("{name} is {other:?}"),
        }
    }

    /// Every setting that upstream passes to libtorrent, from the generated checklist.
    #[test]
    fn every_upstream_setting_is_passed() {
        let checklist = include_str!("../../../docs/parity/7.3-session-settings.md");
        let expected: Vec<&str> = checklist
            .split('`')
            .filter_map(|word| word.strip_prefix("settings_pack::"))
            .filter(|name| mr_engine::has_setting(name))
            .collect();
        assert!(expected.len() > 90, "{}", expected.len());
        let log = Log::default();
        let text = "Session\\QueueingSystemEnabled=true\nSession\\DiskIOType=SimplePreadPwrite\n\n[Network]\nProxy\\Type=SOCKS5\nProxy\\AuthEnabled=true\nProxy\\Profiles\\BitTorrent=true\n";
        let actual = settings(text).1.startup_settings("-MR0100-", "Millrace", &log);
        let missing: Vec<_> = expected.iter().filter(|name| !actual.contains_key(**name)).collect();
        assert!(missing.is_empty(), "{missing:?}");
        // libtorrent accepts every name and type.
        LibtorrentEngine::new(
            &settings("Session\\Interface=lo\n\n[Network]\nPortForwardingEnabled=false\n")
                .1
                .startup_settings("-MR0100-", "Millrace", &log),
            settings("").1.session_options(),
        )
        .unwrap();
    }

    #[test]
    fn conversions_match_upstream() {
        let text = "Session\\Encryption=1\nSession\\GlobalDLSpeedLimit=100\nSession\\MaxConnections=0\nSession\\BTProtocol=TCP\nSession\\ChokingAlgorithm=RateBased\nSession\\DiskIOReadMode=DisableOSCache\nSession\\DiskIOWriteMode=WriteThrough\nSession\\FilePoolSize=-5\n";
        let pack = settings(text).1.engine_settings();
        for (name, value) in [
            ("in_enc_policy", 0),
            ("download_rate_limit", 102_400),
            ("connections_limit", -1),
            ("choking_algorithm", 2),
            ("disk_io_read_mode", 2),
            ("disk_io_write_mode", 3),
            ("file_pool_size", 0),
            ("active_downloads", -1),
            ("proxy_type", 0),
            ("send_buffer_watermark", 512_000),
        ] {
            assert_eq!(int(&pack, name), value, "{name}");
        }
        assert_eq!(pack["enable_outgoing_utp"], SettingValue::Bool(false));
        assert!(!pack.contains_key("proxy_hostname"));
    }

    fn shown(pack: &EngineSettings, name: &str) -> String {
        match &pack[name] {
            SettingValue::Int(value) => value.to_string(),
            SettingValue::Bool(value) => value.to_string(),
            SettingValue::Str(value) => value.clone(),
        }
    }

    /// The defaults are those of the constructor of upstream's `SessionImpl`.
    #[test]
    fn each_key_changes_its_libtorrent_setting() {
        let is_2_1 = mr_engine::has_setting("webtorrent_stun_server");
        let (disk_queue, requests) = if is_2_1 { ("104857600", "1500") } else { ("1048576", "500") };
        let nodes = "dht.libtorrent.org:25401, dht.transmissionbt.com:6881, router.bt.ouinet.work:6881";
        let plain = [
            ("DHTBootstrapNodes=a:1", "dht_bootstrap_nodes", nodes, "a:1"),
            ("WebTorrentSTUNServer=b:2", "webtorrent_stun_server", "stun.l.google.com:19302", "b:2"),
            ("DHTEnabled=false", "enable_dht", "true", "false"),
            ("LSDEnabled=false", "enable_lsd", "true", "false"),
            ("TrackerFilteringEnabled=true", "apply_ip_filter_to_trackers", "false", "true"),
            ("AnnounceToAllTrackers=true", "announce_to_all_trackers", "false", "true"),
            ("AnnounceToAllTiers=false", "announce_to_all_tiers", "true", "false"),
            ("AsyncIOThreadsCount=4", "aio_threads", "10", "4"),
            ("HashingThreadsCount=2", "hashing_threads", "1", "2"),
            ("FilePoolSize=5", "file_pool_size", "100", "5"),
            ("CheckingMemUsageSize=2", "checking_mem_usage", "2048", "128"),
            ("DiskQueueSize=7", "max_queued_disk_bytes", disk_queue, "7"),
            ("DiskIOReadMode=DisableOSCache", "disk_io_read_mode", "0", "2"),
            ("DiskIOWriteMode=DisableOSCache", "disk_io_write_mode", "0", "2"),
            ("DiskIOWriteMode=WriteThrough", "disk_io_write_mode", "0", "3"),
            ("PieceExtentAffinity=true", "piece_extent_affinity", "false", "true"),
            ("SuggestMode=true", "suggest_mode", "0", "1"),
            ("SendBufferWatermark=1", "send_buffer_watermark", "512000", "1024"),
            ("SendBufferLowWatermark=1", "send_buffer_low_watermark", "10240", "1024"),
            ("SendBufferWatermarkFactor=60", "send_buffer_watermark_factor", "50", "60"),
            ("ConnectionSpeed=9", "connection_speed", "30", "9"),
            ("SeedingOutgoingConnectionsEnabled=false", "seeding_outgoing_connections", "true", "false"),
            ("SocketSendBufferSize=8", "send_socket_buffer_size", "0", "8"),
            ("SocketReceiveBufferSize=8", "recv_socket_buffer_size", "0", "8"),
            ("SocketBacklogSize=8", "listen_queue_size", "30", "8"),
            ("AnonymousModeEnabled=true", "anonymous_mode", "false", "true"),
            ("OutgoingPortsMin=10", "outgoing_port", "0", "10"),
            ("OutgoingPortsMax=20", "num_outgoing_ports", "0", "20"),
            ("UPnPLeaseDuration=6", "upnp_lease_duration", "0", "6"),
            ("UPnPLeaseDuration=6", "natpmp_lease_duration", "0", "6"),
            ("PeerToS=2", "peer_dscp", "1", "2"),
            ("IncludeOverheadInLimits=true", "rate_limit_ip_overhead", "false", "true"),
            ("AnnounceIP=192.0.2.1", "announce_ip", "", "192.0.2.1"),
            ("AnnouncePort=99", "announce_port", "0", "99"),
            ("MaxConcurrentHTTPAnnounces=3", "max_concurrent_http_announces", "50", "3"),
            ("StopTrackerTimeout=3", "stop_tracker_timeout", "2", "3"),
            ("MaxConnections=0", "connections_limit", "500", "-1"),
            ("MaxUploads=0", "unchoke_slots_limit", "20", "-1"),
            ("BTProtocol=UTP", "enable_incoming_tcp", "true", "false"),
            ("BTProtocol=UTP", "enable_outgoing_tcp", "true", "false"),
            ("BTProtocol=TCP", "enable_incoming_utp", "true", "false"),
            ("BTProtocol=TCP", "enable_outgoing_utp", "true", "false"),
            ("uTPMixedMode=Proportional", "mixed_mode_algorithm", "0", "1"),
            ("HostnameCacheTTL=5", "resolver_cache_timeout", "1200", "5"),
            ("IDNSupportEnabled=true", "allow_idna", "false", "true"),
            ("MultiConnectionsPerIp=true", "allow_multiple_connections_per_ip", "false", "true"),
            ("MultiConnectionsPerPeerID=true", "allow_multiple_connections_per_pid", "false", "true"),
            ("ValidateHTTPSTrackerCertificate=false", "validate_https_trackers", "true", "false"),
            ("SSRFMitigation=false", "ssrf_mitigation", "true", "false"),
            ("BlockPeersOnPrivilegedPorts=true", "no_connect_privileged_ports", "false", "true"),
            ("ChokingAlgorithm=RateBased", "choking_algorithm", "0", "2"),
            ("SeedChokingAlgorithm=RoundRobin", "seed_choking_algorithm", "1", "0"),
            ("SeedChokingAlgorithm=AntiLeech", "seed_choking_algorithm", "1", "2"),
            ("PeerTurnover=5", "peer_turnover", "4", "5"),
            ("PeerTurnoverCutOff=5", "peer_turnover_cutoff", "90", "5"),
            ("PeerTurnoverInterval=5", "peer_turnover_interval", "300", "5"),
            ("RequestQueueSize=5", "max_out_request_queue", requests, "5"),
            ("MaxOutstandingBlockRequests=5", "max_allowed_in_request_queue", "2000", "5"),
            ("Encryption=1", "in_enc_policy", "1", "0"),
            ("Encryption=2", "out_enc_policy", "1", "2"),
            ("MaxActiveCheckingTorrents=2", "active_checking", "1", "2"),
            ("GlobalDLSpeedLimit=3", "download_rate_limit", "0", "3072"),
            ("GlobalUPSpeedLimit=3", "upload_rate_limit", "0", "3072"),
            ("UseAlternativeGlobalSpeedLimit=true", "download_rate_limit", "0", "10240"),
            ("QueueingSystemEnabled=true", "active_downloads", "-1", "3"),
            ("I2P\\Enabled=true", "i2p_hostname", "", "127.0.0.1"),
            ("I2P\\Enabled=true", "i2p_port", "0", "7656"),
            ("I2P\\Address=a", "i2p_hostname", "", ""),
            ("I2P\\MixedMode=true", "allow_i2p_mixed", "false", "false"),
            ("I2P\\InboundQuantity=99", "i2p_inbound_quantity", "3", "16"),
            ("I2P\\OutboundQuantity=0", "i2p_outbound_quantity", "3", "1"),
            ("I2P\\InboundLength=99", "i2p_inbound_length", "3", "7"),
            ("I2P\\OutboundLength=-1", "i2p_outbound_length", "3", "0"),
            ("I2P\\InboundLengthVariance=99", "i2p_inbound_length_variance", "0", "7"),
            ("I2P\\OutboundLengthVariance=-99", "i2p_outbound_length_variance", "0", "-7"),
        ];
        let queueing = [
            ("MaxActiveDownloads=-5", "active_downloads", "3", "-1"),
            ("MaxActiveUploads=9", "active_seeds", "3", "9"),
            ("MaxActiveTorrents=9", "active_limit", "5", "9"),
            ("IgnoreSlowTorrentsForQueueing=true", "dont_count_slow_torrents", "false", "true"),
            ("SlowTorrentsDownloadRate=3", "inactive_down_rate", "2048", "3072"),
            ("SlowTorrentsUploadRate=3", "inactive_up_rate", "2048", "3072"),
            ("SlowTorrentsInactivityTimer=3", "auto_manage_startup", "60", "3"),
        ];
        let i2p = [
            ("I2P\\Address=a", "i2p_hostname", "127.0.0.1", "a"),
            ("I2P\\Port=1", "i2p_port", "7656", "1"),
            ("I2P\\MixedMode=true", "allow_i2p_mixed", "false", "true"),
        ];
        let alternative = [
            ("AlternativeGlobalDLSpeedLimit=1", "download_rate_limit", "10240", "1024"),
            ("AlternativeGlobalUPSpeedLimit=1", "upload_rate_limit", "10240", "1024"),
        ];
        /// A line, the setting of libtorrent, and its value without and with the line.
        type Row = (&'static str, &'static str, &'static str, &'static str);
        let tables: [(&str, &[Row]); 4] = [
            ("", &plain),
            ("Session\\QueueingSystemEnabled=true\n", &queueing),
            ("Session\\I2P\\Enabled=true\n", &i2p),
            ("Session\\UseAlternativeGlobalSpeedLimit=true\n", &alternative),
        ];
        for (base, rows) in tables {
            let before = settings(base).1.engine_settings();
            for &(line, name, default, changed) in rows.iter().filter(|(_, name, ..)| mr_engine::has_setting(name)) {
                let after = settings(&format!("{base}Session\\{line}\n")).1.engine_settings();
                assert_eq!((&*shown(&before, name), &*shown(&after, name)), (default, changed), "{line} {name}");
            }
        }
        let warnings = |text| int(&settings(text).1.engine_settings(), "alert_mask") & (1 << 9) != 0;
        assert_eq!((warnings(""), warnings("Session\\PerformanceWarning=true\n")), (false, true));
    }

    /// What upstream passes whatever the settings say, but for the last three.
    #[test]
    fn fixed_libtorrent_settings() {
        let text = "Session\\DiskIOType=SimplePreadPwrite\nBdecodeTokenLimit=5\n";
        let pack = settings(text).1.startup_settings("-MR0100-", "Millrace", &Log::default());
        for (name, value) in [
            ("peer_fingerprint", "-MR0100-"),
            ("user_agent", "Millrace"),
            ("listen_system_port_fallback", "false"),
            ("use_dht_as_fallback", "false"),
            ("auto_scrape_interval", "1200"),
            ("auto_scrape_min_interval", "900"),
            ("enable_set_file_valid_data", "true"),
            ("allowed_enc_level", "2"),
            ("prefer_rc4", "true"),
            ("active_tracker_limit", "-1"),
            ("active_dht_limit", "-1"),
            ("active_lsd_limit", "-1"),
            ("alert_queue_size", "1073741823"),
            ("max_retry_port_bind", "0"),
            ("mmap_file_size_cutoff", "2147483647"),
            ("disk_write_mode", "0"),
            ("metadata_token_limit", "5"),
        ] {
            assert_eq!(shown(&pack, name), value, "{name}");
        }
        let plain = settings("").1.startup_settings("-MR0100-", "Millrace", &Log::default());
        assert_eq!(shown(&plain, "metadata_token_limit"), "10000000");
        assert!(!plain.contains_key("mmap_file_size_cutoff") && !plain.contains_key("disk_write_mode"));
    }

    #[test]
    fn a_proxy_is_used_only_for_what_the_settings_name() {
        let proxy = |lines: &str| settings(&format!("Session\\ProxyPeerConnections=true\n\n[Network]\n{lines}")).1;
        let on =
            "Proxy\\Profiles\\BitTorrent=true\nProxy\\IP=192.0.2.1\nProxy\\Port=@Variant(\\0\\0\\0\\x85\\x4\\x38)\n";
        for (kind, is_authenticated, expected) in [
            ("None", false, 0),
            ("SOCKS4", false, 1),
            ("SOCKS4", true, 1),
            ("SOCKS5", false, 2),
            ("SOCKS5", true, 3),
            ("HTTP", false, 4),
            ("HTTP", true, 5),
        ] {
            let lines = format!(
                "{on}Proxy\\Type={kind}\nProxy\\AuthEnabled={is_authenticated}\nProxy\\Username=u\nProxy\\Password=p\n"
            );
            let settings = proxy(&lines);
            let pack = settings.engine_settings();
            assert_eq!(int(&pack, "proxy_type"), expected, "{kind}");
            assert_eq!(settings.proxies_peers(), expected != 0, "{kind}");
            if expected == 0 {
                assert!(!pack.contains_key("proxy_hostname"));
                continue;
            }
            let fields = ["proxy_hostname", "proxy_port", "proxy_peer_connections", "proxy_hostnames"];
            assert_eq!(fields.map(|name| shown(&pack, name)), ["192.0.2.1", "1080", "true", "true"]);
            let login = ["proxy_username", "proxy_password"].map(|name| pack.contains_key(name));
            assert_eq!(login, [is_authenticated; 2], "{kind}");
        }
        // The proxy is there, but not for BitTorrent.
        let settings = proxy("Proxy\\Type=SOCKS5\nProxy\\IP=192.0.2.1\n");
        assert_eq!((int(&settings.engine_settings(), "proxy_type"), settings.proxies_peers()), (0, false));
    }

    #[test]
    fn what_the_session_listens_on() {
        let listen = |text: &str| {
            let text = format!("Session\\Port=1000\nSession\\SSL\\Port=2000\n{text}");
            let pack = settings(&text).1.network().engine_settings(&Log::default());
            (shown(&pack, "listen_interfaces"), shown(&pack, "outgoing_interfaces"))
        };
        for (text, interfaces, outgoing) in [
            ("", "0.0.0.0:1000,[::]:1000", ""),
            ("Session\\SSL\\Enabled=true\n", "0.0.0.0:1000,0.0.0.0:2000s,[::]:1000,[::]:2000s", ""),
            ("Session\\InterfaceAddress=0.0.0.0\n", "0.0.0.0:1000", ""),
            ("Session\\InterfaceAddress=203.0.113.5\n", "203.0.113.5:1000", "203.0.113.5"),
            ("Session\\Interface=missing0\n", "missing0:1000", "missing0"),
        ] {
            assert_eq!(listen(text), (interfaces.to_owned(), outgoing.to_owned()), "{text}");
        }
    }

    #[test]
    fn options_that_need_a_restart() {
        use mr_engine::DiskIo;
        let options = |text: &str| {
            let options = settings(text).1.session_options();
            (options.disk_io, options.pex, options.i2p_pex)
        };
        assert_eq!(options(""), (DiskIo::Default, true, true));
        assert_eq!(options("Session\\PeXEnabled=false\n"), (DiskIo::Default, false, true));
        assert_eq!(options("Session\\I2P\\PeXEnabled=false\n"), (DiskIo::Default, true, false));
        for (name, disk_io) in [
            ("MMap", DiskIo::Mmap),
            ("Posix", DiskIo::Posix),
            ("SimplePreadPwrite", DiskIo::Mmap),
            ("PreadPwrite", DiskIo::Pread),
        ] {
            assert_eq!(options(&format!("Session\\DiskIOType={name}\n")).0, disk_io);
        }
    }

    #[test]
    fn intervals_and_share_limits() {
        let read = |text: &str| {
            let settings = settings(text).1;
            let minutes = (settings.save_interval_minutes(), settings.statistics_interval_minutes());
            (minutes, settings.shutdown_timeout_seconds(), settings.share_limits())
        };
        let (minutes, timeout, limits) = read("");
        assert_eq!((minutes, timeout), ((Some(60), Some(15)), None));
        assert_eq!((limits.ratio, limits.seeding_minutes, limits.inactive_seeding_minutes), (-1.0, -1, -1));
        assert_eq!((limits.mode, limits.action), (ShareLimitsMode::MatchAny, ShareLimitAction::Stop));

        let (minutes, timeout, limits) = read(
            "Session\\SaveResumeDataInterval=0\nSession\\SaveStatisticsInterval=3\nSession\\ShutdownTimeout=9\n\
             Session\\GlobalMaxRatio=1.5\nSession\\GlobalMaxSeedingMinutes=2\n\
             Session\\GlobalMaxInactiveSeedingMinutes=-9\nSession\\ShareLimitsMode=MatchAll\n\
             Session\\ShareLimitAction=Remove\n",
        );
        assert_eq!((minutes, timeout), ((None, Some(3)), Some(9)));
        assert_eq!((limits.ratio, limits.seeding_minutes, limits.inactive_seeding_minutes), (1.5, 2, -1));
        assert_eq!((limits.mode, limits.action), (ShareLimitsMode::MatchAll, ShareLimitAction::Remove));
    }

    #[test]
    fn speed_limits_round_like_upstream() {
        let (_directory, settings) = settings("");
        assert_eq!((settings.speed_limits(false), settings.speed_limits(true)), ((0, 0), (10240, 10240)));
        for (limit, stored) in [(1, 1024), (1024, 1024), (1025, 1024), (2048, 2048), (3000, 2048), (-5, 0), (0, 0)] {
            settings.set_speed_limit(false, false, limit);
            assert_eq!(settings.speed_limits(false), (0, stored), "{limit}");
        }
        settings.set_speed_limit(true, true, 0);
        assert_eq!(settings.speed_limits(true), (0, 10240));
    }

    /// From upstream's `test/testbittorrenttrackerentry.cpp`.
    #[test]
    fn empty_lines_separate_tiers() {
        let parse = |text| super::parse_trackers(text).into_iter().map(|t| (t.url, t.tier)).collect::<Vec<_>>();
        assert_eq!(parse(""), []);
        for (text, tiers) in [
            ("  http://localhost:1234     \n http://[::1]:4567", [0, 0]),
            ("\n http://localhost:1234 \n http://[::1]:4567", [1, 1]),
            ("http://localhost:1234 \n \n http://[::1]:4567", [0, 1]),
            ("\n \n \n http://localhost:1234 \n \n \n \n http://[::1]:4567 \n \n \n", [3, 6]),
        ] {
            let urls = ["http://localhost:1234", "http://[::1]:4567"].map(str::to_owned);
            assert_eq!(parse(text), urls.into_iter().zip(tiers).collect::<Vec<_>>(), "{text:?}");
        }
    }

    #[test]
    fn a_port_is_chosen_once() {
        let (_directory, settings) = settings("");
        let port = settings.int("BitTorrent/Session/Port", -1);
        assert!((1024..65535).contains(&port));
        let again = SessionSettings::new(Arc::clone(&settings.store), "/downloads".into());
        assert_eq!(again.int("BitTorrent/Session/Port", -1), port);
    }

    /// A profile tied to a VPN interface must not fall back to another one.
    #[test]
    fn a_missing_interface_never_widens_the_binding() {
        let present: Vec<_> = [("eth0", "192.0.2.1"), ("eth0", "2001:db8::1"), ("tun0", "10.8.0.2")]
            .map(|(n, a)| (n.to_owned(), a.parse().unwrap()))
            .into();
        for (interface, address, expected, warns) in [
            ("", "", &["0.0.0.0", "::"][..], false),
            ("", "0.0.0.0", &["0.0.0.0"], false),
            ("tun0", "", &["tun0"], false),
            ("tun1", "", &["tun1"], true),
            ("tun1", "0.0.0.0", &["tun1"], true),
            ("tun0", "10.8.0.2", &["10.8.0.2"], false),
            ("tun0", "10.8.0.9", &["10.8.0.9"], true),
            ("tun0", "::", &["tun0"], true),
            ("eth0", "0.0.0.0", &["192.0.2.1"], false),
            ("", "203.0.113.5", &["203.0.113.5"], true),
            ("", "nonsense", &["nonsense"], true),
        ] {
            let log = Log::default();
            assert_eq!(listen_addresses(interface, address, &present, &log), expected, "{interface:?} {address:?}");
            assert_eq!(!log.since(None).is_empty(), warns, "{interface:?} {address:?}");
        }
    }
}
