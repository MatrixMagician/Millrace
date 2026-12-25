//! What the rest of the program sees of the session: unchanging snapshots and events.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::sync::Arc;

use mr_config::{Utf8Path, Utf8PathBuf};
use mr_engine::{InfoHashes, Metadata, TorrentStatus, TrackerSpec};

use crate::content::root_folder;
use crate::id::hex;
use crate::torrent::{Torrent, ratio, seconds_since_activity};
use crate::{Categories, SessionStatus, ShareLimits, StopCondition, Tag, TorrentId, TorrentState, TrackerStatus};

/// The whole session at one moment. Torrents that did not change are shared with the last view.
#[derive(Clone, Default)]
pub struct SessionView {
    pub torrents: BTreeMap<TorrentId, Arc<TorrentView>>,
    pub categories: Arc<Categories>,
    pub tags: Arc<BTreeSet<Tag>>,
    /// False until every saved torrent is back.
    pub is_restored: bool,
    /// How many percent of the saved torrents are back.
    pub restore_progress: u8,
    pub status: SessionStatus,
}

impl SessionView {
    /// Ported from `SessionImpl::findTorrent`. A hybrid torrent is known by its v1 hash too.
    pub fn find(&self, hashes: &InfoHashes) -> Option<&Arc<TorrentView>> {
        let by_id = |id: TorrentId| self.torrents.get(&id);
        by_id(TorrentId::new(hashes)).or_else(|| {
            if !hashes.has_v1 {
                return None;
            }
            let same = |torrent: &&Arc<TorrentView>| torrent.hashes.has_v1 && torrent.hashes.v1 == hashes.v1;
            by_id(TorrentId::from_v1(hashes.v1)).or_else(|| self.torrents.values().find(same))
        })
    }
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
    /// With the limits of the category and the session filled in.
    pub effective_share_limits: ShareLimits,
    /// Bytes per second. 0 means no limit.
    pub download_limit: i32,
    pub upload_limit: i32,
    /// Seconds. `MAX_ETA` when there is no end in sight.
    pub eta: i64,
    pub creator: String,
    /// Seconds since the Unix epoch. 0 when unknown, as for the times in `status`.
    pub creation_date: i64,
    pub trackers: Arc<[TrackerStatus]>,
    pub url_seeds: Arc<[String]>,
    pub has_first_last_piece_priority: bool,
    pub files: Arc<[FileView]>,
    pub metadata: Option<Arc<Metadata>>,
    pub status: TorrentStatus,
    /// Why the torrent has an error, if it has one.
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FileView {
    pub path: Arc<Utf8Path>,
    pub size: i64,
    pub priority: u8,
    /// From 0 to 1.
    pub progress: f64,
    /// Where the file is, below `TorrentView::location`. It differs from `path` while incomplete.
    pub disk_path: Arc<Utf8Path>,
    /// The index in `Metadata::files`, which also counts padding.
    pub engine_index: i32,
}

/// 100 days.
pub const MAX_ETA: i64 = 8_640_000;

/// What a torrent takes from its category and the session.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Inherited {
    pub save_path: Utf8PathBuf,
    pub download_path: Utf8PathBuf,
    pub share_limits: ShareLimits,
}

impl TorrentView {
    pub(crate) fn new(torrent: &Torrent, inherited: Inherited) -> Self {
        let mut status = torrent.status.clone();
        if torrent.stopped {
            // The engine still reports the last transfers for a moment.
            (status.download_payload_rate, status.upload_payload_rate) = (0, 0);
        }
        Self {
            id: torrent.id(),
            hashes: torrent.hashes,
            name: torrent.display_name(),
            state: torrent.state,
            progress: torrent.progress(),
            category: torrent.category.clone(),
            tags: torrent.tags.clone(),
            save_path: inherited.save_path,
            download_path: inherited.download_path,
            location: torrent.location().to_owned(),
            comment: torrent.comment.clone(),
            is_auto_tmm: torrent.auto_tmm,
            is_stopped: torrent.stopped,
            is_forced: torrent.is_forced(),
            was_finished: torrent.finished,
            stop_condition: torrent.stop_condition,
            share_limits: torrent.share_limits,
            effective_share_limits: inherited.share_limits,
            download_limit: torrent.download_limit,
            upload_limit: torrent.upload_limit,
            eta: torrent.eta(&inherited.share_limits),
            creator: torrent.creator.clone(),
            creation_date: torrent.creation_date,
            trackers: Arc::clone(&torrent.trackers),
            url_seeds: Arc::clone(&torrent.url_seeds),
            has_first_last_piece_priority: torrent.first_last_piece_priority,
            files: torrent.file_views(),
            metadata: torrent.metadata.clone(),
            error: torrent.error(),
            status,
        }
    }

