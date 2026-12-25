//! The columns of the transfer list. Ported from upstream's `transferlistmodel.cpp` and
//! `transferlistsortmodel.cpp`.

use std::borrow::Cow;
use std::cmp::Ordering;

use mr_core::{MAX_ETA, Tag, TorrentState, TorrentView};
use mr_net::time::short_date;
use mr_net::{friendly_duration, friendly_speed, friendly_unit};

use crate::compare::{known_first, natural};
use crate::texts::{fill, tr, tr_as};

pub const NOT_AVAILABLE: &str = "N/A";

pub fn not_available() -> String {
    tr("TransferListModel", "N/A").into_owned()
}
pub const INFINITY: &str = "∞";

/// In upstream's order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Column {
    QueuePosition,
    Name,
    Size,
    TotalSize,
    Progress,
    Status,
    Seeds,
    Peers,
    DownSpeed,
    UpSpeed,
    Eta,
    Ratio,
    Popularity,
    Category,
    Tags,
    AddedOn,
    CompletedOn,
    Tracker,
    DownLimit,
    UpLimit,
    Downloaded,
    Uploaded,
    SessionDownloaded,
    SessionUploaded,
    Remaining,
    TimeActive,
    SavePath,
    Completed,
    RatioLimit,
    LastSeenComplete,
    LastActivity,
    Availability,
    IncompleteSavePath,
    InfoHashV1,
    InfoHashV2,
    ReannounceIn,
    Private,
    CreatedOn,
}

/// `progress` is from 0 to 1.
pub fn percent(progress: f64) -> String {
    if progress >= 1.0 { "100%".to_owned() } else { format!("{}%", cut(progress * 100.0, 1)) }
}

impl Column {
    pub const ALL: [Self; 38] = [
        Self::QueuePosition,
        Self::Name,
        Self::Size,
        Self::TotalSize,
        Self::Progress,
        Self::Status,
        Self::Seeds,
        Self::Peers,
        Self::DownSpeed,
        Self::UpSpeed,
        Self::Eta,
        Self::Ratio,
        Self::Popularity,
        Self::Category,
        Self::Tags,
        Self::AddedOn,
        Self::CompletedOn,
        Self::Tracker,
        Self::DownLimit,
        Self::UpLimit,
        Self::Downloaded,
        Self::Uploaded,
        Self::SessionDownloaded,
        Self::SessionUploaded,
        Self::Remaining,
        Self::TimeActive,
        Self::SavePath,
        Self::Completed,
        Self::RatioLimit,
        Self::LastSeenComplete,
        Self::LastActivity,
        Self::Availability,
        Self::IncompleteSavePath,
        Self::InfoHashV1,
        Self::InfoHashV2,
        Self::ReannounceIn,
        Self::Private,
        Self::CreatedOn,
    ];

    /// Names the column in the saved layout, so a variant must keep its name.
    pub fn id(self) -> String {
        format!("{self:?}")
    }

