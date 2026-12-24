//! Commands on the session as a whole.

use std::net::IpAddr;

use mr_config::{Utf8Path, Utf8PathBuf};
use mr_engine::{EngineSettings, IpFilter, PortProtocol};

use super::{Job, Session, Slot};
use crate::banned::{clean_list, ip_filter};
use crate::schedule::Schedule;
use crate::settings::{Network, SessionSettings, Switches, port_forwarding};
use crate::view::Event;
use crate::{CategoryOptions, DefaultPaths, DownloadPathOption, LogKind, SessionStatus, ShareLimits, Tag};

const BUFFER_SIZES: [&str; 2] = ["recv_socket_buffer_size", "send_socket_buffer_size"];

/// Settings that the session acts on when they change, as it last did.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Applied {
    pub paths: DefaultPaths,
    pub append_extension: bool,
    pub unwanted_folder: bool,
    pub queueing: bool,
    pub share_limits: ShareLimits,
    proxies_peers: bool,
    max_connections: i32,
    max_uploads: i32,
    banned: Vec<String>,
    pub filter_file: Option<Utf8PathBuf>,
    has_schedule: bool,
    network: Network,
    switches: Switches,
    pub forwards_ports: bool,
    pub tracker_list_url: Option<String>,
}

impl Applied {
    pub fn read(settings: &SessionSettings) -> Self {
        Self {
            paths: settings.default_paths(),
            append_extension: settings.append_extension(),
            unwanted_folder: settings.unwanted_folder(),
            queueing: settings.queueing(),
            share_limits: settings.share_limits(),
            proxies_peers: settings.proxies_peers(),
            max_connections: settings.max_connections_per_torrent(),
            max_uploads: settings.max_uploads_per_torrent(),
            banned: settings.banned_addresses(),
            filter_file: settings.ip_filter_file(),
            has_schedule: settings.has_schedule(),
            network: settings.network(),
            switches: settings.switches(),
            forwards_ports: settings.forwards_ports(),
            tracker_list_url: settings.tracker_list_url(),
        }
    }
}

impl Session {
    /// Takes over every change in the settings store, as upstream's `configure` and the setters of
    /// `SessionImpl` do. The caller has changed the store before.
    pub fn apply_settings(&mut self) {
        let new = Applied::read(&self.settings);
        self.apply_switches(&new.switches);
        let names = (new.append_extension, new.unwanted_folder);
        if names != (self.applied.append_extension, self.applied.unwanted_folder) {
            (self.applied.append_extension, self.applied.unwanted_folder) = names;
            for slot in self.slots_where(|torrent| torrent.metadata.is_some()) {
                self.rename_to_targets(slot);
            }
        }
        self.apply_default_paths(new.paths);
        self.apply_queueing(new.queueing);
        self.apply_torrent_limits(new.max_connections, new.max_uploads);
        self.apply_banned(new.banned);
        self.apply_filter_file(new.filter_file);
        if new.has_schedule && !self.applied.has_schedule {
            self.scheduled = Some(Schedule::read(&self.settings).is_alternative_now());
            self.settings.use_alternative_limits(self.scheduled == Some(true));
        }
        self.applied.has_schedule = new.has_schedule;
        self.applied.share_limits = new.share_limits;
        self.apply_tracker_list_url(new.tracker_list_url);
        self.apply_port_forwarding(new.forwards_ports);

        let mut pack = self.settings.engine_settings();
        let network_changed = self.applied.network != new.network;
        if network_changed {
            pack.extend(new.network.engine_settings(&self.log));
            self.applied.network = new.network;
        }
        // libtorrent crashes when it resizes the buffers of its TCP socket and has none. It opens one
        // while it takes over the settings that turn the proxy off, so the sizes have to come after them.
        let had_no_socket = std::mem::replace(&mut self.applied.proxies_peers, new.proxies_peers);
        let is_unsafe = had_no_socket || new.proxies_peers;
        let sizes: EngineSettings =
            pack.extract_if(.., |name, _| is_unsafe && BUFFER_SIZES.contains(&&**name)).collect();
        self.report(self.engine.apply_settings(&pack));
        if had_no_socket && !new.proxies_peers {
            self.report(self.engine.apply_settings(&sizes));
        }
        let (ignore_on_lan, limit_utp) = (self.settings.ignores_limits_on_lan(), self.settings.limits_utp());
        self.report(self.engine.configure_peer_classes(ignore_on_lan, limit_utp));
        if network_changed && self.settings.reannounces_on_address_change() {
            self.reannounce_all();
        }
        self.show_settings();
        self.show_inherited();
    }

