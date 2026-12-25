//! What the list of trackers shows. Ported from upstream's `trackerlistmodel.cpp` and `trackerlistitemdelegate.cpp`.

use std::borrow::Cow;
use std::cmp::Ordering;

use mr_core::{AnnounceStatus, TorrentView, TrackerState};
use mr_engine::TorrentFlags;
use mr_net::friendly_duration;

use crate::columns::not_available;
use crate::compare::ignoring_case;
use crate::row_table::Row;
use crate::texts::tr;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Column {
    Url,
    Tier,
    Protocol,
    Status,
    Peers,
    Seeds,
    Leeches,
    TimesDownloaded,
    Message,
    NextAnnounce,
    MinAnnounce,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// DHT, PeX and LSD, by their place in the list.
    Source(u8),
    /// With its tier.
    Tracker(u8),
    /// One of our addresses, with the version of the protocol.
    Endpoint(u8),
}

pub const DHT: Kind = Kind::Source(0);

#[derive(Clone, Debug, PartialEq)]
pub struct TrackerRow {
    pub name: String,
    pub kind: Kind,
    state: Cow<'static, str>,
    /// The announce times are the seconds left.
    status: AnnounceStatus,
}

/// `sources` are the seeds and the other peers from DHT, PeX and LSD, and `is_enabled` whether the session uses these.
pub fn rows(
    torrent: &TorrentView,
    now: i64,
    sources: Option<[(usize, usize); 3]>,
    is_enabled: [bool; 3],
) -> Vec<(TrackerRow, Vec<TrackerRow>)> {
    let is_private = torrent.metadata.as_ref().is_some_and(|metadata| metadata.is_private);
    let flags = TorrentFlags::from_bits_retain(torrent.status.flags);
    let switches = [TorrentFlags::DISABLE_DHT, TorrentFlags::DISABLE_PEX, TorrentFlags::DISABLE_LSD];
    let source = |(place, name): (u8, &str)| {
        let index = usize::from(place);
        let state = if !is_enabled[index] {
            tr("TrackerListModel", "Disabled")
        } else if is_private || flags.contains(switches[index]) {
            tr("TrackerListModel", "Disabled for this torrent")
        } else {
            tr("TrackerListModel", "Working")
        };
        let count = |count: usize| i32::try_from(count).unwrap_or(i32::MAX);
        let (seeds, leeches) = sources.map_or((-1, -1), |sources| (count(sources[index].0), count(sources[index].1)));
        let message =
            if is_private { tr("TrackerListModel", "This torrent is private").into_owned() } else { String::new() };
        let status = AnnounceStatus { message, num_seeds: seeds, num_leeches: leeches, ..AnnounceStatus::default() };
        (TrackerRow { name: format!("** [{name}] **"), kind: Kind::Source(place), state, status }, Vec::new())
    };
    let row = |name: &str, kind, status: &AnnounceStatus| {
        let left = |time: i64| (time - now).max(0);
        let (next_announce, min_announce) = (left(status.next_announce), left(status.min_announce));
        let status = AnnounceStatus { next_announce, min_announce, ..status.clone() };
        TrackerRow { name: name.to_owned(), kind, state: state_text(&status), status }
    };
    let trackers = torrent.trackers.iter().map(|tracker| {
        let endpoint = tracker.endpoints.iter();
        let endpoints =
            endpoint.map(|endpoint| row(&endpoint.name, Kind::Endpoint(endpoint.bt_version), &endpoint.status));
        (row(&tracker.url, Kind::Tracker(tracker.tier), &tracker.status), endpoints.collect())
    });
    [(0, "DHT"), (1, "PeX"), (2, "LSD")].map(source).into_iter().chain(trackers).collect()
}

fn state_text(status: &AnnounceStatus) -> Cow<'static, str> {
    match status.state {
        _ if status.is_updating => tr("TrackerListModel", "Updating..."),
        TrackerState::Working => tr("TrackerListModel", "Working"),
        TrackerState::NotWorking => tr("TrackerListModel", "Not working"),
        TrackerState::TrackerError => tr("TrackerListModel", "Tracker error"),
        TrackerState::Unreachable => tr("TrackerListModel", "Unreachable"),
        TrackerState::NotContacted => tr("TrackerListModel", "Not contacted yet"),
    }
}

fn duration(seconds: i64) -> String {
    if (1..60).contains(&seconds) { format!("{seconds}s") } else { friendly_duration(seconds) }
}

impl TrackerRow {
    fn number(&self, column: Column) -> i64 {
        let status = &self.status;
        match (column, self.kind) {
            (Column::Tier, Kind::Tracker(tier)) => tier.into(),
            (Column::Protocol, Kind::Endpoint(version)) => version.into(),
            (Column::Peers, _) => status.num_peers.into(),
            (Column::Seeds, _) => status.num_seeds.into(),
            (Column::Leeches, _) => status.num_leeches.into(),
            (Column::TimesDownloaded, _) => status.num_downloaded.into(),
            (Column::NextAnnounce, _) => status.next_announce,
            (Column::MinAnnounce, _) => status.min_announce,
            _ => -1,
        }
    }
}

