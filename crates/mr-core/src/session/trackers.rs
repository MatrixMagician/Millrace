//! Keeps the tracker list of each torrent in step with the engine.
//! Ported from `SessionImpl::handleTrackerAlert` and `updateTrackerEntryStatuses`.

use std::collections::HashMap;

use mr_engine::{TrackerEntry, TrackerEvent, TrackerSpec, clock_now};

use super::{Job, JobResult, Session, Slot, unix_time};
use crate::tracker::{Clocks, PeerCounts};
use crate::view::{Event, TrackerAnswer};
use crate::{LogKind, TrackerStatus};

/// What events said about the trackers of a torrent, by URL.
type Announced = HashMap<String, PeerCounts>;

/// Events come faster than the engine answers questions, so one question at a time covers all events
/// before it.
#[derive(Default)]
pub(super) struct TrackerUpdate {
    asked: Announced,
    waiting: Announced,
}

impl Session {
    /// Upstream declares signals for the answers but never emits them.
    pub(super) fn tracker_event(&mut self, slot: Slot, event: TrackerEvent, answer: Option<TrackerAnswer>) {
        if let Some(answer) = answer {
            let url = event.url.clone();
            self.emit(slot, |torrent| Event::TrackerAnswered { torrent, url, answer });
        }
        let is_first = !self.tracker_updates.contains_key(&slot);
        let update = self.tracker_updates.entry(slot).or_default();
        let counts = update.waiting.entry(event.url).or_default();
        if answer == Some(TrackerAnswer::Success) {
            counts.insert((event.local, event.protocol_version), event.num_peers);
        }
        if is_first {
            self.ask_trackers(slot);
        }
    }

    fn ask_trackers(&mut self, slot: Slot) {
        let handle = self.torrents.get(&slot).and_then(|torrent| torrent.handle.clone());
        let (Some(handle), Some(update)) = (handle, self.tracker_updates.get_mut(&slot)) else {
            self.tracker_updates.remove(&slot);
            return;
        };
        update.asked = std::mem::take(&mut update.waiting);
        self.jobs.push(Job::Engine(Box::new(move || {
            // The torrent may be gone by now. The empty answer still ends the question.
            Some(JobResult::Trackers { slot, entries: handle.trackers().unwrap_or_default() })
        })));
    }

    pub(super) fn trackers_answered(&mut self, slot: Slot, entries: &[TrackerEntry]) {
        let Some(update) = self.tracker_updates.get_mut(&slot) else { return };
        let mut asked = std::mem::take(&mut update.asked);
        // A warning comes before the reply that it belongs to. The answer may show the tracker as working already, so the
        // number of peers has to come with it.
        for (url, counts) in &mut asked {
            counts.extend(
                update.waiting.get(url).into_iter().flatten().map(|(endpoint, count)| (endpoint.clone(), *count)),
            );
        }
        let has_news = !update.waiting.is_empty();
        if let Some(torrent) = self.torrents.get(&slot).filter(|torrent| !torrent.stopped) {
            let clocks = Clocks { monotonic: clock_now(), unix: unix_time() };
            let mut trackers = torrent.trackers.to_vec();
            let mut updated = Vec::new();
            for entry in entries {
                let known = trackers.iter_mut().find(|tracker| tracker.url == entry.url);
                if let (Some(replies), Some(tracker)) = (asked.get(&entry.url), known) {
                    tracker.update(entry, &torrent.hashes, replies, clocks);
                    updated.push(tracker.clone());
                }
            }
            self.replace_tracker_list(slot, trackers);
            self.emit(slot, |torrent| Event::TrackerStatusesUpdated { torrent, updated });
        }
        if has_news {
            self.ask_trackers(slot);
        } else {
            self.tracker_updates.remove(&slot);
        }
    }

    /// Ported from `TorrentImpl::resetTrackerEntryStatuses` and what its callers emit.
    pub(super) fn reset_trackers(&mut self, slot: Slot) {
        let Some(torrent) = self.torrent_mut(slot) else { return };
        torrent.reset_trackers();
        let updated = torrent.trackers.to_vec();
        self.emit(slot, |torrent| Event::TrackerStatusesUpdated { torrent, updated });
    }

