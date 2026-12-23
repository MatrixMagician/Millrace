//! What the rest of the program sees of the session: unchanging snapshots and events.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use mr_config::Utf8PathBuf;
use mr_engine::{InfoHashes, Metadata, TorrentStatus};

use crate::torrent::Torrent;
use crate::{Categories, OperatingMode, ShareLimits, StopCondition, Tag, TorrentId, TorrentState};

/// The whole session at one moment. Torrents that did not change are shared with the last view.
#[derive(Clone, Default)]
pub struct SessionView {
    pub torrents: BTreeMap<TorrentId, Arc<TorrentView>>,
    pub categories: Arc<Categories>,
    pub tags: Arc<BTreeSet<Tag>>,
    /// False until every saved torrent is back.
    pub is_restored: bool,
}

/// One torrent at one moment.
#[derive(Clone, Debug)]
pub struct TorrentView {
    pub id: TorrentId,
    pub hashes: InfoHashes,
    pub name: String,
    pub state: TorrentState,
    /// From 0 to 1.
    pub progress: f64,
    pub category: String,
    pub tags: BTreeSet<Tag>,
    pub save_path: Utf8PathBuf,
    /// Empty when incomplete files stay in the save path.
    pub download_path: Utf8PathBuf,
    /// Where the files are now. Empty without metadata.
    pub location: Utf8PathBuf,
    pub comment: String,
    pub is_auto_tmm: bool,
    pub is_stopped: bool,
    pub is_forced: bool,
    /// The torrent was complete once, even if it is not now.
    pub was_finished: bool,
    pub stop_condition: StopCondition,
    pub share_limits: ShareLimits,
    pub has_first_last_piece_priority: bool,
    pub files: Vec<FileView>,
    pub metadata: Option<Arc<Metadata>>,
    pub status: TorrentStatus,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileView {
    pub path: Utf8PathBuf,
    pub size: i64,
    pub priority: u8,
}

impl TorrentView {
    pub(crate) fn new(torrent: &Torrent, save_path: Utf8PathBuf, download_path: Utf8PathBuf) -> Self {
        let files = torrent.files.iter();
        Self {
            id: torrent.id(),
            hashes: torrent.hashes,
            name: torrent.display_name(),
            state: torrent.state,
            progress: torrent.progress(),
            category: torrent.category.clone(),
            tags: torrent.tags.clone(),
            save_path,
            download_path,
            location: torrent.location().to_owned(),
            comment: torrent.comment.clone(),
            is_auto_tmm: torrent.auto_tmm,
            is_stopped: torrent.stopped,
            is_forced: torrent.operating_mode == OperatingMode::Forced,
            was_finished: torrent.finished,
            stop_condition: torrent.stop_condition,
            share_limits: torrent.share_limits,
            has_first_last_piece_priority: torrent.first_last_piece_priority,
            files: files
                .map(|file| FileView { path: file.path.clone(), size: file.size, priority: file.priority })
                .collect(),
            metadata: torrent.metadata.clone(),
            status: torrent.status.clone(),
        }
    }
}

/// The signals of upstream's `BitTorrent::Session`. A torrent comes as it was when the event
/// happened, so it stays readable after its removal.
#[derive(Clone, Debug)]
pub enum Event {
    Restored,
    AllTorrentsFinished,
    CategoryAdded(String),
    CategoryRemoved(String),
    CategoryOptionsChanged(String),
    TagAdded(Tag),
    AddTorrentFailed { hashes: InfoHashes, reason: String },
    DuplicateTorrent { torrent: Arc<TorrentView>, message: String },
    TorrentAdded(Arc<TorrentView>),
    TorrentAboutToBeRemoved(Arc<TorrentView>),
    TorrentCategoryChanged { torrent: Arc<TorrentView>, previous: String },
    TorrentChecked(Arc<TorrentView>),
    TorrentFinished(Arc<TorrentView>),
    TorrentIdChanged { torrent: Arc<TorrentView>, previous: TorrentId },
    TorrentIoError { torrent: Arc<TorrentView>, message: String },
    TorrentMetadataReceived(Arc<TorrentView>),
    TorrentSavePathChanged(Arc<TorrentView>),
    TorrentSavingModeChanged(Arc<TorrentView>),
    TorrentStarted(Arc<TorrentView>),
    TorrentStopped(Arc<TorrentView>),
    TorrentTagAdded { torrent: Arc<TorrentView>, tag: Tag },
    TorrentTagRemoved { torrent: Arc<TorrentView>, tag: Tag },
    FileRenamed { torrent: Arc<TorrentView>, index: i32, old_path: Utf8PathBuf },
}
