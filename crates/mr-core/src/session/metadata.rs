//! Magnet links whose metadata is wanted without adding the torrent.
//! Ported from `SessionImpl::downloadMetadata` and `cancelDownloadMetadata`.

use mr_engine::{AddParams, InfoHashes, RemoveMode, TorrentFlags, TorrentInfo, TorrentKey};
use tokio::sync::oneshot;

use super::{Job, JobResult, NewTorrent, PendingAdd, Session, append_tiers};
use crate::{LogKind, TorrentId};

/// A torrent that the engine has only to fetch its metadata.
pub(super) struct MetadataDownload {
    key: TorrentKey,
    hashes: InfoHashes,
    /// `None` once nobody wants the metadata. The entry stays until the engine can remove the torrent.
    waiter: Option<oneshot::Sender<TorrentInfo>>,
}

/// A torrent that takes the place of a download that the engine cannot remove yet.
pub(super) struct Successor {
    predecessor: TorrentKey,
    new: NewTorrent,
}

/// Hybrid torrents are known under both hashes.
fn same_torrent(a: &InfoHashes, b: &InfoHashes) -> bool {
    let ids = |hashes: &InfoHashes| {
        [Some(TorrentId::new(hashes)), hashes.has_v1.then(|| TorrentId::from_v1(hashes.v1))].into_iter().flatten()
    };
    ids(a).any(|id| ids(b).any(|other| other == id))
}

impl Session {
    /// Fetches the metadata of a magnet link. The receiver gets it, or an error when the session gave
    /// up. Returns `None` for a torrent that `is_known`.
    pub fn download_metadata(&mut self, source: AddParams) -> Option<oneshot::Receiver<TorrentInfo>> {
        let info = source.info();
        let hashes = info.info_hashes;
        if info.has_metadata || self.is_known(&hashes) {
            return None;
        }
        let mut params = source;
        let mut fields = params.fields();
        // Without the downloaded list, as in upstream.
        append_tiers(&mut fields.trackers, self.settings.additional_trackers());
        fields.preallocate = self.settings.preallocate();
        fields.max_connections = self.settings.max_connections_per_torrent();
        fields.max_uploads = self.settings.max_uploads_per_torrent();
        let folder = std::env::temp_dir().join(".millrace").join(TorrentId::new(&hashes).to_string());
        fields.save_path = folder.to_string_lossy().into_owned();
        let flags = TorrentFlags::from_bits_retain(fields.flags) - TorrentFlags::PAUSED - TorrentFlags::AUTO_MANAGED;
        // Keeps the engine from writing files.
        fields.flags = (flags | TorrentFlags::UPLOAD_MODE).bits();
        params.set_fields(&fields);

        let key = self.new_key();
        if let Err(error) = self.engine.add_torrent(&params, key) {
            self.log_no_metadata(&error.to_string());
            return None;
        }
        self.pending_adds.insert(key, PendingAdd::Metadata);
        let (waiter, receiver) = oneshot::channel();
        self.metadata_downloads.push(MetadataDownload { key, hashes, waiter: Some(waiter) });
        Some(receiver)
    }

    fn log_no_metadata(&self, reason: &str) {
        let text = format!("Failed to download torrent metadata. Reason: \"{reason}\"");
        self.log.add(LogKind::Warning, text);
    }

    /// Whether the session has, adds or fetches the metadata of this torrent.
    pub fn is_known(&self, hashes: &InfoHashes) -> bool {
        let wanted = self.metadata_downloads.iter().filter(|download| download.waiter.is_some());
        let adding = self.pending_adds.values().filter_map(|add| match add {
            PendingAdd::New { params, .. } | PendingAdd::Restored { params } => Some(params.engine.info().info_hashes),
            PendingAdd::Reload(_) | PendingAdd::Metadata => None,
        });
        let waiting = self.new_torrents.iter().chain(self.successors.iter().map(|successor| &successor.new));
        let waiting = waiting.map(|new| new.params.engine.info().info_hashes);
        let mut known = wanted.map(|download| download.hashes).chain(adding).chain(waiting);
        self.find(hashes).is_some() || known.any(|other| same_torrent(&other, hashes))
    }