    pub fn title(self) -> Cow<'static, str> {
        match self {
            Self::QueuePosition => "#".into(),
            Self::Name => tr_as("TransferListModel", "Name", "i.e: torrent name"),
            Self::Size => tr_as("TransferListModel", "Size", "i.e: torrent size"),
            Self::TotalSize => tr_as("TransferListModel", "Total Size", "i.e. Size including unwanted data"),
            Self::Progress => tr_as("TransferListModel", "Progress", "% Done"),
            Self::Status => tr_as("TransferListModel", "Status", "Torrent status (e.g. downloading, seeding, stopped)"),
            Self::Seeds => tr_as("TransferListModel", "Seeds", "i.e. full sources (often untranslated)"),
            Self::Peers => tr_as("TransferListModel", "Peers", "i.e. partial sources (often untranslated)"),
            Self::DownSpeed => tr_as("TransferListModel", "Down Speed", "i.e: Download speed"),
            Self::UpSpeed => tr_as("TransferListModel", "Up Speed", "i.e: Upload speed"),
            Self::Eta => tr_as("TransferListModel", "ETA", "i.e: Estimated Time of Arrival / Time left"),
            Self::Ratio => tr_as("TransferListModel", "Ratio", "Share ratio"),
            Self::Popularity => tr("TransferListModel", "Popularity"),
            Self::Category => tr("TransferListModel", "Category"),
            Self::Tags => tr("TransferListModel", "Tags"),
            Self::AddedOn => {
                tr_as("TransferListModel", "Added On", "Torrent was added to transfer list on 01/01/2010 08:00")
            }
            Self::CompletedOn => {
                tr_as("TransferListModel", "Completed On", "Torrent was completed on 01/01/2010 08:00")
            }
            Self::Tracker => tr("TransferListModel", "Tracker"),
            Self::DownLimit => tr_as("TransferListModel", "Down Limit", "i.e: Download limit"),
            Self::UpLimit => tr_as("TransferListModel", "Up Limit", "i.e: Upload limit"),
            Self::Downloaded => tr_as("TransferListModel", "Downloaded", "Amount of data downloaded (e.g. in MB)"),
            Self::Uploaded => tr_as("TransferListModel", "Uploaded", "Amount of data uploaded (e.g. in MB)"),
            Self::SessionDownloaded => tr_as(
                "TransferListModel",
                "Session Downloaded",
                "Amount of data downloaded since program open (e.g. in MB)",
            ),
            Self::SessionUploaded => tr_as(
                "TransferListModel",
                "Session Uploaded",
                "Amount of data uploaded since program open (e.g. in MB)",
            ),
            Self::Remaining => tr_as("TransferListModel", "Remaining", "Amount of data left to download (e.g. in MB)"),
            Self::TimeActive => {
                tr_as("TransferListModel", "Time Active", "Time (duration) the torrent is active (not stopped)")
            }
            Self::SavePath => tr_as("TransferListModel", "Save Path", "Torrent save path"),
            Self::Completed => tr_as("TransferListModel", "Completed", "Amount of data completed (e.g. in MB)"),
            Self::RatioLimit => tr_as("TransferListModel", "Ratio Limit", "Upload share ratio limit"),
            Self::LastSeenComplete => tr_as(
                "TransferListModel",
                "Last Seen Complete",
                "Indicates the time when the torrent was last seen complete/whole",
            ),
            Self::LastActivity => {
                tr_as("TransferListModel", "Last Activity", "Time passed since a chunk was downloaded/uploaded")
            }
            Self::Availability => {
                tr_as("TransferListModel", "Availability", "The number of distributed copies of the torrent")
            }
            Self::IncompleteSavePath => {
                tr_as("TransferListModel", "Incomplete Save Path", "Torrent incomplete save path")
            }
            Self::InfoHashV1 => tr_as("TransferListModel", "Info Hash v1", "i.e: torrent info hash v1"),
            Self::InfoHashV2 => tr_as("TransferListModel", "Info Hash v2", "i.e: torrent info hash v2"),
            Self::ReannounceIn => {
                tr_as("TransferListModel", "Reannounce In", "Indicates the time until next trackers reannounce")
            }
            Self::Private => tr_as("TransferListModel", "Private", "Flags private torrents"),
            Self::CreatedOn => {
                tr_as("TransferListModel", "Created On", "Torrent was initially created on 01/01/2010 08:00")
            }
        }
    }

    /// Whether a new profile shows the column.
    pub fn is_shown_at_first(self) -> bool {
        matches!(
            self,
            Self::QueuePosition
                | Self::Name
                | Self::Size
                | Self::Progress
                | Self::Status
                | Self::Seeds
                | Self::Peers
                | Self::DownSpeed
                | Self::UpSpeed
                | Self::Eta
                | Self::Ratio
                | Self::Category
                | Self::Tags
                | Self::Availability
        )
    }

    /// Numbers stand on the right.
    pub fn is_number(self) -> bool {
        !matches!(
            self,
            Self::Name
                | Self::Progress
                | Self::Status
                | Self::Category
                | Self::Tags
                | Self::AddedOn
                | Self::CompletedOn
                | Self::Tracker
                | Self::TimeActive
                | Self::SavePath
                | Self::LastSeenComplete
                | Self::IncompleteSavePath
                | Self::InfoHashV1
                | Self::InfoHashV2
                | Self::Private
                | Self::CreatedOn
        )
    }

    pub fn text(self, torrent: &TorrentView) -> String {
        let status = &torrent.status;
        match self {
            Self::QueuePosition if status.queue_position < 0 => "*".to_owned(),
            Self::QueuePosition => (status.queue_position + 1).to_string(),
            Self::Name => torrent.name.clone(),
            Self::Progress => percent(torrent.progress),
            Self::Status => status_text(torrent),
            Self::Seeds => format!("{} ({})", status.num_seeds, total_seeds(torrent)),
            Self::Peers => format!("{} ({})", status.num_peers - status.num_seeds, total_leechers(torrent)),
            Self::DownSpeed => speed(status.download_payload_rate),
            Self::UpSpeed => speed(status.upload_payload_rate),
            Self::Eta if torrent.eta >= MAX_ETA => INFINITY.to_owned(),
            Self::Eta => friendly_duration(torrent.eta),
            Self::Ratio => ratio(torrent.ratio()),
            Self::Popularity => ratio(torrent.popularity()),
            Self::RatioLimit => ratio(torrent.effective_share_limits.ratio),
            Self::Category => torrent.category.clone(),
            Self::Tags => torrent.tags.iter().map(Tag::as_str).collect::<Vec<_>>().join(", "),
            Self::AddedOn | Self::CompletedOn | Self::LastSeenComplete | Self::CreatedOn => date(self.time(torrent)),
            Self::Tracker => torrent.current_tracker().to_owned(),
            Self::DownLimit => limit(torrent.download_limit),
            Self::UpLimit => limit(torrent.upload_limit),
            Self::TimeActive if status.finished_seconds <= 0 => friendly_duration(status.active_seconds),
            Self::TimeActive => fill(
                &tr_as("TransferListModel", "%1 (seeded for %2)", "e.g. 4m39s (seeded for 3m10s)"),
                &[&friendly_duration(status.active_seconds), &friendly_duration(status.finished_seconds)],
            ),
            Self::SavePath => torrent.save_path.to_string(),
            Self::IncompleteSavePath => torrent.download_path.to_string(),
            Self::LastActivity => match torrent.seconds_since_activity() {
                // `< 1m` and not `0`.
                Some(seconds) => fill(
                    &tr_as("TransferListModel", "%1 ago", "e.g.: 1h 20m ago"),
                    &[&friendly_duration(seconds.max(1))],
                ),
                None => friendly_duration(-1),
            },
            Self::Availability if status.distributed_copies < 0.0 => not_available(),
            Self::Availability => cut(f64::from(status.distributed_copies), 3),
            Self::InfoHashV1 => hash(torrent.hashes.has_v1, &torrent.hashes.v1),
            Self::InfoHashV2 => hash(torrent.hashes.has_v2, &torrent.hashes.v2),
            Self::ReannounceIn => friendly_duration(status.next_announce_seconds),
            Self::Private => match torrent.metadata.as_deref() {
                Some(metadata) if metadata.is_private => tr("TransferListModel", "Yes").into_owned(),
                Some(_) => tr("TransferListModel", "No").into_owned(),
                None => not_available(),
            },
            Self::Size
            | Self::TotalSize
            | Self::Downloaded
            | Self::Uploaded
            | Self::SessionDownloaded
            | Self::SessionUploaded
            | Self::Remaining
            | Self::Completed => friendly_unit(self.bytes(torrent).try_into().ok()),
        }
    }

    /// Whether the value is one that the user can hide. Ported from `TransferListModel::displayValue`.
    pub fn is_empty_value(self, torrent: &TorrentView) -> bool {
        let status = &torrent.status;
        match self {
            Self::Seeds => status.num_seeds == 0 && total_seeds(torrent) == 0,
            Self::Peers => status.num_peers == status.num_seeds && total_leechers(torrent) == 0,
            Self::DownSpeed => status.download_payload_rate == 0,
            Self::UpSpeed => status.upload_payload_rate == 0,
            Self::Eta => torrent.eta >= MAX_ETA,
            Self::Ratio => torrent.ratio() <= 0.0,
            Self::Popularity => torrent.popularity() <= 0.0,
            Self::RatioLimit => torrent.effective_share_limits.ratio <= 0.0,
            Self::DownLimit => torrent.download_limit <= 0,
            Self::UpLimit => torrent.upload_limit <= 0,
            Self::TimeActive => status.finished_seconds <= 0 && status.active_seconds == 0,
            Self::LastActivity => {
                torrent.seconds_since_activity().is_none_or(|seconds| !(0..MAX_ETA).contains(&seconds))
            }
            Self::Availability => status.distributed_copies == 0.0,
            Self::InfoHashV1 => !torrent.hashes.has_v1,
            Self::InfoHashV2 => !torrent.hashes.has_v2,
            Self::ReannounceIn => status.next_announce_seconds == 0,
            Self::Private => !torrent.metadata.as_deref().is_some_and(|metadata| metadata.is_private),
            Self::Size
            | Self::TotalSize
            | Self::Downloaded
            | Self::Uploaded
            | Self::SessionDownloaded
            | Self::SessionUploaded
            | Self::Remaining
            | Self::Completed => self.bytes(torrent) == 0,
            Self::QueuePosition
            | Self::Name
            | Self::Progress
            | Self::Status
            | Self::Category
            | Self::Tags
            | Self::AddedOn
            | Self::CompletedOn
            | Self::Tracker
            | Self::SavePath
            | Self::LastSeenComplete
            | Self::IncompleteSavePath
            | Self::CreatedOn => false,
        }
    }

    pub fn compare(self, left: &TorrentView, right: &TorrentView) -> Ordering {
        let numbers = |value: fn(&TorrentView) -> i64| known_first(value(left), value(right));
        let fractions = |value: fn(&TorrentView) -> f64| known_first(value(left), value(right));
        match self {
            Self::Name => natural(&left.name, &right.name),
            Self::Category => natural(&left.category, &right.category),
            Self::SavePath => natural(left.save_path.as_str(), right.save_path.as_str()),
            Self::IncompleteSavePath => natural(left.download_path.as_str(), right.download_path.as_str()),
            Self::Tracker => natural(left.current_tracker(), right.current_tracker()),
            Self::Tags => {
                let pairs = left.tags.iter().zip(&right.tags);
                let first =
                    pairs.map(|(left, right)| natural(left.as_str(), right.as_str())).find(|order| order.is_ne());
                first.unwrap_or_else(|| left.tags.len().cmp(&right.tags.len()))
            }
            Self::InfoHashV1 => left.hashes.v1.cmp(&right.hashes.v1),
            Self::InfoHashV2 => left.hashes.v2.cmp(&right.hashes.v2),
            Self::Status => (left.state as i32).cmp(&(right.state as i32)),
            Self::Seeds => {
                let key = |torrent: &TorrentView| (torrent.status.num_seeds, total_seeds(torrent));
                key(left).cmp(&key(right))
            }
            Self::Peers => {
                let key = |torrent: &TorrentView| {
                    (torrent.status.num_peers - torrent.status.num_seeds, total_leechers(torrent))
                };
                key(left).cmp(&key(right))
            }
            Self::Private => {
                let key = |torrent: &TorrentView| torrent.metadata.as_deref().map(|metadata| metadata.is_private);
                match (key(left), key(right)) {
                    (Some(left), Some(right)) => left.cmp(&right),
                    (left, right) => right.is_some().cmp(&left.is_some()),
                }
            }
            Self::AddedOn | Self::CompletedOn | Self::LastSeenComplete | Self::CreatedOn => {
                let key = |torrent| Some(self.time(torrent)).filter(|time| *time > 0).unwrap_or(-1);
                known_first(key(left), key(right))
            }
            Self::Progress => fractions(|torrent| torrent.progress),
            Self::Ratio => fractions(TorrentView::ratio),
            Self::Popularity => fractions(TorrentView::popularity),
            Self::RatioLimit => fractions(|torrent| torrent.effective_share_limits.ratio),
            Self::Availability => fractions(|torrent| torrent.status.distributed_copies.into()),
            Self::QueuePosition => numbers(|torrent| torrent.status.queue_position.into()),
            Self::DownSpeed => numbers(|torrent| torrent.status.download_payload_rate.into()),
            Self::UpSpeed => numbers(|torrent| torrent.status.upload_payload_rate.into()),
            Self::DownLimit => numbers(|torrent| torrent.download_limit.into()),
            Self::UpLimit => numbers(|torrent| torrent.upload_limit.into()),
            Self::Eta => numbers(|torrent| torrent.eta),
            Self::TimeActive => numbers(|torrent| torrent.status.active_seconds),
            Self::LastActivity => numbers(|torrent| torrent.seconds_since_activity().unwrap_or(-1)),
            Self::ReannounceIn => numbers(|torrent| torrent.status.next_announce_seconds),
            Self::Size
            | Self::TotalSize
            | Self::Downloaded
            | Self::Uploaded
            | Self::SessionDownloaded
            | Self::SessionUploaded
            | Self::Remaining
            | Self::Completed => known_first(self.bytes(left), self.bytes(right)),
        }
    }

    /// The value of a column that shows an amount of data, and -1 if it is unknown.
    fn bytes(self, torrent: &TorrentView) -> i64 {
        let status = &torrent.status;
        match self {
            Self::Size => status.total_wanted,
            Self::TotalSize => torrent.metadata.as_deref().map_or(-1, |metadata| metadata.total_size),
            Self::Downloaded => status.all_time_download,
            Self::Uploaded => status.all_time_upload,
            Self::SessionDownloaded => status.total_payload_download,
            Self::SessionUploaded => status.total_payload_upload,
            Self::Remaining => status.total_wanted - status.total_wanted_done,
            Self::Completed => status.total_wanted_done,
            _ => -1,
        }
    }

    /// The value of a column that shows a date, and 0 if it is unknown.
    fn time(self, torrent: &TorrentView) -> i64 {
        match self {
            Self::AddedOn => torrent.status.added_time,
            Self::CompletedOn => torrent.status.completed_time,
            Self::LastSeenComplete => torrent.status.last_seen_complete_time,
            Self::CreatedOn => torrent.creation_date,
            _ => 0,
        }
    }
}