impl Row for TrackerRow {
    type Column = Column;
    const COLUMNS: &'static [Column] = &[
        Column::Url,
        Column::Tier,
        Column::Protocol,
        Column::Status,
        Column::Peers,
        Column::Seeds,
        Column::Leeches,
        Column::TimesDownloaded,
        Column::Message,
        Column::NextAnnounce,
        Column::MinAnnounce,
    ];
    const IS_TREE: bool = true;

    fn title(column: Column) -> Cow<'static, str> {
        match column {
            Column::Url => tr("TrackerListModel", "URL/Announce Endpoint"),
            Column::Tier => tr("TrackerListModel", "Tier"),
            Column::Protocol => tr("TrackerListModel", "BT Protocol"),
            Column::Status => tr("TrackerListModel", "Status"),
            Column::Peers => tr("TrackerListModel", "Peers"),
            Column::Seeds => tr("TrackerListModel", "Seeds"),
            Column::Leeches => tr("TrackerListModel", "Leeches"),
            Column::TimesDownloaded => tr("TrackerListModel", "Times Downloaded"),
            Column::Message => tr("TrackerListModel", "Message"),
            Column::NextAnnounce => tr("TrackerListModel", "Next Announce"),
            Column::MinAnnounce => tr("TrackerListModel", "Min Announce"),
        }
    }

    fn is_number(column: Column) -> bool {
        !matches!(column, Column::Url | Column::Status | Column::Message)
    }

    fn is_shown_at_first(column: Column) -> bool {
        column != Column::Protocol
    }

    fn width(column: Column) -> i32 {
        if column == Column::Url { 300 } else { 100 }
    }

    fn key(&self) -> String {
        match self.kind {
            Kind::Endpoint(version) => format!("{} {version}", self.name),
            _ => self.name.clone(),
        }
    }

    fn text(&self, column: Column, is_open: bool) -> String {
        let number = self.number(column);
        match column {
            Column::Url => self.name.clone(),
            Column::Status => self.state.clone().into_owned(),
            Column::Tier if number < 0 => String::new(),
            Column::Tier => number.to_string(),
            Column::Protocol if number < 0 => String::new(),
            Column::Protocol => format!("v{number}"),
            // The rows below tell more.
            _ if is_open => String::new(),
            Column::Message => self.status.message.clone(),
            Column::NextAnnounce | Column::MinAnnounce => duration(number),
            _ if number < 0 => not_available(),
            _ => number.to_string(),
        }
    }

    fn tooltip(&self, column: Column) -> String {
        self.text(column, false)
    }

    fn compare(&self, other: &Self, column: Column) -> Ordering {
        match column {
            Column::Url => ignoring_case(&self.name, &other.name),
            Column::Status => ignoring_case(&self.state, &other.state),
            Column::Message => ignoring_case(&self.status.message, &other.status.message),
            _ => self.number(column).cmp(&other.number(column)),
        }
    }

    fn place(&self) -> Option<u8> {
        if let Kind::Source(place) = self.kind { Some(place) } else { None }
    }

    fn class(&self) -> Option<&'static str> {
        self.place().map(|_| "dim-label")
    }
}

#[cfg(test)]
mod tests {
    use std::cmp::Ordering;

    use mr_core::{AnnounceStatus, TorrentView, TrackerEndpoint, TrackerState, TrackerStatus};
    use mr_engine::{TorrentFlags, TorrentStatus};

    use super::{Column, rows};
    use crate::row_table::Row;
    use crate::testing::torrent;

    #[test]
    fn a_tracker_looks_as_in_upstream() {
        let status = AnnounceStatus {
            state: TrackerState::TrackerError,
            message: "no".to_owned(),
            num_seeds: 3,
            next_announce: 1059,
            min_announce: 900,
            ..AnnounceStatus::default()
        };
        let endpoint = TrackerEndpoint { name: "10.0.0.1:6881".to_owned(), bt_version: 2, status: status.clone() };
        let tracker =
            TrackerStatus { url: "http://a/".to_owned(), tier: 1, status: status.clone(), endpoints: vec![endpoint] };
        let torrent = TorrentView { trackers: [tracker].into(), ..torrent() };
        let rows = rows(&torrent, 1000, None, [true; 3]);
        let (tracker, below) = &rows[3];
        let texts = |row: &super::TrackerRow, is_open| {
            super::TrackerRow::COLUMNS.iter().map(|column| row.text(*column, is_open)).collect::<Vec<_>>()
        };
        let expected = ["http://a/", "1", "", "Tracker error", "N/A", "3", "N/A", "N/A", "no", "59s", "0"];
        assert_eq!(texts(tracker, false), expected);
        assert_eq!(texts(tracker, true), ["http://a/", "1", "", "Tracker error", "", "", "", "", "", "", ""]);
        assert_eq!(texts(&below[0], false)[..4], ["10.0.0.1:6881", "", "v2", "Tracker error"]);
        assert_eq!(tracker.compare(&below[0], Column::Tier), Ordering::Greater);
    }

    #[test]
    fn sources_tell_why_they_are_off() {
        let status = TorrentStatus { flags: TorrentFlags::DISABLE_PEX.bits(), ..TorrentStatus::default() };
        let torrent = TorrentView { status, ..torrent() };
        let rows = rows(&torrent, 0, Some([(1, 2), (0, 0), (0, 3)]), [true, true, false]);
        let texts = |column| rows.iter().map(|(row, _)| row.text(column, false)).collect::<Vec<_>>();
        assert_eq!(texts(Column::Status), ["Working", "Disabled for this torrent", "Disabled"]);
        assert_eq!(texts(Column::Seeds), ["1", "0", "0"]);
        assert_eq!(texts(Column::Leeches), ["2", "0", "3"]);
        assert_eq!(texts(Column::Peers), ["N/A"; 3]);
    }
}