    /// The paths in use. The download path differs from the settings if it is a default that a new
    /// save path has changed.
    pub fn default_paths(&self) -> &DefaultPaths {
        &self.applied.paths
    }

    /// Settings that readers of the view see.
    pub(super) fn show_settings(&mut self) {
        let uses_alternative_limits = self.settings.uses_alternative_limits();
        let (download_limit, upload_limit) = self.settings.speed_limits(uses_alternative_limits);
        self.set_status(SessionStatus {
            is_queueing: self.applied.queueing,
            refresh_interval_ms: self.settings.refresh_interval_ms(),
            uses_alternative_limits,
            download_limit,
            upload_limit,
            ..self.status.clone()
        });
    }

    fn apply_switches(&mut self, new: &Switches) {
        let old = std::mem::replace(&mut self.applied.switches, new.clone());
        for ((name, before), (_, now)) in old.describe().into_iter().zip(new.describe()) {
            if before == now {
                continue;
            }
            if name.starts_with("Peer Exchange") {
                if new.pex != self.started_with_pex {
                    let text = "Restart is required to toggle Peer Exchange (PeX) support";
                    self.log.add(LogKind::Warning, text);
                }
            } else {
                self.log.add(LogKind::Info, format!("{name}: {now}"));
            }
        }
    }

    /// In upstream's order: the save path, whether there is a download path, and the download path.
    /// Ported from `SessionImpl::setSavePath` and the two setters like it.
    fn apply_default_paths(&mut self, mut new: DefaultPaths) {
        if !self.settings.has_download_path() {
            new.download.clone_from(&self.applied.paths.download);
        }
        let leave = self.settings.leave_auto_tmm_on_default_path_change();
        if new.save != self.applied.paths.save {
            if leave {
                self.leave_auto_tmm(|options| options.save_path.is_relative());
            }
            self.applied.paths.save = new.save;
            self.adjust_auto_locations();
            self.set_status(SessionStatus { free_disk_space: -1, ..self.status.clone() });
            self.measure_space();
        }
        if new.download_enabled != self.applied.paths.download_enabled {
            self.applied.paths.download_enabled = new.download_enabled;
            self.adjust_auto_locations();
        }
        if new.download != self.applied.paths.download {
            if leave {
                self.leave_auto_tmm(|options| {
                    matches!(&options.download_path, Some(DownloadPathOption::Enabled(path)) if path.is_relative())
                });
            }
            self.applied.paths.download = new.download;
            self.adjust_auto_locations();
        }
    }

    /// Keeps torrents where they are if they have no category or one that `follows` the default path.
    fn leave_auto_tmm(&mut self, follows: impl Fn(&CategoryOptions) -> bool) {
        let categories = std::sync::Arc::clone(&self.categories);
        let is_affected = |category: &str| category.is_empty() || categories.get(category).is_some_and(&follows);
        for slot in self.slots_where(|torrent| torrent.auto_tmm && is_affected(&torrent.category)) {
            self.change_auto_tmm(slot, false);
        }
    }

    fn adjust_auto_locations(&mut self) {
        for slot in self.slots_where(|torrent| torrent.auto_tmm) {
            self.adjust_location(slot);
        }
    }