/// Further decimals are cut off, as in upstream.
pub fn cut(value: f64, decimals: usize) -> String {
    let scale = 10_f64.powi(i32::try_from(decimals).unwrap_or_default());
    format!("{:.decimals$}", (value * scale).floor() / scale)
}

pub fn speed(rate: i32) -> String {
    friendly_speed(rate.try_into().ok())
}

pub fn limit(rate: i32) -> String {
    if rate > 0 { speed(rate) } else { INFINITY.to_owned() }
}

pub fn ratio(value: f64) -> String {
    if value as i32 == -1 || value == f64::INFINITY { INFINITY.to_owned() } else { cut(value, 2) }
}

pub fn hash(is_known: bool, hash: &[u8]) -> String {
    if is_known { hash.iter().map(|byte| format!("{byte:02x}")).collect() } else { not_available() }
}

/// Empty if the time is unknown.
pub fn date(seconds: i64) -> String {
    if seconds > 0 { short_date(seconds) } else { String::new() }
}

pub fn total_seeds(torrent: &TorrentView) -> i32 {
    let status = &torrent.status;
    if status.num_complete > -1 { status.num_complete } else { status.list_seeds }
}

pub fn total_leechers(torrent: &TorrentView) -> i32 {
    let status = &torrent.status;
    if status.num_incomplete > -1 { status.num_incomplete } else { status.list_peers - status.list_seeds }
}

