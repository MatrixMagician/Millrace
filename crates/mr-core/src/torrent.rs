//! One torrent of the session. Ported from upstream's `torrentimpl.cpp`.

use std::collections::{BTreeSet, VecDeque};
use std::sync::Arc;

use mr_config::{Utf8Path, Utf8PathBuf};
use mr_engine::{
    AddParams, InfoHashes, Metadata, TorrentFlags, TorrentHandle, TorrentKey, TorrentState as EngineState,
    TorrentStatus,
};

use crate::content::{actual_path, user_path};
use crate::{ContentLayout, OperatingMode, ShareLimits, SslParameters, StopCondition, Tag, TorrentId, TorrentParams};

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
    /// The name shown to the user.
    pub path: Utf8PathBuf,
    /// The name on disk, as last reported by the engine.
    pub actual: Utf8PathBuf,
    pub priority: u8,
    pub completed: bool,
}

pub(crate) struct Torrent {
    pub key: TorrentKey,
    /// `None` while the torrent is being added to the engine again.
    pub handle: Option<Arc<dyn TorrentHandle>>,
    pub hashes: InfoHashes,
    pub status: TorrentStatus,
    pub state: TorrentState,
    /// Kept in step with the engine, for saving and for adding the torrent again.
    pub params: AddParams,
    pub metadata: Option<Arc<Metadata>>,
    pub files: Vec<File>,

    pub name: String,
    pub category: String,
    pub tags: BTreeSet<Tag>,
    pub save_path: Utf8PathBuf,
    pub download_path: Utf8PathBuf,
    pub comment: String,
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
    pub moving: bool,
    /// Data arrived since the last check.
    pub unchecked: bool,
    pub maintenance: Maintenance,
    pub save_requested: bool,
    pub renaming: usize,
    pub on_status: VecDeque<Trigger>,
    /// The finished event waits until files stop moving.
    pub finish_after_move: bool,
    pub restore_queue_position: Option<i32>,
}

impl Torrent {
    pub fn new(key: TorrentKey, handle: Arc<dyn TorrentHandle>, status: TorrentStatus, params: TorrentParams) -> Self {
        let info = params.engine.info();
        let mut torrent = Self {
            key,
            handle: Some(handle),
            hashes: status.info_hashes,
            state: TorrentState::CheckingResumeData,
            status,
            params: params.engine,
            metadata: None,
            files: Vec::new(),
            name: params.name,
            category: params.category,
            tags: params.tags,
            save_path: params.save_path,
            download_path: params.download_path,
            comment: if params.comment.is_empty() { info.comment } else { params.comment },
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
            moving: false,
            unchecked: false,
            maintenance: Maintenance::None,
            save_requested: false,
            renaming: 0,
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
            let actual = Utf8PathBuf::from(renamed.map_or(&file.path, |renamed| &renamed.path));
            let priority = usize::try_from(index).ok().and_then(|index| fields.file_priorities.get(index)).copied();
            File {
                engine_index: index,
                size: file.size,
                path: user_path(&actual),
                actual,
                priority: priority.unwrap_or(default_priority),
                completed: seed_mode,
            }
        });
        self.files = files.collect();
        self.metadata = Some(Arc::new(metadata));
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

    fn flags(&self) -> TorrentFlags {
        TorrentFlags::from_bits_retain(self.status.flags)
    }

    pub fn has_error(&self) -> bool {
        self.status.error.value != 0 || self.flags().contains(TorrentFlags::UPLOAD_MODE)
    }

    pub fn progress(&self) -> f64 {
        if self.is_checking() {
            f64::from(self.status.progress)
        } else if self.status.total_wanted == 0 {
            0.0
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

    /// The name on disk that a file should have now.
    pub fn target_path(&self, file: &File, append_extension: bool, unwanted_folder: bool) -> Utf8PathBuf {
        let incomplete = append_extension && file.size > 0 && !file.completed;
        actual_path(&file.path, incomplete, unwanted_folder && file.priority == IGNORED)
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

pub(crate) const IGNORED: u8 = 0;
/// Upstream's normal priority. libtorrent's own default is 4.
pub(crate) const NORMAL: u8 = 1;
pub(crate) const MAXIMUM: u8 = 7;

#[cfg(test)]
mod tests {
    use mr_engine::ErrorInfo;

    use super::{Metadata, OperatingMode, StopCondition, Torrent, TorrentState};
    use crate::testing::{metadata, torrent};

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
