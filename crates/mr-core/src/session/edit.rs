//! Commands that change one torrent. They return false for an unknown torrent, unless noted.
//! Ported from the setters of upstream's `torrentimpl.cpp` and from `torrentcontenthandler.cpp`.

use std::net::IpAddr;
use std::sync::Arc;

use mr_config::{Utf8Path, Utf8PathBuf, clean_path};
use mr_engine::{Endpoint, TorrentFlags, TrackerSpec};

use super::{Session, Slot};
use crate::content::{plan_file_rename, plan_folder_rename};
use crate::torrent::{IGNORED, NORMAL, Rename, Torrent, clean_limit};
use crate::tracker::endpoint_name;
use crate::view::FolderRename;
use crate::{LogKind, ShareLimits, SslParameters, Tag, TorrentId};

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RenameError {
    #[error("Torrent is not found")]
    UnknownTorrent,
    /// The text is upstream's.
    #[error("{0}")]
    Refused(String),
}

impl Session {
    /// Applies `edit` and saves the torrent if it says that something changed.
    fn edit(&mut self, id: TorrentId, edit: impl FnOnce(&mut Torrent) -> bool) -> bool {
        let Some(slot) = self.slot(id) else { return false };
        if self.torrents.get_mut(&slot).is_some_and(|torrent| edit(torrent)) {
            self.dirty.insert(slot);
            self.request_save(slot);
        }
        true
    }

    pub fn rename(&mut self, id: TorrentId, name: &str) -> bool {
        self.edit(id, |torrent| replace(&mut torrent.name, name.to_owned()))
    }

    pub fn set_comment(&mut self, id: TorrentId, comment: &str) -> bool {
        self.edit(id, |torrent| replace(&mut torrent.comment, comment.to_owned()))
    }

    /// Replaces every tag of the torrent.
    pub fn set_tags(&mut self, id: TorrentId, tags: &[Tag]) -> bool {
        let Some(slot) = self.slot(id) else { return false };
        let current = self.torrents[&slot].tags.clone();
        for tag in current.iter().filter(|tag| !tags.contains(tag)) {
            self.remove_tag(id, tag);
        }
        for tag in tags {
            self.add_tag(id, tag.clone());
        }
        true
    }

    /// Bytes per second. 0 or less means no limit.
    pub fn set_torrent_limits(&mut self, id: TorrentId, download: Option<i32>, upload: Option<i32>) -> bool {
        let Some(slot) = self.slot(id) else { return false };
        let torrent = &self.torrents[&slot];
        let changed = |limit: Option<i32>, current| limit.map(clean_limit).filter(|limit| *limit != current);
        let (download, upload) = (changed(download, torrent.download_limit), changed(upload, torrent.upload_limit));
        if let Some(limit) = download {
            self.tell(slot, move |handle| handle.set_download_limit(limit));
        }
        if let Some(limit) = upload {
            self.tell(slot, move |handle| handle.set_upload_limit(limit));
        }
        self.edit(id, |torrent| {
            torrent.download_limit = download.unwrap_or(torrent.download_limit);
            torrent.upload_limit = upload.unwrap_or(torrent.upload_limit);
            download.or(upload).is_some()
        })
    }

    /// Without the limits that the torrent takes from its category and the session.
    pub fn share_limits(&self, id: TorrentId) -> Option<ShareLimits> {
        self.slot(id).map(|slot| self.torrents[&slot].share_limits)
    }

    pub fn set_share_limits(&mut self, id: TorrentId, mut limits: ShareLimits) -> bool {
        const UNLIMITED: i32 = ShareLimits::UNLIMITED;
        if limits.ratio < f64::from(ShareLimits::INHERIT) {
            limits.ratio = f64::from(UNLIMITED);
        }
        for minutes in [&mut limits.seeding_minutes, &mut limits.inactive_seeding_minutes] {
            if *minutes < ShareLimits::INHERIT {
                *minutes = UNLIMITED;
            }
        }
        self.edit(id, |torrent| replace(&mut torrent.share_limits, limits))
    }

    /// As in upstream, the view changes with the next status from the engine.
    pub fn set_super_seeding(&mut self, id: TorrentId, enabled: bool) -> bool {
        let Some(slot) = self.slot(id) else { return false };
        if self.torrents[&slot].flags().contains(TorrentFlags::SUPER_SEEDING) != enabled {
            self.set_engine_flag(slot, TorrentFlags::SUPER_SEEDING, enabled);
            self.request_save(slot);
        }
        true
    }