fn status_text(torrent: &TorrentView) -> String {
    let text = match torrent.state {
        TorrentState::Downloading => tr("TransferListModel", "Downloading"),
        TorrentState::StalledDownloading => {
            tr_as("TransferListModel", "Stalled", "Torrent is waiting for download to begin")
        }
        TorrentState::DownloadingMetadata => {
            tr_as("TransferListModel", "Downloading metadata", "Used when loading a magnet link")
        }
        TorrentState::ForcedDownloadingMetadata => tr_as(
            "TransferListModel",
            "[F] Downloading metadata",
            "Used when forced to load a magnet link. You probably shouldn't translate the F.",
        ),
        TorrentState::ForcedDownloading => tr_as(
            "TransferListModel",
            "[F] Downloading",
            "Used when the torrent is forced started. You probably shouldn't translate the F.",
        ),
        TorrentState::Uploading | TorrentState::StalledUploading => {
            tr_as("TransferListModel", "Seeding", "Torrent is complete and in upload-only mode")
        }
        TorrentState::ForcedUploading => tr_as(
            "TransferListModel",
            "[F] Seeding",
            "Used when the torrent is forced started. You probably shouldn't translate the F.",
        ),
        TorrentState::QueuedDownloading | TorrentState::QueuedUploading => {
            tr_as("TransferListModel", "Queued", "Torrent is queued")
        }
        TorrentState::CheckingDownloading | TorrentState::CheckingUploading => {
            tr_as("TransferListModel", "Checking", "Torrent local data is being checked")
        }
        TorrentState::CheckingResumeData => tr_as(
            "TransferListModel",
            "Checking resume data",
            "Used when loading the torrents from disk after qbt is launched. It checks the correctness of the .fastresume file. Normally it is completed in a fraction of a second, unless loading many many torrents.",
        ),
        TorrentState::StoppedDownloading => tr("TransferListModel", "Stopped"),
        TorrentState::StoppedUploading => tr("TransferListModel", "Completed"),
        TorrentState::Moving => tr_as("TransferListModel", "Moving", "Torrent local data are being moved/relocated"),
        TorrentState::MissingFiles => tr("TransferListModel", "Missing Files"),
        TorrentState::Error => {
            let title = tr_as("TransferListModel", "Errored", "Torrent status, the torrent has an error");
            return format!("{title}: {}", torrent.error.as_deref().unwrap_or_default());
        }
    };
    text.into_owned()
}