    pub(crate) fn measure_space(&mut self) {
        self.jobs.push(Job::MeasureSpace(self.applied.paths.save.clone()));
    }

    pub(super) fn space_measured(&mut self, path: &Utf8Path, bytes: i64) {
        if path == self.applied.paths.save {
            self.set_status(SessionStatus { free_disk_space: bytes, ..self.status.clone() });
        }
    }

    fn apply_queueing(&mut self, enabled: bool) {
        if enabled == self.applied.queueing {
            return;
        }
        self.applied.queueing = enabled;
        self.queue_changed = enabled;
        if !enabled {
            self.queue_save_needed = false;
            self.store.store_queue(Vec::new());
        }
        let slots: Vec<Slot> = self.torrents.keys().copied().collect();
        for slot in slots {
            if let Some(torrent) = self.torrent_mut(slot) {
                torrent.update_state(enabled);
            }
        }
    }

    fn apply_torrent_limits(&mut self, connections: i32, uploads: i32) {
        let slots: Vec<Slot> = self.torrents.keys().copied().collect();
        if connections != self.applied.max_connections {
            self.applied.max_connections = connections;
            slots.iter().for_each(|slot| self.tell(*slot, move |handle| handle.set_max_connections(connections)));
        }
        if uploads != self.applied.max_uploads {
            self.applied.max_uploads = uploads;
            slots.iter().for_each(|slot| self.tell(*slot, move |handle| handle.set_max_uploads(uploads)));
        }
    }

    /// Ported from `SessionImpl::setBannedIPs`.
    fn apply_banned(&mut self, banned: Vec<String>) {
        if banned == self.applied.banned {
            return;
        }
        let (clean, rejected) = clean_list(&banned);
        for entry in rejected {
            let text = format!(
                "Rejected invalid IP address range while applying the list of banned IP addresses. IP range: \"{entry}\""
            );
            self.log.add(LogKind::Warning, text);
        }
        self.settings.set_banned_addresses(&clean);
        if clean != self.applied.banned {
            self.applied.banned = clean;
            self.block_banned();
        }
    }

    /// Refuses the addresses of the filter file and those that the user banned.
    pub(super) fn block_banned(&self) {
        let mut filter = ip_filter(&self.applied.banned);
        filter.v4.extend_from_slice(&self.file_filter.v4);
        filter.v6.extend_from_slice(&self.file_filter.v6);
        self.report(self.engine.set_ip_filter(&filter));
    }

    /// The old filter stays until the new file is read.
    fn apply_filter_file(&mut self, file: Option<Utf8PathBuf>) {
        if file == self.applied.filter_file {
            return;
        }
        self.applied.filter_file = file;
        self.read_filter_file();
        if self.applied.filter_file.is_none() {
            self.file_filter = IpFilter::default();
            self.block_banned();
        }
    }

    pub(super) fn read_filter_file(&mut self) {
        if let Some(path) = self.applied.filter_file.clone() {
            self.jobs.push(Job::ReadFilter(path));
        }
    }

    pub(super) fn filter_read(&mut self, path: &Utf8Path, filter: IpFilter) {
        // The settings may name another file by now.
        if self.applied.filter_file.as_deref() != Some(path) {
            return;
        }
        let count = filter.v4.len() + filter.v6.len();
        self.file_filter = filter;
        self.block_banned();
        let text = format!("Successfully parsed the IP filter file. Number of rules applied: {count}");
        self.log.add(LogKind::Normal, text);
    }

    /// Changes the limits only when the schedule does, so that the user can switch in between.
    pub(crate) fn follow_schedule(&mut self) {
        if !self.applied.has_schedule {
            return;
        }
        let is_alternative = Schedule::read(&self.settings).is_alternative_now();
        if self.scheduled.replace(is_alternative) != Some(is_alternative)
            && self.settings.uses_alternative_limits() != is_alternative
        {
            self.use_alternative_limits(is_alternative);
        }
    }