    fn set_engine_flag(&mut self, slot: Slot, flag: TorrentFlags, enabled: bool) {
        let flags = if enabled { flag } else { TorrentFlags::empty() };
        self.tell(slot, move |handle| handle.set_flags(flags, flag));
    }

    pub fn toggle_sequential_download(&mut self, id: TorrentId) -> bool {
        let Some(slot) = self.slot(id) else { return false };
        let is_enabled = self.torrents[&slot].flags().contains(TorrentFlags::SEQUENTIAL_DOWNLOAD);
        self.set_sequential_download(id, !is_enabled)
    }

    pub fn set_sequential_download(&mut self, id: TorrentId, enabled: bool) -> bool {
        let Some(slot) = self.slot(id) else { return false };
        self.set_engine_flag(slot, TorrentFlags::SEQUENTIAL_DOWNLOAD, enabled);
        self.edit(id, |torrent| {
            let mut flags = torrent.flags();
            flags.set(TorrentFlags::SEQUENTIAL_DOWNLOAD, enabled);
            torrent.status.flags = flags.bits();
            true
        })
    }

    /// `source` is one of the flags that disable DHT, PeX or LSD. A private torrent uses none of them, so nothing changes
    /// for it. As in upstream, the view changes with the next status from the engine.
    pub fn set_peer_source_disabled(&mut self, id: TorrentId, source: TorrentFlags, disabled: bool) -> bool {
        let Some(slot) = self.slot(id) else { return false };
        let torrent = &self.torrents[&slot];
        let is_private = torrent.metadata.as_ref().is_some_and(|metadata| metadata.is_private);
        if !is_private && torrent.flags().contains(source) != disabled {
            self.set_engine_flag(slot, source, disabled);
            self.request_save(slot);
        }
        true
    }

    /// Writes what the engine holds in memory to the files.
    pub fn flush_cache(&mut self, id: TorrentId) -> bool {
        self.slot(id).map(|slot| self.tell(slot, |handle| handle.flush_cache())).is_some()
    }

    pub fn toggle_first_last_piece_priority(&mut self, id: TorrentId) -> bool {
        let Some(slot) = self.slot(id) else { return false };
        self.set_first_last_piece_priority(id, !self.torrents[&slot].first_last_piece_priority)
    }

    pub fn set_first_last_piece_priority(&mut self, id: TorrentId, enabled: bool) -> bool {
        let Some(slot) = self.slot(id) else { return false };
        if self.torrents[&slot].first_last_piece_priority == enabled {
            return true;
        }
        self.edit(id, |torrent| {
            torrent.first_last_piece_priority = enabled;
            true
        });
        self.apply_piece_priorities(slot);
        let torrent = &self.torrents[&slot];
        let state = if torrent.first_last_piece_priority { "On" } else { "Off" };
        let text = format!("Download first and last piece first: {state}, torrent: '{}'", torrent.display_name());
        self.log.add(LogKind::Normal, text);
        true
    }

    /// One priority per file of the view, in its order. Returns false without metadata too.
    pub fn prioritize_files(&mut self, id: TorrentId, priorities: &[u8]) -> bool {
        let Some(slot) = self.slot(id) else { return false };
        let Some(torrent) = self.torrents.get_mut(&slot).filter(|torrent| torrent.files().len() == priorities.len())
        else {
            return false;
        };
        let Some(metadata) = torrent.metadata.clone() else { return false };
        let mut files = torrent.files().iter().zip(priorities);
        // Such a file has to be downloaded, so the end of that is news again.
        if files.any(|(file, priority)| file.priority == IGNORED && *priority > IGNORED && !file.completed) {
            torrent.finished = false;
        }
        let mut engine_priorities = vec![NORMAL; metadata.files.len()];
        for (file, priority) in torrent.files_mut().iter_mut().zip(priorities) {
            file.priority = *priority;
            let entry = usize::try_from(file.engine_index).ok().and_then(|index| engine_priorities.get_mut(index));
            if let Some(entry) = entry {
                *entry = *priority;
            }
        }
        let first_last = torrent.first_last_piece_priority;
        self.dirty.insert(slot);
        // The engine confirms the change with an event, and that saves the torrent.
        self.tell(slot, move |handle| handle.prioritize_files(&engine_priorities));
        if first_last {
            self.apply_piece_priorities(slot);
        }
        self.rename_to_targets(slot);
        true
    }

    /// The new path shows once the engine renamed the file.
    /// Ported from `TorrentContentHandler::renameFile`.
    pub fn rename_file(&mut self, id: TorrentId, old: &Utf8Path, new: &Utf8Path) -> Result<(), RenameError> {
        let slot = self.slot(id).ok_or(RenameError::UnknownTorrent)?;
        let paths = self.torrents[&slot].files().iter().map(|file| file.path.as_path());
        let rename = plan_file_rename(paths, old, new).map_err(RenameError::Refused)?;
        self.rename_files(slot, &[rename], false);
        Ok(())
    }

