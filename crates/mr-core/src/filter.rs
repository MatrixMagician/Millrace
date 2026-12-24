//! Which torrents a list shows. Ported from upstream's `torrentfilter.cpp`.

use std::collections::BTreeSet;

use url::Url;

use crate::{Tag, TorrentId, TorrentState, TorrentView, TrackerState, TrackerStatus};

/// In the order of upstream's sidebar, which is that of the saved selection too.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StatusFilter {
    #[default]
    All,
    Downloading,
    Seeding,
    Completed,
    Running,
    Stopped,
    Active,
    Inactive,
    Stalled,
    StalledUploading,
    StalledDownloading,
    Checking,
    Moving,
    Errored,
}

impl StatusFilter {
    pub const ALL: [Self; 14] = [
        Self::All,
        Self::Downloading,
        Self::Seeding,
        Self::Completed,
        Self::Running,
        Self::Stopped,
        Self::Active,
        Self::Inactive,
        Self::Stalled,
        Self::StalledUploading,
        Self::StalledDownloading,
        Self::Checking,
        Self::Moving,
        Self::Errored,
    ];

    pub fn matches(self, torrent: &TorrentView) -> bool {
        use TorrentState as S;
        let state = torrent.state;
        let is_seeding = matches!(
            state,
            S::Uploading | S::StalledUploading | S::CheckingUploading | S::QueuedUploading | S::ForcedUploading
        );
        let is_active =
            !torrent.is_stopped && (torrent.status.upload_payload_rate > 0 || torrent.status.download_payload_rate > 0);
        match self {
            Self::All => true,
            Self::Downloading => matches!(
                state,
                S::Downloading
                    | S::DownloadingMetadata
                    | S::ForcedDownloadingMetadata
                    | S::StalledDownloading
                    | S::CheckingDownloading
                    | S::StoppedDownloading
                    | S::QueuedDownloading
                    | S::ForcedDownloading
            ),
            Self::Seeding => is_seeding,
            Self::Completed => is_seeding || state == S::StoppedUploading,
            Self::Running => !torrent.is_stopped,
            Self::Stopped => torrent.is_stopped,
            Self::Active => is_active,
            Self::Inactive => !is_active,
            Self::Stalled => matches!(state, S::StalledUploading | S::StalledDownloading),
            Self::StalledUploading => state == S::StalledUploading,
            Self::StalledDownloading => state == S::StalledDownloading,
            Self::Checking => matches!(state, S::CheckingUploading | S::CheckingDownloading | S::CheckingResumeData),
            Self::Moving => state == S::Moving,
            Self::Errored => matches!(state, S::MissingFiles | S::Error),
        }
    }
}

/// What is wrong with a tracker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnnounceProblem {
    Warning,
    TrackerError,
    OtherError,
}

impl AnnounceProblem {
    pub fn of(tracker: &TrackerStatus) -> Option<Self> {
        match tracker.status.state {
            TrackerState::NotContacted => None,
            TrackerState::Working => {
                let mut working =
                    tracker.endpoints.iter().filter(|endpoint| endpoint.status.state == TrackerState::Working);
                working.any(|endpoint| !endpoint.status.message.is_empty()).then_some(Self::Warning)
            }
            TrackerState::NotWorking | TrackerState::Unreachable => Some(Self::OtherError),
            TrackerState::TrackerError => Some(Self::TrackerError),
        }
    }
}

/// The host in the URL of a tracker, or the whole text if there is none.
pub fn tracker_host(url: &str) -> String {
    let host = Url::parse(url).ok().and_then(|url| url.host_str().map(str::to_owned));
    host.filter(|host| !host.is_empty()).unwrap_or_else(|| url.to_owned())
}

/// `None` accepts any torrent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TorrentFilter {
    pub status: StatusFilter,
    pub ids: Option<BTreeSet<TorrentId>>,
    /// Its subcategories count too. Empty for torrents without a category.
    pub category: Option<String>,
    /// Empty for torrents without tags.
    pub tag: Option<String>,
    pub is_private: Option<bool>,
    /// Empty for torrents without trackers.
    pub tracker_host: Option<String>,
    /// Of the tracker with that host, or of any tracker.
    pub problem: Option<AnnounceProblem>,
}

impl TorrentFilter {
    pub fn matches(&self, torrent: &TorrentView) -> bool {
        let is_private = || torrent.metadata.as_ref().is_some_and(|metadata| metadata.is_private);
        self.status.matches(torrent)
            && self.ids.as_ref().is_none_or(|ids| ids.contains(&torrent.id))
            && self.category.as_ref().is_none_or(|category| belongs_to(&torrent.category, category))
            && self.tag.as_ref().is_none_or(|tag| match tag.as_str() {
                "" => torrent.tags.is_empty(),
                tag => torrent.tags.iter().map(Tag::as_str).any(|known| known == tag),
            })
            && self.is_private.is_none_or(|wanted| wanted == is_private())
            && self.matches_tracker(torrent)
    }

    fn matches_tracker(&self, torrent: &TorrentView) -> bool {
        let has_problem =
            |tracker: &TrackerStatus| self.problem.is_none_or(|problem| AnnounceProblem::of(tracker) == Some(problem));
        match self.tracker_host.as_deref() {
            None => self.problem.is_none() || torrent.trackers.iter().any(has_problem),
            Some("") => torrent.trackers.is_empty() && self.problem.is_none(),
            Some(host) => {
                torrent.trackers.iter().any(|tracker| tracker_host(&tracker.url) == host && has_problem(tracker))
            }
        }
    }
}

/// Whether a torrent of `category` is in `wanted` or below it.
fn belongs_to(category: &str, wanted: &str) -> bool {
    if category.is_empty() {
        return wanted.is_empty();
    }
    category.strip_prefix(wanted).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::{AnnounceProblem, tracker_host};
    use crate::{AnnounceStatus, TrackerEndpoint, TrackerState, TrackerStatus};

    #[test]
    fn hosts() {
        for (url, host) in [
            ("http://tracker.example:80/announce", "tracker.example"),
            ("udp://tracker.example:80", "tracker.example"),
            ("http://[::1]:80/", "[::1]"),
            ("no url", "no url"),
            ("", ""),
        ] {
            assert_eq!(tracker_host(url), host);
        }
    }

    #[test]
    fn problems() {
        let status = |state, message: &str| AnnounceStatus { state, message: message.to_owned(), ..Default::default() };
        let problem = |state, endpoint_state, message| {
            let endpoint =
                TrackerEndpoint { name: String::new(), bt_version: 1, status: status(endpoint_state, message) };
            let tracker = TrackerStatus { status: status(state, ""), endpoints: vec![endpoint], ..Default::default() };
            AnnounceProblem::of(&tracker)
        };
        use TrackerState::*;
        assert_eq!(problem(Working, Working, ""), None);
        assert_eq!(problem(Working, Working, "old client"), Some(AnnounceProblem::Warning));
        assert_eq!(problem(Working, NotWorking, "refused"), None);
        assert_eq!(problem(NotContacted, Working, "old client"), None);
        assert_eq!(problem(NotWorking, NotWorking, ""), Some(AnnounceProblem::OtherError));
        assert_eq!(problem(Unreachable, Unreachable, ""), Some(AnnounceProblem::OtherError));
        assert_eq!(problem(TrackerError, TrackerError, ""), Some(AnnounceProblem::TrackerError));
    }
}
