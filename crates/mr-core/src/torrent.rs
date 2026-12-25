//! One torrent of the session. Ported from upstream's `torrentimpl.cpp`.

use std::collections::{BTreeSet, VecDeque};
use std::sync::{Arc, OnceLock};

use mr_config::{Utf8Path, Utf8PathBuf};
use mr_engine::{
    AddParams, InfoHashes, InitialState, Metadata, TorrentFlags, TorrentHandle, TorrentKey,
    TorrentState as EngineState, TorrentStatus, clock_now,
};

use crate::content::{actual_path, user_path};
use crate::speed::SpeedMonitor;
use crate::view::{FileView, FolderRename, MAX_ETA};
use crate::{
    ContentLayout, OperatingMode, ShareLimits, ShareLimitsMode, SslParameters, StopCondition, Tag, TorrentId,
    TorrentParams, TrackerStatus,
};

/// The states of upstream's `TorrentState`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TorrentState {
    ForcedDownloading,
    Downloading,
    ForcedDownloadingMetadata,
    DownloadingMetadata,
    StalledDownloading,
    ForcedUploading,
    Uploading,
    StalledUploading,
    CheckingResumeData,
    QueuedDownloading,
    QueuedUploading,
    CheckingUploading,
    CheckingDownloading,
    StoppedDownloading,
    StoppedUploading,
    Moving,
    MissingFiles,
    Error,
}

impl TorrentState {
    /// The name in the Web API.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ForcedDownloading => "forcedDL",
            Self::Downloading => "downloading",
            Self::ForcedDownloadingMetadata => "forcedMetaDL",
            Self::DownloadingMetadata => "metaDL",
            Self::StalledDownloading => "stalledDL",
            Self::ForcedUploading => "forcedUP",
            Self::Uploading => "uploading",
            Self::StalledUploading => "stalledUP",
            Self::CheckingResumeData => "checkingResumeData",
            Self::QueuedDownloading => "queuedDL",
            Self::QueuedUploading => "queuedUP",
            Self::CheckingUploading => "checkingUP",
            Self::CheckingDownloading => "checkingDL",
            Self::StoppedDownloading => "stoppedDL",
            Self::StoppedUploading => "stoppedUP",
            Self::Moving => "moving",
            Self::MissingFiles => "missingFiles",
            Self::Error => "error",
        }
    }
}

/// What to do when the next status arrives, or once files stop moving.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Trigger {
    Checked,
    Finished,
}

/// Why a file is renamed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Rename {
    File,
    /// Part of the first folder rename that is not over.
    InFolder {
        is_last: bool,
    },
}

/// A torrent that got metadata is added to the engine again with its files laid out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Maintenance {
    None,
    HandleMetadata,
}

pub(crate) struct File {
    /// The index in the torrent, which counts pad files.
    pub engine_index: i32,
    pub size: i64,
    /// The name shown to the user. It is usually the same as `actual`, and then shares its memory.
    pub path: Arc<Utf8Path>,
    /// The name on disk, as last reported by the engine.
    pub actual: Arc<Utf8Path>,
    pub priority: u8,
    pub completed: bool,
}

type EngineCommand = Box<dyn FnOnce(&dyn TorrentHandle) -> mr_engine::Result<()> + Send>;

/// `path`, in the memory of `other` if they are equal. Many torrents hold many paths.
pub(crate) fn shared_path(path: Utf8PathBuf, other: &Arc<Utf8Path>) -> Arc<Utf8Path> {
    if *path == **other { Arc::clone(other) } else { path.into() }
}

impl File {
    /// The name on disk that goes with a name for the user.
    pub fn disk_path(&self, path: &Utf8Path, append_extension: bool, unwanted_folder: bool) -> Utf8PathBuf {
        let incomplete = append_extension && self.size > 0 && !self.completed;
        actual_path(path, incomplete, unwanted_folder && self.priority == IGNORED)
    }
}