#[cfg(test)]
mod tests {
    use std::cmp::Ordering::{Equal, Greater, Less};
    use std::sync::Arc;

    use mr_core::{MAX_ETA, TorrentState, TorrentView};
    use mr_engine::{InfoHashes, Metadata};

    use super::Column;
    use crate::testing::torrent;

    fn text(column: Column, change: impl FnOnce(&mut TorrentView)) -> String {
        let mut torrent = torrent();
        change(&mut torrent);
        column.text(&torrent).replace('\u{a0}', " ")
    }

    /// The expected texts follow from `TransferListModel::displayValue`.
    #[test]
    fn texts() {
        use Column as C;
        type Change = fn(&mut TorrentView);
        let rows: &[(Column, Change, &str)] = &[
            (C::QueuePosition, |t| t.status.queue_position = 0, "1"),
            (C::QueuePosition, |t| t.status.queue_position = -1, "*"),
            (C::Progress, |t| t.progress = 0.99999, "99.9%"),
            (C::Progress, |t| t.progress = 1.0, "100%"),
            (C::Status, |t| t.state = TorrentState::StoppedUploading, "Completed"),
            (C::Status, |t| (t.state, t.error) = (TorrentState::Error, Some("disk".to_owned())), "Errored: disk"),
            (C::Seeds, |t| (t.status.num_seeds, t.status.num_complete, t.status.list_seeds) = (1, -1, 7), "1 (7)"),
            (C::Seeds, |t| (t.status.num_seeds, t.status.num_complete, t.status.list_seeds) = (1, 5, 7), "1 (5)"),
            (C::Peers, |t| (t.status.num_peers, t.status.num_seeds, t.status.num_incomplete) = (5, 2, 9), "3 (9)"),
            (C::DownSpeed, |t| t.status.download_payload_rate = 1536, "1.5 KiB/s"),
            (C::Eta, |t| t.eta = MAX_ETA, "∞"),
            (C::Eta, |t| t.eta = 3660, "1h 1m"),
            (C::Ratio, |t| (t.status.all_time_upload, t.status.all_time_download) = (5, 0), "∞"),
            (C::Ratio, |t| (t.status.all_time_upload, t.status.all_time_download) = (199, 100), "1.99"),
            (C::RatioLimit, |t| t.effective_share_limits.ratio = -1.0, "∞"),
            (C::DownLimit, |t| t.download_limit = 0, "∞"),
            (C::UpLimit, |t| t.upload_limit = 1024, "1.0 KiB/s"),
            (C::TimeActive, |t| t.status.active_seconds = 60, "1m"),
            (C::TimeActive, |t| (t.status.active_seconds, t.status.finished_seconds) = (120, 60), "2m (seeded for 1m)"),
            (C::LastActivity, |_| (), "∞"),
            (C::Availability, |t| t.status.distributed_copies = -1.0, "N/A"),
            (C::Availability, |t| t.status.distributed_copies = 1.5, "1.500"),
            (C::InfoHashV2, |_| (), "N/A"),
            (C::Private, |_| (), "N/A"),
            (C::TotalSize, |_| (), "Unknown"),
            (C::Remaining, |t| (t.status.total_wanted, t.status.total_wanted_done) = (3072, 1024), "2.0 KiB"),
            (C::CompletedOn, |t| t.status.completed_time = 0, ""),
        ];
        for (column, change, expected) in rows {
            assert_eq!(text(*column, change), *expected, "{column:?}");
        }
    }