    pub(crate) fn matches(&self, inherited: &Inherited) -> bool {
        self.save_path == inherited.save_path
            && self.download_path == inherited.download_path
            && self.effective_share_limits == inherited.share_limits
    }

    pub fn has_piece(&self, index: i32) -> bool {
        has_piece(&self.status.pieces, index)
    }

    /// Those that share bytes with the file. `None` without metadata. A file without content has none.
    pub fn pieces_of(&self, file: &FileView) -> Option<Range<usize>> {
        let metadata = self.metadata.as_ref()?;
        let entry = metadata.files.get(usize::try_from(file.engine_index).ok()?)?;
        let length = i64::from(metadata.piece_length.max(1));
        let first = entry.offset / length;
        let end = if entry.size > 0 { (entry.offset + entry.size - 1) / length + 1 } else { first };
        Some(usize::try_from(first).ok()?..usize::try_from(end).ok()?)
    }

    /// The share of the file that peers have, from 0 to 1. `availability` counts the peers that have each piece. It is
    /// empty while seeding, and then the share is -1.
    pub fn file_availability(&self, file: &FileView, availability: &[i32]) -> f64 {
        let Some(pieces) = self.pieces_of(file).filter(|_| !availability.is_empty()) else { return -1.0 };
        if pieces.is_empty() {
            return 1.0;
        }
        let available = availability.get(pieces.clone()).unwrap_or_default().iter().filter(|peers| **peers > 0);
        available.count() as f64 / pieces.len() as f64
    }

    /// The folder that holds every file, or an empty path if there is none.
    pub fn root_path(&self) -> Utf8PathBuf {
        let root = root_folder(self.files.iter().map(|file| &*file.path));
        root.map(|root| self.location.join(root)).unwrap_or_default()
    }

    /// The only file, the root folder, or else the location.
    pub fn content_path(&self) -> Utf8PathBuf {
        if let [file] = &self.files[..] {
            return self.location.join(&file.path);
        }
        let root = self.root_path();
        if root.as_str().is_empty() { self.location.clone() } else { root }
    }

    /// Uploaded over downloaded. Infinite if nothing was downloaded.
    pub fn ratio(&self) -> f64 {
        ratio(&self.status)
    }

    /// The ratio per month of activity.
    pub fn popularity(&self) -> f64 {
        const SECONDS_PER_MONTH: f64 = 2_629_746.0;
        let months = self.status.active_seconds as f64 / SECONDS_PER_MONTH;
        if months > 0.0 { self.ratio() / months } else { 0.0 }
    }

    /// `None` if the torrent never transferred anything.
    pub fn seconds_since_activity(&self) -> Option<i64> {
        seconds_since_activity(&self.status)
    }

    /// The tracker that answered last, or else the first one.
    pub fn current_tracker(&self) -> &str {
        if !self.status.current_tracker.is_empty() {
            return &self.status.current_tracker;
        }
        self.trackers.first().map_or("", |tracker| &tracker.url)
    }