pub(crate) struct Torrent {
    pub key: TorrentKey,
    /// `None` while the torrent is being added to the engine again.
    pub handle: Option<Arc<dyn TorrentHandle>>,
    /// Commands that arrived while there was no handle.
    waiting: Vec<EngineCommand>,
    pub hashes: InfoHashes,
    pub status: TorrentStatus,
    pub state: TorrentState,
    /// Kept in step with the engine, for saving and for adding the torrent again.
    pub params: AddParams,
    pub metadata: Option<Arc<Metadata>>,
    files: Vec<File>,
    /// `files` as readers see them, built when somebody asks after a change.
    file_views: OnceLock<Arc<[FileView]>>,
    pub trackers: Arc<[TrackerStatus]>,
    pub url_seeds: Arc<[String]>,
    pub speeds: SpeedMonitor,

    pub name: String,
    pub category: String,
    pub tags: BTreeSet<Tag>,
    pub save_path: Utf8PathBuf,
    pub download_path: Utf8PathBuf,
    pub comment: String,
    pub creator: String,
    pub creation_date: i64,
    /// Bytes per second. 0 means no limit.
    pub download_limit: i32,
    pub upload_limit: i32,
    pub content_layout: ContentLayout,
    pub operating_mode: OperatingMode,
    pub auto_tmm: bool,
    pub first_last_piece_priority: bool,
    pub finished: bool,
    pub stopped: bool,
    pub stop_condition: StopCondition,
    pub share_limits: ShareLimits,
    pub ssl: SslParameters,

    pub missing_files: bool,
    /// The reason of the last file error.
    pub file_error: String,
    pub moving: bool,
    /// Data arrived since the last check.
    pub unchecked: bool,
    pub maintenance: Maintenance,
    pub save_requested: bool,
    /// The next save has the hashes that the backup of the torrent file needs.
    pub backup_after_save: bool,
    /// Renames that the engine has not answered. It answers in order.
    pub renaming: VecDeque<Rename>,
    pub folder_renames: VecDeque<FolderRename>,
    pub on_status: VecDeque<Trigger>,
    /// The finished event waits until files stop moving.
    pub finish_after_move: bool,
    pub restore_queue_position: Option<i32>,
}

impl Torrent {
    pub fn new(key: TorrentKey, handle: Arc<dyn TorrentHandle>, state: InitialState, params: TorrentParams) -> Self {
        let info = params.engine.info();
        let fields = params.engine.fields();
        let status = state.status;
        let mut torrent = Self {
            key,
            handle: Some(handle),
            waiting: Vec::new(),
            hashes: status.info_hashes,
            state: TorrentState::CheckingResumeData,
            status,
            params: params.engine,
            metadata: None,
            files: Vec::new(),
            file_views: OnceLock::new(),
            trackers: state.trackers.into_iter().map(TrackerStatus::new).collect(),
            url_seeds: state.url_seeds.into(),
            speeds: SpeedMonitor::default(),
            name: params.name,
            category: params.category,
            tags: params.tags,
            save_path: params.save_path,
            download_path: params.download_path,
            comment: if params.comment.is_empty() { info.comment } else { params.comment },
            creator: info.created_by,
            creation_date: info.creation_date,
            download_limit: clean_limit(fields.download_limit),
            upload_limit: clean_limit(fields.upload_limit),
            content_layout: params.content_layout,
            operating_mode: params.operating_mode,
            auto_tmm: params.auto_tmm,
            first_last_piece_priority: params.first_last_piece_priority,
            finished: params.finished,
            stopped: params.stopped,
            stop_condition: StopCondition::None,
            share_limits: params.share_limits,
            ssl: params.ssl,
            missing_files: false,
            file_error: String::new(),
            moving: false,
            unchecked: false,
            maintenance: Maintenance::None,
            save_requested: false,
            backup_after_save: false,
            renaming: VecDeque::new(),
            folder_renames: VecDeque::new(),
            on_status: VecDeque::new(),
            finish_after_move: false,
            restore_queue_position: None,
        };
        if let Some(metadata) = torrent.params.metadata().and_then(|metadata| metadata.describe().ok()) {
            torrent.set_metadata(metadata);
        }
        torrent.set_stop_condition(params.stop_condition);
        torrent
    }