    /// Every value is another, so that no column can show that of its neighbour.
    #[test]
    fn a_torrent_with_every_value() {
        use Column as C;
        let mut torrent = torrent();
        torrent.metadata = Some(Arc::new(Metadata {
            name: "t".to_owned(),
            info_hashes: InfoHashes::default(),
            total_size: 9 << 10,
            piece_length: 1 << 14,
            num_pieces: 1,
            is_private: true,
            files: Vec::new(),
        }));
        torrent.category = "films/old".to_owned();
        torrent.tags.extend(["b", "a"].into_iter().filter_map(mr_core::Tag::new));
        torrent.save_path = "/saved".into();
        torrent.download_path = "/incomplete".into();
        (torrent.hashes.has_v2, torrent.hashes.v2) = (true, [0xab; 32]);
        // Days apart, so that they differ in every time zone.
        let day = |number: i64| 1_600_000_000 + number * 86_400;
        torrent.creation_date = day(1);
        let status = &mut torrent.status;
        (status.added_time, status.completed_time, status.last_seen_complete_time) = (day(2), day(3), day(4));
        (status.total_wanted, status.total_wanted_done) = (8 << 10, 3 << 10);
        (status.all_time_download, status.all_time_upload) = (2 << 10, 4 << 10);
        (status.total_payload_download, status.total_payload_upload) = (6 << 10, 7 << 10);
        status.upload_payload_rate = 10 << 10;
        // Two months of activity with a ratio of 2.
        status.active_seconds = 2 * 2_629_746;
        status.next_announce_seconds = 120;
        status.current_tracker = "http://second/".to_owned();
        let text = |column: Column| column.text(&torrent).replace('\u{a0}', " ");
        let expected = [
            (C::Size, "8.0 KiB"),
            (C::TotalSize, "9.0 KiB"),
            (C::Completed, "3.0 KiB"),
            (C::Remaining, "5.0 KiB"),
            (C::Downloaded, "2.0 KiB"),
            (C::Uploaded, "4.0 KiB"),
            (C::SessionDownloaded, "6.0 KiB"),
            (C::SessionUploaded, "7.0 KiB"),
            (C::UpSpeed, "10.0 KiB/s"),
            (C::Ratio, "2.00"),
            (C::Popularity, "1.00"),
            (C::Category, "films/old"),
            (C::Tags, "a, b"),
            (C::Tracker, "http://second/"),
            (C::SavePath, "/saved"),
            (C::IncompleteSavePath, "/incomplete"),
            (C::ReannounceIn, "2m"),
            (C::Private, "Yes"),
        ];
        for (column, expected) in expected {
            assert_eq!(text(column), expected, "{column:?}");
        }
        assert_eq!((text(C::InfoHashV1), text(C::InfoHashV2)), ("01".repeat(20), "ab".repeat(32)));
        let dates = [(C::CreatedOn, 1), (C::AddedOn, 2), (C::CompletedOn, 3), (C::LastSeenComplete, 4)];
        for (column, number) in dates {
            assert_eq!(column.text(&torrent), super::short_date(day(number)), "{column:?}");
        }
        let texts: std::collections::BTreeSet<_> = dates.iter().map(|(column, _)| column.text(&torrent)).collect();
        assert_eq!(texts.len(), 4);
        // The latest transfer counts. The clock starts with the system, which is older than this.
        torrent.status.last_download = 1;
        assert!(C::LastActivity.text(&torrent).ends_with(" ago"));
    }