    /// Ported from `TorrentContentHandler::renameFolder`.
    pub fn rename_folder(&mut self, id: TorrentId, old: &Utf8Path, new: &Utf8Path) -> Result<(), RenameError> {
        let slot = self.slot(id).ok_or(RenameError::UnknownTorrent)?;
        let paths = self.torrents[&slot].files().iter().map(|file| file.path.as_path());
        let renames = plan_folder_rename(paths, old, new).map_err(RenameError::Refused)?;
        let (old_path, new_path) = (clean_path(old.as_str()), clean_path(new.as_str()));
        if let Some(torrent) = self.torrents.get_mut(&slot) {
            torrent.folder_renames.push_back(FolderRename { old_path, new_path, ..FolderRename::default() });
        }
        self.rename_files(slot, &renames, true);
        Ok(())
    }

    fn rename_files(&mut self, slot: Slot, renames: &[(usize, Utf8PathBuf)], is_folder: bool) {
        let (append_extension, unwanted_folder) = (self.applied.append_extension, self.applied.unwanted_folder);
        for (position, (index, path)) in renames.iter().enumerate() {
            let file = &self.torrents[&slot].files()[*index];
            let (engine_index, target) = (file.engine_index, file.disk_path(path, append_extension, unwanted_folder));
            let kind = match is_folder {
                true => Rename::InFolder { is_last: position + 1 == renames.len() },
                false => Rename::File,
            };
            self.rename_on_disk(slot, engine_index, &target, kind);
        }
    }

    pub fn add_trackers(&mut self, id: TorrentId, trackers: &[TrackerSpec]) -> bool {
        self.slot(id).map(|slot| self.append_trackers(slot, trackers)).is_some()
    }

    pub fn remove_trackers(&mut self, id: TorrentId, urls: &[String]) -> bool {
        self.slot(id).map(|slot| self.drop_trackers(slot, urls)).is_some()
    }

    pub fn replace_trackers(&mut self, id: TorrentId, trackers: &[TrackerSpec]) -> bool {
        self.slot(id).map(|slot| self.exchange_trackers(slot, trackers)).is_some()
    }

    pub fn add_url_seeds(&mut self, id: TorrentId, urls: &[String]) -> bool {
        self.slot(id).map(|slot| self.append_url_seeds(slot, urls)).is_some()
    }

    pub(super) fn append_url_seeds(&mut self, slot: Slot, urls: &[String]) {
        let Some(torrent) = self.torrents.get(&slot) else { return };
        let mut seeds = torrent.url_seeds.to_vec();
        let known = seeds.len();
        for url in urls {
            if !seeds.contains(url) {
                seeds.push(url.clone());
            }
        }
        for url in &seeds[known..] {
            self.log_url_seed(slot, "Added URL seed to torrent.", url);
            let url = url.clone();
            self.tell(slot, move |handle| handle.add_url_seed(&url));
        }
        self.set_url_seeds(slot, seeds);
    }

    pub fn remove_url_seeds(&mut self, id: TorrentId, urls: &[String]) -> bool {
        let Some(slot) = self.slot(id) else { return false };
        let (removed, kept) = self.torrents[&slot].url_seeds.iter().cloned().partition(|url| urls.contains(url));
        let removed: Vec<String> = removed;
        for url in removed {
            self.log_url_seed(slot, "Removed URL seed from torrent.", &url);
            self.tell(slot, move |handle| handle.remove_url_seed(&url));
        }
        self.set_url_seeds(slot, kept);
        true
    }

    fn log_url_seed(&self, slot: Slot, action: &str, url: &str) {
        let name = self.torrents[&slot].display_name();
        self.log.add(LogKind::Normal, format!("{action} Torrent: \"{name}\". URL: \"{url}\""));
    }

    fn set_url_seeds(&mut self, slot: Slot, seeds: Vec<String>) {
        if self.update_url_seeds(slot, seeds) {
            self.request_save(slot);
        }
    }

    pub(super) fn update_url_seeds(&mut self, slot: Slot, seeds: Vec<String>) -> bool {
        let is_new = self.torrents.get(&slot).is_some_and(|torrent| torrent.url_seeds[..] != seeds[..]);
        if is_new && let Some(torrent) = self.torrent_mut(slot) {
            torrent.url_seeds = seeds.into();
        }
        is_new
    }