    /// Lists the files, with names and priorities from `params`.
    pub fn set_metadata(&mut self, metadata: Metadata) {
        let fields = self.params.fields();
        let seed_mode = TorrentFlags::from_bits_retain(fields.flags).contains(TorrentFlags::SEED_MODE);
        let default_priority = if fields.file_priorities.is_empty() { NORMAL } else { IGNORED };
        let files = metadata.files.iter().zip(0_i32..).filter(|(file, _)| !file.is_pad).map(|(file, index)| {
            let renamed = fields.renamed_files.iter().find(|renamed| renamed.index == index);
            let actual: Arc<Utf8Path> = Utf8Path::new(renamed.map_or(&file.path, |renamed| &renamed.path)).into();
            let priority = usize::try_from(index).ok().and_then(|index| fields.file_priorities.get(index)).copied();
            File {
                engine_index: index,
                size: file.size,
                path: shared_path(user_path(&actual), &actual),
                actual,
                priority: priority.unwrap_or(default_priority),
                completed: seed_mode,
            }
        });
        self.files = files.collect();
        self.file_views.take();
        self.metadata = Some(Arc::new(metadata));
    }

    pub fn files(&self) -> &[File] {
        &self.files
    }

    pub fn files_mut(&mut self) -> &mut [File] {
        self.file_views.take();
        &mut self.files
    }

    pub fn file_views(&self) -> Arc<[FileView]> {
        Arc::clone(self.file_views.get_or_init(|| {
            let is_complete = self.files.iter().all(|file| file.completed);
            let views = self.files.iter().map(|file| FileView {
                path: Arc::clone(&file.path),
                size: file.size,
                priority: file.priority,
                progress: if is_complete { 1.0 } else { self.file_progress(file) },
                disk_path: Arc::clone(&file.actual),
                engine_index: file.engine_index,
            });
            views.collect()
        }))
    }

    /// Counts whole pieces, as `TorrentImpl::updateProgress` does.
    fn file_progress(&self, file: &File) -> f64 {
        let Some(metadata) = &self.metadata else { return 0.0 };
        let entry = usize::try_from(file.engine_index).ok().and_then(|index| metadata.files.get(index));
        let Some(entry) = entry.filter(|entry| entry.size > 0) else { return 1.0 };
        let piece_length = i64::from(metadata.piece_length.max(1));
        let (start, end) = (entry.offset, entry.offset + entry.size);
        let pieces = start / piece_length..=(end - 1) / piece_length;
        let present = pieces.filter(|piece| {
            let byte = usize::try_from(piece / 8).ok().and_then(|byte| self.status.pieces.get(byte));
            byte.is_some_and(|byte| byte & (0x80 >> (piece % 8)) != 0)
        });
        let done: i64 =
            present.map(|piece| end.min((piece + 1) * piece_length) - start.max(piece * piece_length)).sum();
        if done == entry.size { 1.0 } else { done as f64 / entry.size as f64 }
    }

    /// Takes over what the engine reports.
    pub fn set_status(&mut self, status: TorrentStatus) {
        if status.num_pieces != self.status.num_pieces {
            self.file_views.take();
        }
        self.speeds.add(status.download_payload_rate, status.upload_payload_rate);
        self.status = status;
    }

    /// Until the engine has checked the files again.
    pub fn forget_progress(&mut self) {
        self.status.num_pieces = 0;
        self.status.pieces.fill(0);
        for file in self.files_mut() {
            file.completed = false;
        }
    }

    /// Tells the engine something about this torrent, as soon as it has it.
    pub fn tell(
        &mut self,
        command: impl FnOnce(&dyn TorrentHandle) -> mr_engine::Result<()> + Send + 'static,
    ) -> mr_engine::Result<()> {
        match &self.handle {
            Some(handle) => command(&**handle),
            None => {
                self.waiting.push(Box::new(command));
                Ok(())
            }
        }
    }

    pub fn take_waiting(&mut self) -> Vec<EngineCommand> {
        std::mem::take(&mut self.waiting)
    }

    /// Forgets what the trackers answered. Ported from `TorrentImpl::resetTrackerEntryStatuses`.
    pub fn reset_trackers(&mut self) {
        let spec = |tracker: &TrackerStatus| TrackerStatus {
            url: tracker.url.clone(),
            tier: tracker.tier,
            ..TrackerStatus::default()
        };
        self.trackers = self.trackers.iter().map(spec).collect();
    }