    fn replace_tracker_list(&mut self, slot: Slot, trackers: Vec<TrackerStatus>) {
        if self.torrents.get(&slot).is_some_and(|torrent| *torrent.trackers != trackers[..])
            && let Some(torrent) = self.torrent_mut(slot)
        {
            torrent.trackers = trackers.into();
        }
    }

    /// Ported from `TorrentImpl::addTrackers`.
    pub(super) fn append_trackers(&mut self, slot: Slot, new: &[TrackerSpec]) {
        let Some(torrent) = self.torrents.get(&slot) else { return };
        let mut trackers = torrent.trackers.to_vec();
        let mut added = Vec::new();
        for tracker in new {
            if !tracker.url.is_empty() && trackers.iter().all(|known| known.url != tracker.url) {
                trackers.push(TrackerStatus::new(tracker.clone()));
                added.push(tracker.clone());
            }
        }
        if added.is_empty() {
            return;
        }
        trackers.sort_by_key(|tracker| tracker.tier);
        self.replace_tracker_list(slot, trackers);
        let name = self.torrents[&slot].display_name();
        for tracker in added.clone() {
            let text = format!("Added tracker to torrent. Torrent: \"{name}\". Tracker: \"{}\"", tracker.url);
            self.log.add(LogKind::Normal, text);
            self.tell(slot, move |handle| handle.add_tracker(&tracker));
        }
        self.request_save(slot);
        self.emit(slot, |torrent| Event::TrackersAdded { torrent, added });
    }

    /// Ported from `TorrentImpl::removeTrackers`.
    pub(super) fn drop_trackers(&mut self, slot: Slot, urls: &[String]) {
        let Some(torrent) = self.torrents.get(&slot) else { return };
        let mut trackers = torrent.trackers.to_vec();
        let mut removed = Vec::new();
        for url in urls {
            if let Some(index) = trackers.iter().position(|tracker| tracker.url == *url) {
                removed.push(trackers.remove(index).url);
            }
        }
        if removed.is_empty() {
            return;
        }
        self.hand_over_trackers(slot, &trackers);
        self.replace_tracker_list(slot, trackers);
        self.request_save(slot);
        let name = self.torrents[&slot].display_name();
        for url in &removed {
            let text = format!("Removed tracker from torrent. Torrent: \"{name}\". Tracker: \"{url}\"");
            self.log.add(LogKind::Normal, text);
        }
        self.emit(slot, |torrent| Event::TrackersRemoved { torrent, urls: removed });
    }

    /// Ported from `TorrentImpl::replaceTrackers`.
    pub(super) fn exchange_trackers(&mut self, slot: Slot, new: &[TrackerSpec]) {
        let mut trackers: Vec<TrackerStatus> = Vec::new();
        for tracker in new {
            if !tracker.url.is_empty() && trackers.iter().all(|known| known.url != tracker.url) {
                trackers.push(TrackerStatus::new(tracker.clone()));
            }
        }
        trackers.sort_by_key(|tracker| tracker.tier);
        self.hand_over_trackers(slot, &trackers);
        self.replace_tracker_list(slot, trackers);
        let metadata = self.torrents.get(&slot).and_then(|torrent| torrent.metadata.as_ref());
        if metadata.is_some_and(|metadata| metadata.is_private) {
            // Peers of the old tracker have no business in a private torrent.
            self.tell(slot, |handle| handle.clear_peers());
        }
        self.request_save(slot);
        self.emit(slot, Event::TrackersReset);
    }

    fn hand_over_trackers(&mut self, slot: Slot, trackers: &[TrackerStatus]) {
        let specs: Vec<_> =
            trackers.iter().map(|tracker| TrackerSpec { url: tracker.url.clone(), tier: tracker.tier }).collect();
        self.tell(slot, move |handle| handle.replace_trackers(&specs));
    }
}