    #[test]
    fn values_that_can_be_hidden() {
        use Column as C;
        type Change = fn(&mut TorrentView);
        let rows: &[(Column, Change, bool)] = &[
            (C::Name, |t| t.name.clear(), false),
            (C::Progress, |_| (), false),
            (C::Seeds, |t| (t.status.num_complete, t.status.list_seeds) = (-1, 0), true),
            (C::Seeds, |t| t.status.num_complete = 5, false),
            (C::Eta, |t| t.eta = MAX_ETA, true),
            (C::Eta, |t| t.eta = 0, false),
            (C::Ratio, |t| (t.status.all_time_upload, t.status.all_time_download) = (5, 0), false),
            (C::RatioLimit, |t| t.effective_share_limits.ratio = -1.0, true),
            (C::DownLimit, |_| (), true),
            (C::LastActivity, |_| (), true),
            (C::Availability, |t| t.status.distributed_copies = -1.0, false),
            (C::Availability, |t| t.status.distributed_copies = 0.0, true),
            (C::TotalSize, |_| (), false),
            (C::Size, |t| t.status.total_wanted = 0, true),
            (C::InfoHashV1, |_| (), false),
            (C::InfoHashV2, |_| (), true),
            (C::Private, |_| (), true),
            (C::TimeActive, |t| (t.status.active_seconds, t.status.finished_seconds) = (0, 60), false),
        ];
        for (index, (column, change, expected)) in rows.iter().enumerate() {
            let mut torrent = torrent();
            change(&mut torrent);
            assert_eq!(column.is_empty_value(&torrent), *expected, "{index}: {column:?}");
        }
    }

    #[test]
    fn order() {
        let compare = |column: Column, left: fn(&mut TorrentView), right: fn(&mut TorrentView)| {
            let (mut a, mut b) = (torrent(), torrent());
            left(&mut a);
            right(&mut b);
            column.compare(&a, &b)
        };
        assert_eq!(compare(Column::Name, |t| t.name = "a10".into(), |t| t.name = "A9".into()), Greater);
        // Unknown values come after known ones.
        assert_eq!(compare(Column::QueuePosition, |t| t.status.queue_position = -1, |_| ()), Greater);
        assert_eq!(compare(Column::AddedOn, |t| t.status.added_time = 0, |t| t.status.added_time = 5), Greater);
        // The total decides between equal numbers of connected seeds.
        assert_eq!(compare(Column::Seeds, |t| t.status.num_complete = 1, |t| t.status.num_complete = 2), Less);
        assert_eq!(compare(Column::Tags, |_| (), |t| t.tags.extend(mr_core::Tag::new("x"))), Less);
        let torrent = Arc::new(torrent());
        for column in Column::ALL {
            assert_eq!(column.compare(&torrent, &torrent), Equal, "{column:?}");
        }
    }
}