    /// Makes room for the torrent itself, or ends a download that nobody wants any more.
    pub fn cancel_metadata_downloads(&mut self, hashes: &InfoHashes) {
        let matches = |download: &MetadataDownload| same_torrent(&download.hashes, hashes);
        let keys: Vec<_> = self.metadata_downloads.iter().filter(|download| matches(download)).map(|d| d.key).collect();
        for key in keys {
            self.end_metadata_download(key, RemoveMode::KeepAll);
        }
    }

    /// Removes the hidden torrent and returns who waits for its metadata.
    fn end_metadata_download(&mut self, key: TorrentKey, mode: RemoveMode) -> Option<oneshot::Sender<TorrentInfo>> {
        let index = self.metadata_downloads.iter().position(|download| download.key == key)?;
        let waiter = self.metadata_downloads[index].waiter.take();
        match self.engine.remove_torrent(key, mode) {
            // The engine has not answered yet. `metadata_torrent_added` removes the torrent then.
            Ok(false) if self.pending_adds.contains_key(&key) => return waiter,
            Ok(_) => {}
            Err(error) => self.log.add(LogKind::Warning, error.to_string()),
        }
        self.metadata_downloads.swap_remove(index);
        waiter
    }

    pub(super) fn metadata_torrent_added(&mut self, key: TorrentKey, failure: Option<&str>) {
        if let Some(reason) = failure {
            self.log_no_metadata(reason);
            self.metadata_downloads.retain(|download| download.key != key);
        } else if self.metadata_downloads.iter().any(|download| download.key == key && download.waiter.is_none()) {
            self.end_metadata_download(key, RemoveMode::KeepAll);
        }
        self.add_successors();
    }

    /// Adds a torrent, or keeps it while a cancelled download still occupies its hashes.
    pub(super) fn wait_for_predecessor(&mut self, new: NewTorrent) -> mr_engine::Result<()> {
        let hashes = new.params.engine.info().info_hashes;
        let predecessor = self.metadata_downloads.iter().find(|download| same_torrent(&download.hashes, &hashes));
        match predecessor.map(|download| download.key) {
            None => self.add_to_engine(new),
            Some(predecessor) => {
                self.successors.push(Successor { predecessor, new });
                Ok(())
            }
        }
    }

    fn add_successors(&mut self) {
        let is_gone = |key| !self.metadata_downloads.iter().any(|download| download.key == key);
        let ready: Vec<_> = self.successors.extract_if(.., |successor| is_gone(successor.predecessor)).collect();
        for Successor { new, .. } in ready {
            let (hashes, origin) = (new.params.engine.info().info_hashes, new.origin.clone());
            if let Err(error) = self.add_to_engine(new) {
                self.add_failed(hashes, origin, &error.to_string());
            }
        }
    }

    /// Returns false if the torrent is not one of these downloads.
    pub(super) fn metadata_arrived(&mut self, key: TorrentKey, hashes: InfoHashes) -> bool {
        let Some(download) = self.metadata_downloads.iter_mut().find(|download| download.key == key) else {
            return false;
        };
        download.hashes = hashes;
        if let Some(handle) = self.engine.handle(key) {
            self.jobs.push(Job::Engine(Box::new(move || {
                Some(JobResult::Metadata { key, metadata: handle.metadata().ok().flatten() })
            })));
        }
        true
    }

    pub(super) fn metadata_read(&mut self, key: TorrentKey, metadata: Option<TorrentInfo>) {
        let waiter = self.end_metadata_download(key, RemoveMode::DeleteFiles);
        if let (Some(waiter), Some(metadata)) = (waiter, metadata) {
            // The caller may have stopped waiting.
            let _ = waiter.send(metadata);
        }
    }

    /// The engine found out that two downloads are halves of one hybrid torrent, and has its metadata.
    pub(super) fn answer_metadata_downloads(&mut self, hashes: &InfoHashes, metadata: &TorrentInfo) {
        let matches = |download: &MetadataDownload| same_torrent(&download.hashes, hashes);
        let keys: Vec<_> = self.metadata_downloads.iter().filter(|download| matches(download)).map(|d| d.key).collect();
        for key in keys {
            if let Some(waiter) = self.end_metadata_download(key, RemoveMode::KeepAll) {
                let _ = waiter.send(metadata.clone());
            }
        }
    }

    /// Those that the user added come first.
    pub(super) fn queue_metadata_downloads_last(&self) {
        for handle in self.metadata_downloads.iter().filter_map(|download| self.engine.handle(download.key)) {
            self.report(handle.queue_position_bottom());
        }
    }
}