    /// Ported from `TorrentImpl::eta`.
    pub fn eta(&self, limits: &ShareLimits) -> i64 {
        if self.stopped {
            return MAX_ETA;
        }
        let speed = self.speeds.average();
        let status = &self.status;
        if !self.is_complete() {
            let left = status.total_wanted - status.total_wanted_done;
            return if speed.download == 0.0 { MAX_ETA } else { (left as f64 / speed.download) as i64 };
        }
        let mut candidates = Vec::new();
        if limits.ratio >= 0.0 {
            let downloaded = if status.all_time_download > 0 { status.all_time_download } else { status.total_wanted };
            let left = downloaded as f64 * limits.ratio - status.all_time_upload as f64;
            candidates.push(if left <= 0.0 {
                0
            } else if speed.upload > 0.0 {
                (left / speed.upload) as i64
            } else {
                MAX_ETA
            });
        }
        let mut until = |minutes: i32, passed: i64| {
            if minutes >= 0 {
                candidates.push((i64::from(minutes) * 60 - passed).max(0));
            }
        };
        until(limits.seeding_minutes, status.finished_seconds);
        until(limits.inactive_seeding_minutes, seconds_since_activity(status).unwrap_or(-1));
        let chosen = if limits.mode == ShareLimitsMode::MatchAny {
            candidates.into_iter().min()
        } else {
            candidates.into_iter().max()
        };
        chosen.unwrap_or(MAX_ETA)
    }

    pub fn id(&self) -> TorrentId {
        TorrentId::new(&self.hashes)
    }

    pub fn display_name(&self) -> String {
        if !self.name.is_empty() {
            return self.name.clone();
        }
        let name = self.metadata.as_ref().map_or(&self.status.name, |metadata| &metadata.name);
        if name.is_empty() { self.id().to_string() } else { name.to_owned() }
    }

    /// Where the files are now. Empty without metadata.
    pub fn location(&self) -> &Utf8Path {
        Utf8Path::new(if self.metadata.is_some() { self.status.save_path.as_str() } else { "" })
    }

    pub fn is_forced(&self) -> bool {
        !self.stopped && self.operating_mode == OperatingMode::Forced
    }

    pub fn is_checking(&self) -> bool {
        matches!(EngineState::from(&self.status), EngineState::CheckingFiles | EngineState::CheckingResumeData)
    }

    pub fn is_complete(&self) -> bool {
        matches!(EngineState::from(&self.status), EngineState::Finished | EngineState::Seeding)
    }

    pub fn flags(&self) -> TorrentFlags {
        TorrentFlags::from_bits_retain(self.status.flags)
    }

    pub fn has_error(&self) -> bool {
        self.status.error.value != 0 || self.flags().contains(TorrentFlags::UPLOAD_MODE)
    }

    /// Ported from `TorrentImpl::error`.
    pub fn error(&self) -> Option<String> {
        if self.status.error.value != 0 {
            return Some(self.status.error.message.clone());
        }
        self.has_error().then(|| {
            let reason = &self.file_error;
            format!("Couldn't write to file. Reason: \"{reason}\". Torrent is now in \"upload only\" mode.")
        })
    }

    pub fn progress(&self) -> f64 {
        if self.is_checking() {
            f64::from(self.status.progress)
        } else if self.status.total_wanted == 0 {
            0.0
        } else if self.status.total_wanted_done == self.status.total_wanted {
            1.0
        } else {
            self.status.total_wanted_done as f64 / self.status.total_wanted as f64
        }
    }

    /// Ported branch for branch from `TorrentImpl::updateState`.
    pub fn update_state(&mut self, queueing: bool) {
        let internally_paused = self.flags().contains(TorrentFlags::AUTO_MANAGED | TorrentFlags::PAUSED);
        let queued = queueing && !self.stopped && internally_paused;
        let engine = EngineState::from(&self.status);
        self.state = if engine == EngineState::CheckingResumeData {
            TorrentState::CheckingResumeData
        } else if self.moving {
            TorrentState::Moving
        } else if self.missing_files {
            TorrentState::MissingFiles
        } else if self.has_error() {
            TorrentState::Error
        } else if self.metadata.is_none() {
            match (self.stopped, queued, self.is_forced()) {
                (true, ..) => TorrentState::StoppedDownloading,
                (_, true, _) => TorrentState::QueuedDownloading,
                (_, _, true) => TorrentState::ForcedDownloadingMetadata,
                _ => TorrentState::DownloadingMetadata,
            }
        } else if engine == EngineState::CheckingFiles && !self.stopped {
            if self.finished { TorrentState::CheckingUploading } else { TorrentState::CheckingDownloading }
        } else if self.is_complete() {
            match (self.stopped, queued, self.is_forced()) {
                (true, ..) => TorrentState::StoppedUploading,
                (_, true, _) => TorrentState::QueuedUploading,
                (_, _, true) => TorrentState::ForcedUploading,
                _ if self.status.upload_payload_rate > 0 => TorrentState::Uploading,
                _ => TorrentState::StalledUploading,
            }
        } else {
            match (self.stopped, queued, self.is_forced()) {
                (true, ..) => TorrentState::StoppedDownloading,
                (_, true, _) => TorrentState::QueuedDownloading,
                (_, _, true) => TorrentState::ForcedDownloading,
                _ if self.status.download_payload_rate > 0 => TorrentState::Downloading,
                _ => TorrentState::StalledDownloading,
            }
        };
    }

