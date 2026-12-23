//! What the trackers of a torrent answered. Ported from upstream's `trackerentrystatus.h` and the
//! function `updateTrackerEntryStatus` of `torrentimpl.cpp`.

use std::collections::HashMap;

use mr_engine::{AnnounceFailure, AnnounceInfo, Endpoint, InfoHashes, TrackerEntry, TrackerSpec};

/// The values are those of the Web API.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TrackerState {
    #[default]
    NotContacted = 1,
    Working = 2,
    NotWorking = 4,
    TrackerError = 5,
    Unreachable = 6,
}

/// The answer of a tracker, to one address of ours or summed up over all of them. -1 means unknown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnnounceStatus {
    pub state: TrackerState,
    pub is_updating: bool,
    pub message: String,
    pub num_peers: i32,
    pub num_seeds: i32,
    pub num_leeches: i32,
    pub num_downloaded: i32,
    /// Seconds since the Unix epoch.
    pub next_announce: i64,
    pub min_announce: i64,
}

impl Default for AnnounceStatus {
    fn default() -> Self {
        Self {
            state: TrackerState::default(),
            is_updating: false,
            message: String::new(),
            num_peers: -1,
            num_seeds: -1,
            num_leeches: -1,
            num_downloaded: -1,
            next_announce: 0,
            min_announce: 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackerEndpoint {
    /// Our address and port.
    pub name: String,
    pub bt_version: u8,
    pub status: AnnounceStatus,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrackerStatus {
    pub url: String,
    pub tier: u8,
    pub status: AnnounceStatus,
    pub endpoints: Vec<TrackerEndpoint>,
}

/// How many peers a tracker returned, by our address and the protocol version. Only the event has it.
pub(crate) type PeerCounts = HashMap<(Endpoint, u8), i32>;

/// Converts the engine's monotonic seconds to Unix seconds.
#[derive(Clone, Copy)]
pub(crate) struct Clocks {
    pub monotonic: i64,
    pub unix: i64,
}

impl Clocks {
    fn to_unix(self, time: i64) -> i64 {
        // libtorrent uses the earliest time for "never".
        if time <= 0 { 0 } else { self.unix + (time - self.monotonic) }
    }
}

impl TrackerStatus {
    pub(crate) fn new(tracker: TrackerSpec) -> Self {
        Self { url: tracker.url, tier: tracker.tier, ..Self::default() }
    }

    pub(crate) fn update(&mut self, entry: &TrackerEntry, hashes: &InfoHashes, replies: &PeerCounts, clocks: Clocks) {
        self.tier = entry.tier;
        let mut endpoints = Vec::new();
        for endpoint in &entry.endpoints {
            let name = endpoint_name(&endpoint.local);
            for (bt_version, is_used, info) in [(1, hashes.has_v1, &endpoint.v1), (2, hashes.has_v2, &endpoint.v2)] {
                if !is_used {
                    continue;
                }
                let known = self.endpoints.iter().find(|known| known.name == name && known.bt_version == bt_version);
                let mut status = known.map(|known| known.status.clone()).unwrap_or_default();
                if let Some(count) = replies.get(&(endpoint.local.clone(), bt_version)) {
                    status.num_peers = *count;
                }
                status.read(info, entry.verified, clocks);
                endpoints.push(TrackerEndpoint { name: name.clone(), bt_version, status });
            }
        }
        self.endpoints = endpoints;
        self.sum_up();
    }

    fn sum_up(&mut self) {
        let total = self.endpoints.len();
        let count = |state| self.endpoints.iter().filter(|endpoint| endpoint.status.state == state).count();
        let is_updating = self.endpoints.iter().any(|endpoint| endpoint.status.is_updating);
        let unreachable = count(TrackerState::Unreachable);
        let previous = self.status.state;
        let state = if total == 0 || is_updating {
            previous
        } else if count(TrackerState::Working) > 0 {
            TrackerState::Working
        } else if count(TrackerState::TrackerError) > 0 {
            TrackerState::TrackerError
        } else if unreachable == total {
            TrackerState::Unreachable
        } else if unreachable + count(TrackerState::NotWorking) == total {
            TrackerState::NotWorking
        } else {
            previous
        };
        let is_updating = if total == 0 { self.status.is_updating } else { is_updating };
        let mut sum = AnnounceStatus { state, is_updating, ..AnnounceStatus::default() };
        for endpoint in self.endpoints.iter().map(|endpoint| &endpoint.status) {
            sum.num_peers = sum.num_peers.max(endpoint.num_peers);
            sum.num_seeds = sum.num_seeds.max(endpoint.num_seeds);
            sum.num_leeches = sum.num_leeches.max(endpoint.num_leeches);
            sum.num_downloaded = sum.num_downloaded.max(endpoint.num_downloaded);
            if endpoint.state != state {
                continue;
            }
            let is_working = state == TrackerState::Working;
            if sum.next_announce == 0 || sum.next_announce > endpoint.next_announce {
                (sum.next_announce, sum.min_announce) = (endpoint.next_announce, endpoint.min_announce);
                if !is_working || !endpoint.message.is_empty() {
                    sum.message.clone_from(&endpoint.message);
                }
            }
            if is_working && sum.message.is_empty() {
                sum.message.clone_from(&endpoint.message);
            }
        }
        self.status = sum;
    }
}

impl AnnounceStatus {
    fn read(&mut self, info: &AnnounceInfo, is_verified: bool, clocks: Clocks) {
        self.num_seeds = info.scrape_complete;
        self.num_leeches = info.scrape_incomplete;
        self.num_downloaded = info.scrape_downloaded;
        self.next_announce = clocks.to_unix(info.next_announce);
        self.min_announce = clocks.to_unix(info.min_announce);
        self.is_updating = info.updating;
        if !info.updating {
            self.state = match info.failure {
                AnnounceFailure::Rejected => TrackerState::TrackerError,
                AnnounceFailure::Skipped => TrackerState::Unreachable,
                AnnounceFailure::None if is_verified => TrackerState::Working,
                AnnounceFailure::None => TrackerState::NotContacted,
                _ => TrackerState::NotWorking,
            };
        }
        self.message.clone_from(if info.message.is_empty() { &info.error.message } else { &info.message });
    }
}

/// As Boost prints it.
pub(crate) fn endpoint_name(endpoint: &Endpoint) -> String {
    if endpoint.address.contains(':') {
        format!("[{}]:{}", endpoint.address, endpoint.port)
    } else {
        format!("{}:{}", endpoint.address, endpoint.port)
    }
}

#[cfg(test)]
mod tests {
    use mr_engine::{
        AnnounceFailure, AnnounceInfo, Endpoint, ErrorInfo, InfoHashes, TrackerEndpoint, TrackerEntry, TrackerSpec,
    };

    use super::{Clocks, PeerCounts, TrackerState, TrackerStatus};

    fn info(failure: AnnounceFailure, message: &str, next_announce: i64) -> AnnounceInfo {
        AnnounceInfo {
            message: message.to_owned(),
            error: ErrorInfo { message: "from the error".to_owned(), ..ErrorInfo::default() },
            failure,
            updating: false,
            next_announce,
            min_announce: next_announce - 10,
            scrape_complete: 3,
            scrape_incomplete: -1,
            scrape_downloaded: 7,
        }
    }

    /// One endpoint per item, all of them for a v1 torrent.
    fn answer(verified: bool, infos: Vec<AnnounceInfo>) -> TrackerEntry {
        let endpoints = infos.into_iter().zip(1..).map(|(info, port)| TrackerEndpoint {
            local: Endpoint { address: "::1".to_owned(), port },
            v2: info.clone(),
            v1: info,
        });
        TrackerEntry { url: "http://a/".to_owned(), tier: 2, verified, endpoints: endpoints.collect() }
    }

    const CLOCKS: Clocks = Clocks { monotonic: 1000, unix: 1_000_000 };

    #[test]
    fn the_state_sums_up_every_address() {
        const NONE: AnnounceFailure = AnnounceFailure::None;
        const OTHER: AnnounceFailure = AnnounceFailure::Other;
        const REJECTED: AnnounceFailure = AnnounceFailure::Rejected;
        const SKIPPED: AnnounceFailure = AnnounceFailure::Skipped;
        use TrackerState::{NotContacted, NotWorking, TrackerError, Unreachable, Working};
        let hashes = InfoHashes { has_v1: true, ..InfoHashes::default() };
        for (verified, failures, expected) in [
            (true, &[NONE, OTHER][..], Working),
            (false, &[NONE, OTHER], NotContacted),
            (true, &[REJECTED, OTHER], TrackerError),
            (true, &[SKIPPED, SKIPPED], Unreachable),
            (true, &[SKIPPED, OTHER], NotWorking),
            (true, &[], NotContacted),
        ] {
            let mut tracker = TrackerStatus::new(TrackerSpec { url: "http://a/".to_owned(), tier: 0 });
            let infos = failures.iter().map(|failure| info(*failure, "", 2000)).collect();
            tracker.update(&answer(verified, infos), &hashes, &PeerCounts::new(), CLOCKS);
            assert_eq!((tracker.status.state, tracker.tier), (expected, 2), "{failures:?}");
            assert_eq!(tracker.endpoints.len(), failures.len());
        }
    }

    #[test]
    fn figures_come_from_the_best_answer() {
        let hashes = InfoHashes { has_v1: true, ..InfoHashes::default() };
        let mut tracker = TrackerStatus::new(TrackerSpec { url: "http://a/".to_owned(), tier: 0 });
        let first = Endpoint { address: "::1".to_owned(), port: 1 };
        let replies = PeerCounts::from([((first, 1), 5)]);
        let both = vec![info(AnnounceFailure::None, "hello", 3000), info(AnnounceFailure::Other, "down", 2000)];
        tracker.update(&answer(true, both), &hashes, &replies, CLOCKS);
        let status = &tracker.status;
        assert_eq!((status.num_peers, status.num_seeds, status.num_leeches, status.num_downloaded), (5, 3, -1, 7));
        assert_eq!((status.next_announce, status.min_announce), (1_002_000, 1_001_990));
        assert_eq!(status.message, "hello");
        assert_eq!(tracker.endpoints[0].name, "[::1]:1");

        // The state and the peers stay while the next announce runs, and an address that is gone goes.
        let mut running = info(AnnounceFailure::None, "", 0);
        running.updating = true;
        tracker.update(&answer(true, vec![running]), &hashes, &PeerCounts::new(), CLOCKS);
        let status = &tracker.status;
        assert_eq!((status.state, status.is_updating, status.num_peers), (TrackerState::Working, true, 5));
        assert_eq!((tracker.endpoints.len(), status.next_announce), (1, 0));
        assert_eq!(status.message, "from the error");
    }
}