    /// Ported from `TorrentImpl::createMagnetURI`.
    pub fn magnet_uri(&self) -> String {
        let mut parts = Vec::new();
        if self.hashes.has_v1 {
            parts.push(format!("xt=urn:btih:{}", hex(&self.hashes.v1)));
        }
        if self.hashes.has_v2 {
            parts.push(format!("xt=urn:btmh:1220{}", hex(&self.hashes.v2)));
        }
        if self.name != self.id.to_string() {
            parts.push(format!("dn={}", percent_encode(&self.name)));
        }
        if let Some(metadata) = &self.metadata {
            parts.push(format!("xl={}", metadata.total_size));
        }
        parts.extend(self.trackers.iter().map(|tracker| format!("tr={}", percent_encode(&tracker.url))));
        parts.extend(self.url_seeds.iter().map(|url| format!("ws={}", percent_encode(&encode_url(url)))));
        format!("magnet:?{}", parts.join("&"))
    }
}

/// `QUrl::toPercentEncoding`.
fn percent_encode(text: &str) -> String {
    encode_bytes(text, |byte| byte.is_ascii_alphanumeric() || b"-._~".contains(&byte))
}

pub(crate) fn has_piece(pieces: &[u8], index: i32) -> bool {
    let Ok(index) = usize::try_from(index) else { return false };
    // The first piece is the most significant bit.
    pieces.get(index / 8).is_some_and(|byte| byte << (index % 8) & 0x80 != 0)
}

/// Encodes what may not stand in a URL, as `QUrl::FullyEncoded` does.
fn encode_url(url: &str) -> String {
    encode_bytes(url, |byte| byte.is_ascii_graphic() && !b"\"<>\\^`{|}".contains(&byte))
}

fn encode_bytes(text: &str, keep: impl Fn(u8) -> bool) -> String {
    const DIGITS: &[u8; 16] = b"0123456789ABCDEF";
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        if keep(byte) {
            encoded.push(char::from(byte));
        } else {
            let digits = [byte >> 4, byte & 15].map(|digit| char::from(DIGITS[usize::from(digit)]));
            encoded.extend(['%', digits[0], digits[1]]);
        }
    }
    encoded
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
    TagRemoved(Tag),
    /// With the number of its rules.
    IpFilterParsed(usize),
    AddTorrentFailed {
        hashes: InfoHashes,
        reason: String,
    },
    DuplicateTorrent {
        torrent: Arc<TorrentView>,
        message: String,
    },
    TorrentAdded(Arc<TorrentView>),
    /// Comes after `TorrentAdded` if somebody named a file or a link.
    SourceAdded {
        source: String,
        torrent: Arc<TorrentView>,
    },
    /// The same for a file or a link that did not lead to a torrent.
    SourceRefused {
        source: String,
        reason: String,
    },
    TorrentAboutToBeRemoved(Arc<TorrentView>),
    TorrentCategoryChanged {
        torrent: Arc<TorrentView>,
        previous: String,
    },
    TorrentChecked(Arc<TorrentView>),
    TorrentFinished(Arc<TorrentView>),
    TorrentIdChanged {
        torrent: Arc<TorrentView>,
        previous: TorrentId,
    },
    TorrentIoError {
        torrent: Arc<TorrentView>,
        message: String,
    },
    TorrentMetadataReceived(Arc<TorrentView>),
    TorrentSavePathChanged(Arc<TorrentView>),
    TorrentSavingModeChanged(Arc<TorrentView>),
    TorrentStarted(Arc<TorrentView>),
    TorrentStopped(Arc<TorrentView>),
    TorrentTagAdded {
        torrent: Arc<TorrentView>,
        tag: Tag,
    },
    TorrentTagRemoved {
        torrent: Arc<TorrentView>,
        tag: Tag,
    },
    /// The engine sent news about these, or the move of their files began or ended.
    TorrentsUpdated(Arc<[Arc<TorrentView>]>),
    TrackersAdded {
        torrent: Arc<TorrentView>,
        added: Vec<TrackerSpec>,
    },
    TrackersRemoved {
        torrent: Arc<TorrentView>,
        urls: Vec<String>,
    },
    TrackersReset(Arc<TorrentView>),
    /// One tracker answered one announce, or failed to.
    TrackerAnswered {
        torrent: Arc<TorrentView>,
        url: String,
        answer: TrackerAnswer,
    },
    TrackerStatusesUpdated {
        torrent: Arc<TorrentView>,
        updated: Vec<TrackerStatus>,
    },
    /// `index` counts in `TorrentView::files`.
    FileRenamed {
        torrent: Arc<TorrentView>,
        index: usize,
        old_path: Utf8PathBuf,
    },
    FolderRenamed {
        torrent: Arc<TorrentView>,
        rename: FolderRename,
    },
    /// At least one file kept its path.
    FolderRenameFailed {
        torrent: Arc<TorrentView>,
        rename: FolderRename,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackerAnswer {
    Success,
    Warning,
    Error,
}

/// Indexes count in `TorrentView::files`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FolderRename {
    pub old_path: Utf8PathBuf,
    pub new_path: Utf8PathBuf,
    /// The old paths of the files that moved.
    pub renamed: BTreeMap<usize, Utf8PathBuf>,
    pub failed: Vec<usize>,
}