    /// Ignores a condition that the torrent has already passed.
    pub fn set_stop_condition(&mut self, condition: StopCondition) {
        let passed = match condition {
            StopCondition::None => false,
            StopCondition::MetadataReceived => self.metadata.is_some(),
            StopCondition::FilesChecked => self.metadata.is_some() && !self.is_checking(),
        };
        if !self.stopped && !passed {
            self.stop_condition = condition;
        }
    }

    /// Ported from `TorrentImpl::applyFirstLastPiecePriority`.
    pub fn piece_priorities(&self, first_last: bool) -> Vec<u8> {
        let Some(metadata) = &self.metadata else { return Vec::new() };
        let mut priorities = vec![IGNORED; usize::try_from(metadata.num_pieces).unwrap_or(0)];
        let piece_length = i64::from(metadata.piece_length.max(1));
        for file in self.files.iter().filter(|file| file.priority != IGNORED && file.size > 0) {
            let Some(entry) = usize::try_from(file.engine_index).ok().and_then(|index| metadata.files.get(index))
            else {
                continue;
            };
            let first = usize::try_from(entry.offset / piece_length).unwrap_or(0);
            let last = usize::try_from((entry.offset + entry.size - 1) / piece_length).unwrap_or(0);
            let Some(pieces) = priorities.get_mut(first..=last) else { continue };
            pieces.fill(file.priority);
            if first_last {
                // One percent of the file at each end.
                let edge = (file.size as f64 * 0.01 / piece_length as f64).ceil() as usize;
                let count = pieces.len();
                pieces[..edge.min(count)].fill(MAXIMUM);
                pieces[count - edge.min(count)..].fill(MAXIMUM);
            }
        }
        priorities
    }

    /// What to save. Ported from `TorrentImpl::prepareResumeData`.
    pub fn saved_params(&self) -> TorrentParams {
        TorrentParams {
            engine: self.params.clone(),
            name: self.name.clone(),
            category: self.category.clone(),
            tags: self.tags.clone(),
            save_path: if self.auto_tmm { Utf8PathBuf::new() } else { self.save_path.clone() },
            download_path: if self.auto_tmm { Utf8PathBuf::new() } else { self.download_path.clone() },
            comment: self.comment.clone(),
            content_layout: self.content_layout,
            operating_mode: self.operating_mode,
            auto_tmm: self.auto_tmm,
            first_last_piece_priority: self.first_last_piece_priority,
            finished: self.finished,
            stopped: self.stopped,
            stop_condition: self.stop_condition,
            share_limits: self.share_limits,
            ssl: self.ssl.clone(),
        }
    }

    pub fn update_flags(&mut self, change: impl FnOnce(TorrentFlags) -> TorrentFlags) {
        let mut fields = self.params.fields();
        fields.flags = change(TorrentFlags::from_bits_retain(fields.flags)).bits();
        self.params.set_fields(&fields);
    }
}

/// How libtorrent itself reads a rate limit.
pub(crate) fn clean_limit(limit: i32) -> i32 {
    if limit < 0 || limit == i32::MAX { 0 } else { limit }
}

/// `None` if the torrent never transferred anything. Ported from `TorrentImpl::timeSinceActivity`.
pub(crate) fn seconds_since_activity(status: &TorrentStatus) -> Option<i64> {
    let times = [status.last_upload, status.last_download];
    times.into_iter().filter(|time| *time != 0).max().map(|time| clock_now() - time)
}