    pub(super) fn reannounce_all(&mut self) {
        for slot in self.torrents.keys().copied().collect::<Vec<_>>() {
            self.tell(slot, |handle| handle.force_reannounce(None));
        }
    }

    pub fn pause(&mut self) {
        if self.status.is_paused {
            return;
        }
        if self.restored {
            self.report(self.engine.pause());
            for slot in self.torrents.keys().copied().collect::<Vec<_>>() {
                if let Some(torrent) = self.torrent_mut(slot) {
                    torrent.reset_trackers();
                }
            }
        }
        self.set_status(SessionStatus { is_paused: true, ..self.status.clone() });
    }

    pub fn resume(&mut self) {
        if !self.status.is_paused {
            return;
        }
        // Until every torrent is back, the engine stays paused anyway.
        if self.restored {
            self.report(self.engine.resume());
        }
        self.set_status(SessionStatus { is_paused: false, ..self.status.clone() });
    }

    /// Bytes per second. 0 means no limit. `alternative` picks which pair of limits to set.
    pub fn set_speed_limits(&mut self, alternative: bool, download: Option<i32>, upload: Option<i32>) {
        for (is_download, limit) in [(true, download), (false, upload)] {
            if let Some(limit) = limit {
                self.settings.set_speed_limit(alternative, is_download, limit);
            }
        }
        self.apply_settings();
    }

    pub fn use_alternative_limits(&mut self, enabled: bool) {
        self.settings.use_alternative_limits(enabled);
        self.apply_settings();
    }

    /// Bans an address until the user removes it from the settings.
    pub fn ban(&mut self, address: IpAddr) {
        let mut banned = self.settings.banned_addresses();
        let address = address.to_string();
        if !banned.contains(&address) {
            banned.push(address);
            self.settings.set_banned_addresses(&banned);
            self.apply_settings();
        }
    }

    /// Returns false if the session already has it.
    pub fn create_tag(&mut self, tag: &Tag) -> bool {
        self.know_tag(tag)
    }

    /// Takes the tag off every torrent. Returns false if the session does not have it.
    pub fn delete_tag(&mut self, tag: &Tag) -> bool {
        if !self.tags.contains(tag) {
            return false;
        }
        std::sync::Arc::make_mut(&mut self.tags).remove(tag);
        for slot in self.slots_where(|torrent| torrent.tags.contains(tag)) {
            self.take_tag(slot, tag);
        }
        self.store_tags();
        self.events.push(Event::TagRemoved(tag.clone()));
        true
    }

    fn apply_port_forwarding(&mut self, enabled: bool) {
        if enabled == self.applied.forwards_ports {
            return;
        }
        self.applied.forwards_ports = enabled;
        self.report(self.engine.apply_settings(&port_forwarding(enabled)));
        self.log_port_forwarding();
        // The engine drops its mappings when it turns forwarding off.
        self.web_mappings.clear();
        self.map_web_port();
    }

    pub(super) fn log_port_forwarding(&self) {
        let state = if self.applied.forwards_ports { "ON" } else { "OFF" };
        self.log.add(LogKind::Info, format!("UPnP/NAT-PMP support: {state}"));
    }

    /// Asks the router for the WebUI's port while forwarding is on. `None` gives the port back.
    /// Ported from `PortForwarderImpl::setPorts`.
    pub fn forward_web_port(&mut self, port: Option<u16>) {
        if port == self.web_port {
            return;
        }
        for mapping in std::mem::take(&mut self.web_mappings) {
            self.report(self.engine.delete_port_mapping(mapping));
        }
        self.web_port = port;
        self.map_web_port();
    }

    fn map_web_port(&mut self) {
        let Some(port) = self.web_port.filter(|_| self.applied.forwards_ports) else { return };
        match self.engine.add_port_mapping(PortProtocol::Tcp, port) {
            Ok(mappings) => self.web_mappings = mappings,
            Err(error) => self.log.add(LogKind::Warning, error.to_string()),
        }
    }
}