#[cfg(test)]
mod tests {
    use mr_config::Utf8Path;
    use mr_engine::{InfoHashes, TorrentStatus};

    use super::{Inherited, TorrentView};
    use crate::testing::{metadata, torrent};
    use crate::torrent::Torrent;
    use crate::{ShareLimits, ShareLimitsMode, TrackerStatus};

    fn view(change: impl FnOnce(&mut Torrent)) -> TorrentView {
        let mut torrent = torrent();
        torrent.status.save_path = "/files".to_owned();
        change(&mut torrent);
        let share_limits = ShareLimits { mode: ShareLimitsMode::MatchAny, ..torrent.share_limits };
        TorrentView::new(&torrent, Inherited { save_path: "/s".into(), download_path: "".into(), share_limits })
    }

    #[test]
    fn content_paths() {
        // The files of the test torrent are `t/0`, `t/1` and so on.
        let single = view(|_| {});
        assert_eq!((single.root_path().as_str(), single.content_path().as_str()), ("/files/t", "/files/t/0"));
        let folder = view(|torrent| torrent.set_metadata(metadata(&[1, 2])));
        assert_eq!(folder.content_path(), "/files/t");
        let flat = view(|torrent| {
            torrent.set_metadata(metadata(&[1, 2]));
            torrent.files_mut()[0].path = Utf8Path::new("a").into();
        });
        assert_eq!((flat.root_path().as_str(), flat.content_path().as_str()), ("", "/files"));
        let without_metadata = view(|torrent| torrent.metadata = None);
        assert_eq!(without_metadata.location, "");
    }

    #[test]
    fn ratios() {
        for (uploaded, downloaded, done, ratio) in
            [(0, 0, 0, 0.0), (5, 0, 0, f64::INFINITY), (50, 100, 100, 0.5), (50, 0, 100, 0.5), (50, 1, 100, 50.0)]
        {
            let view = view(|torrent| {
                torrent.status = TorrentStatus {
                    all_time_upload: uploaded,
                    all_time_download: downloaded,
                    total_done: done,
                    active_seconds: 2_629_746 * 2,
                    ..TorrentStatus::default()
                };
            });
            assert_eq!((view.ratio(), view.popularity()), (ratio, ratio / 2.0));
        }
    }

    #[test]
    fn a_magnet_link_names_everything_known() {
        let view = view(|torrent| {
            torrent.name = "a b\u{e9}/&".to_owned();
            torrent.hashes = InfoHashes { has_v1: true, has_v2: true, v1: [0x1a; 20], v2: [2; 32] };
            torrent.trackers = [TrackerStatus { url: "http://t/?a=1".to_owned(), ..TrackerStatus::default() }].into();
            torrent.url_seeds = ["http://w/a b".to_owned()].into();
        });
        let expected = format!(
            "magnet:?xt=urn:btih:{}&xt=urn:btmh:1220{}&dn=a%20b%C3%A9%2F%26&xl=16384&tr=http%3A%2F%2Ft%2F%3Fa%3D1&ws=http%3A%2F%2Fw%2Fa%2520b",
            "1a".repeat(20),
            "02".repeat(32)
        );
        assert_eq!(view.magnet_uri(), expected);
        assert_eq!(view.current_tracker(), "http://t/?a=1");
    }
}