/// Uploaded over downloaded. Infinite if there is only an upload. Ported from `TorrentImpl::realRatio`.
pub(crate) fn ratio(status: &TorrentStatus) -> f64 {
    let TorrentStatus { all_time_upload, all_time_download, total_done, .. } = *status;
    // A seeder that lost its statistics counts what it has as downloaded.
    let is_lost = (all_time_download as f64) < total_done as f64 * 0.01;
    let downloaded = if is_lost { total_done } else { all_time_download };
    match (all_time_upload, downloaded) {
        (0, 0) => 0.0,
        (_, 0) => f64::INFINITY,
        _ => all_time_upload as f64 / downloaded as f64,
    }
}

pub(crate) const IGNORED: u8 = 0;
/// Upstream's normal priority. libtorrent's own default is 4.
pub(crate) const NORMAL: u8 = 1;
pub(crate) const MAXIMUM: u8 = 7;

#[cfg(test)]
mod tests {
    use mr_engine::{ErrorInfo, TorrentStatus};

    use super::{Metadata, OperatingMode, ShareLimits, ShareLimitsMode, StopCondition, Torrent, TorrentState};
    use crate::testing::{metadata, torrent};
    use crate::view::MAX_ETA;

    /// Each row changes a running, incomplete torrent with metadata.
    #[test]
    fn every_state_is_reached() {
        const CHECKING_FILES: i32 = 1;
        const SEEDING: i32 = 5;
        const CHECKING_RESUME_DATA: i32 = 7;
        const AUTO_MANAGED_AND_PAUSED: u64 = 1 << 5 | 1 << 4;
        type Change = fn(&mut Torrent);
        let rows: &[(&str, Change)] = &[
            ("stalledDL", |_| {}),
            ("downloading", |t| t.status.download_payload_rate = 1),
            ("forcedDL", |t| t.operating_mode = OperatingMode::Forced),
            ("stoppedDL", |t| t.stopped = true),
            ("queuedDL", |t| t.status.flags = AUTO_MANAGED_AND_PAUSED),
            ("metaDL", |t| t.metadata = None),
            ("forcedMetaDL", |t| (t.metadata, t.operating_mode) = (None, OperatingMode::Forced)),
            ("stoppedDL", |t| (t.metadata, t.stopped) = (None, true)),
            ("queuedDL", |t| (t.metadata, t.status.flags) = (None, AUTO_MANAGED_AND_PAUSED)),
            ("stalledUP", |t| t.status.state = SEEDING),
            ("uploading", |t| (t.status.state, t.status.upload_payload_rate) = (SEEDING, 1)),
            ("forcedUP", |t| (t.status.state, t.operating_mode) = (SEEDING, OperatingMode::Forced)),
            ("stoppedUP", |t| (t.status.state, t.stopped) = (SEEDING, true)),
            ("queuedUP", |t| (t.status.state, t.status.flags) = (SEEDING, AUTO_MANAGED_AND_PAUSED)),
            ("checkingDL", |t| t.status.state = CHECKING_FILES),
            ("checkingUP", |t| (t.status.state, t.finished) = (CHECKING_FILES, true)),
            ("stoppedDL", |t| (t.status.state, t.stopped) = (CHECKING_FILES, true)),
            ("checkingResumeData", |t| (t.status.state, t.moving) = (CHECKING_RESUME_DATA, true)),
            ("moving", |t| (t.moving, t.missing_files) = (true, true)),
            ("missingFiles", |t| (t.missing_files, t.status.error.value) = (true, 1)),
            ("error", |t| t.status.error = ErrorInfo { value: 1, ..ErrorInfo::default() }),
            ("error", |t| t.status.flags = 1 << 1),
        ];
        for (expected, change) in rows {
            let mut torrent = torrent();
            change(&mut torrent);
            torrent.update_state(true);
            assert_eq!(torrent.state.as_str(), *expected);
        }
        let mut names: Vec<_> = rows.iter().map(|(name, _)| *name).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), 18);

        // Without queueing, a paused torrent that should run is not called queued.
        let mut torrent = torrent();
        torrent.status.flags = AUTO_MANAGED_AND_PAUSED;
        torrent.update_state(false);
        assert_eq!(torrent.state, TorrentState::StalledDownloading);
    }

    #[test]
    fn a_passed_stop_condition_is_ignored() {
        let mut torrent = torrent();
        for condition in [StopCondition::MetadataReceived, StopCondition::FilesChecked] {
            torrent.set_stop_condition(condition);
            assert_eq!(torrent.stop_condition, StopCondition::None);
        }
        torrent.status.state = 1;
        torrent.set_stop_condition(StopCondition::FilesChecked);
        assert_eq!(torrent.stop_condition, StopCondition::FilesChecked);
    }

    #[test]
    fn estimates_follow_the_average_speed_and_the_limits() {
        const SEEDING: i32 = 5;
        type Change = fn(&mut Torrent, &mut ShareLimits);
        let rows: &[(i64, Change)] = &[
            (95, |_, _| {}),
            (MAX_ETA, |t, _| t.stopped = true),
            (MAX_ETA, |t, _| t.speeds.reset()),
            (MAX_ETA, |t, _| t.status.state = SEEDING),
            // 1000 downloaded at a ratio of 2 leaves 1500 to upload at 5 per second.
            (300, |t, limits| (t.status.state, limits.ratio) = (SEEDING, 2.0)),
            (0, |t, limits| (t.status.state, limits.ratio) = (SEEDING, 0.1)),
            (50, |t, limits| (t.status.state, limits.seeding_minutes) = (SEEDING, 1)),
            (50, |t, limits| (t.status.state, limits.ratio, limits.seeding_minutes) = (SEEDING, 2.0, 1)),
            (300, |t, limits| {
                (t.status.state, limits.ratio, limits.seeding_minutes) = (SEEDING, 2.0, 1);
                limits.mode = ShareLimitsMode::MatchAll;
            }),
        ];
        for (number, (expected, change)) in rows.iter().enumerate() {
            let mut torrent = torrent();
            torrent.status = TorrentStatus {
                total_wanted: 2000,
                total_wanted_done: 1050,
                all_time_download: 1000,
                all_time_upload: 500,
                finished_seconds: 10,
                ..torrent.status
            };
            torrent.speeds.add(5, 0);
            torrent.speeds.add(15, 10);
            let mut limits = ShareLimits {
                ratio: -1.0,
                seeding_minutes: -1,
                inactive_seeding_minutes: -1,
                mode: ShareLimitsMode::MatchAny,
                ..ShareLimits::default()
            };
            change(&mut torrent, &mut limits);
            assert_eq!(torrent.eta(&limits), *expected, "row {number}");
        }
    }

    #[test]
    fn files_progress_by_whole_pieces() {
        let mut torrent = torrent();
        torrent.set_metadata(metadata(&[16384 * 3 / 2, 16384 / 2, 0, 16384 * 8]));
        let progress = |torrent: &Torrent| torrent.file_views().iter().map(|file| file.progress).collect::<Vec<_>>();
        assert_eq!(progress(&torrent), [0.0, 0.0, 1.0, 0.0]);
        // The second piece holds the end of the first file and all of the second.
        let status = TorrentStatus { num_pieces: 2, pieces: vec![0b0110_0000, 0], ..torrent.status.clone() };
        torrent.set_status(status);
        assert_eq!(progress(&torrent), [1.0 / 3.0, 1.0, 1.0, 0.125]);
        torrent.forget_progress();
        assert_eq!(progress(&torrent), [0.0, 0.0, 1.0, 0.0]);
    }

    #[test]
    fn first_and_last_pieces_come_first() {
        let mut torrent = torrent();
        // Files of 250, 10 and 40 pieces.
        torrent.set_metadata(metadata(&[250 * 16384, 10 * 16384, 40 * 16384]));
        torrent.files[1].priority = 0;
        torrent.files[2].priority = 6;
        let plain = torrent.piece_priorities(false);
        assert_eq!((plain.len(), plain[0], plain[255], plain[260]), (300, 1, 0, 6));
        let edges = torrent.piece_priorities(true);
        let first: Vec<usize> = (0..300).filter(|piece| edges[*piece] == 7).collect();
        assert_eq!(first, [0, 1, 2, 247, 248, 249, 260, 299]);
        let _: &Metadata = torrent.metadata.as_ref().unwrap();
    }
}