    /// Announces to the trackers with these URLs, or to all trackers and to the DHT.
    pub fn reannounce(&mut self, id: TorrentId, urls: Option<&[String]>) -> bool {
        let Some(slot) = self.slot(id) else { return false };
        let Some(urls) = urls else {
            self.tell(slot, |handle| handle.force_reannounce(None).and_then(|()| handle.force_dht_announce()));
            return true;
        };
        let trackers = Arc::clone(&self.torrents[&slot].trackers);
        for (_, index) in trackers.iter().zip(0_u16..).filter(|(tracker, _)| urls.contains(&tracker.url)) {
            self.tell(slot, move |handle| handle.force_reannounce(Some(index)));
        }
        true
    }

    pub fn announce_to_dht(&mut self, id: TorrentId) -> bool {
        self.slot(id).inspect(|slot| self.tell(*slot, |handle| handle.force_dht_announce())).is_some()
    }

    /// Returns false if the engine refuses the address too.
    pub fn connect_peer(&mut self, id: TorrentId, peer: &Endpoint) -> bool {
        let Some(torrent) = self.slot(id).and_then(|slot| self.torrents.get_mut(&slot)) else { return false };
        if peer.address.parse::<IpAddr>().is_err() {
            return false;
        }
        let (name, address, peer) = (torrent.display_name(), endpoint_name(peer), peer.clone());
        let result = torrent.tell(move |handle| handle.connect_peer(&peer));
        let (kind, text) = match &result {
            Ok(()) => (LogKind::Normal, format!("Peer \"{address}\" is added to torrent \"{name}\"")),
            Err(error) => {
                (LogKind::Warning, format!("Failed to add peer \"{address}\" to torrent \"{name}\". Reason: {error}"))
            }
        };
        self.log.add(kind, text);
        result.is_ok()
    }

    pub fn ssl_parameters(&self, id: TorrentId) -> Option<SslParameters> {
        self.slot(id).map(|slot| self.torrents[&slot].ssl.clone())
    }

    pub fn set_ssl_parameters(&mut self, id: TorrentId, ssl: SslParameters) -> bool {
        let Some(slot) = self.slot(id) else { return false };
        if self.torrents[&slot].ssl != ssl {
            self.edit(id, |torrent| replace(&mut torrent.ssl, ssl));
            self.apply_ssl_parameters(slot);
        }
        true
    }

    /// Returns false if they are incomplete.
    pub(super) fn apply_ssl_parameters(&mut self, slot: Slot) -> bool {
        let Some(torrent) = self.torrents.get(&slot).filter(|torrent| torrent.ssl.is_complete()) else { return false };
        let ssl = torrent.ssl.clone();
        self.tell(slot, move |handle| {
            let [certificate, private_key, dh_params] =
                [&ssl.certificate, &ssl.private_key, &ssl.dh_params].map(|text| String::from_utf8_lossy(text));
            handle.set_ssl_certificate(&certificate, &private_key, &dh_params)
        });
        true
    }

    /// Moves torrents in the queue, together and in their order. Unknown ones are skipped.
    pub fn move_in_queue(&mut self, ids: &[TorrentId], step: QueueStep) {
        let position = |slot: &Slot| self.torrents[slot].status.queue_position;
        let mut slots: Vec<Slot> =
            ids.iter().filter_map(|id| self.slot(*id)).filter(|slot| position(slot) >= 0).collect();
        slots.sort_unstable_by_key(position);
        slots.dedup();
        // So that no torrent of the group pushes another one back.
        if matches!(step, QueueStep::Down | QueueStep::Top) {
            slots.reverse();
        }
        for slot in slots {
            self.tell(slot, move |handle| match step {
                QueueStep::Up => handle.queue_position_up(),
                QueueStep::Down => handle.queue_position_down(),
                QueueStep::Top => handle.queue_position_top(),
                QueueStep::Bottom => handle.queue_position_bottom(),
            });
        }
        if matches!(step, QueueStep::Down | QueueStep::Bottom) {
            self.queue_metadata_downloads_last();
        }
        self.queue_changed = true;
    }

    /// Priorities after the names that the settings exclude. Empty if none are excluded.
    pub fn priorities_by_name(&self, paths: &[Utf8PathBuf]) -> Vec<u8> {
        let Some(excluded) = self.settings.excluded_names() else { return Vec::new() };
        paths.iter().map(|path| if excluded.matches(path) { IGNORED } else { NORMAL }).collect()
    }
}

/// Returns whether that changed anything.
fn replace<T: PartialEq>(current: &mut T, new: T) -> bool {
    let changed = *current != new;
    *current = new;
    changed
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueueStep {
    Up,
    Down,
    Top,
    Bottom,
}
