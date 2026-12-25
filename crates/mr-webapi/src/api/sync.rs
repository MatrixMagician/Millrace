//! `sync/maindata` and `sync/torrentPeers`. Ported from upstream's `synccontroller.cpp`.
//!
//! Upstream notes changes through signals. Here the last view and the current one are compared, and
//! unchanged torrents share their `Arc`.

mod peers;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use mr_core::{CategoryOptions, SessionStatus, SessionView, TorrentId, TorrentView, TrackerState};
use serde_json::{Map, Value};

use super::{Context, Request, Result, SessionState, serialize, unknown_action};

type Object = Map<String, Value>;

/// What the client of one web session has been sent and has confirmed.
#[derive(Default)]
pub struct SyncState {
    /// `None` until the client first asks for it.
    maindata: Option<Maindata>,
    peers: peers::PeerSync,
}

pub async fn run(action: &str, context: &Context, session: &SessionState, request: &Request) -> Result {
    // The number of the last answer that the client has. Anything else counts as none.
    let accepted = request.text("rid").trim().parse().unwrap_or(0);
    match action {
        "maindata" => {
            let mut state = lock(&session.sync);
            let old = state.maindata.as_ref().map(|state| Arc::clone(&state.view));
            // Read under the lock, so that no request compares with a newer view than its own.
            let view = context.config.core.view();
            let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs().cast_signed());
            let answer = state.maindata(view, accepted, now);
            // Often the last one who has it. Freeing thousands of torrents would keep the client waiting.
            tokio::task::spawn_blocking(move || drop(old));
            Ok(Value::Object(answer).into())
        }
        "torrentPeers" => peers::run(context, session, request, accepted).await,
        _ => unknown_action(),
    }
}

fn lock(state: &Mutex<SyncState>) -> MutexGuard<'_, SyncState> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl SyncState {
    fn maindata(&mut self, view: Arc<SessionView>, accepted: i32, now: i64) -> Object {
        let state = self.maindata.get_or_insert_with(|| Maindata::new(Arc::clone(&view), now));
        state.answer(view, accepted, now)
    }
}

/// Numbers cycle between 1 and 1000000.
fn next_id(last: i32) -> i32 {
    last % 1_000_000 + 1
}

struct Maindata {
    /// The view that the last answer was made from.
    view: Arc<SessionView>,
    /// Each torrent as it was last made. Some values follow the clock, so `view` cannot give them again.
    torrents: BTreeMap<TorrentId, Arc<Object>>,
    /// The torrents of each tracker.
    trackers: BTreeMap<String, BTreeSet<TorrentId>>,
    unconfirmed: SyncData,
    last_sent: i32,
    accepted: i32,
}

impl Maindata {
    fn new(view: Arc<SessionView>, now: i64) -> Self {
        let torrents = view.torrents.iter().map(|(id, torrent)| (*id, Arc::new(shown(torrent, now)))).collect();
        let mut trackers: BTreeMap<String, BTreeSet<TorrentId>> = BTreeMap::new();
        for (id, torrent) in &view.torrents {
            for tracker in torrent.trackers.iter() {
                trackers.entry(tracker.url.clone()).or_default().insert(*id);
            }
        }
        Self { view, torrents, trackers, unconfirmed: SyncData::default(), last_sent: 0, accepted: 0 }
    }

    fn answer(&mut self, view: Arc<SessionView>, accepted: i32, now: i64) -> Object {
        let mut full_update = true;
        if accepted > 0 && self.last_sent > 0 {
            if self.last_sent == accepted {
                self.accepted = accepted;
                self.unconfirmed = SyncData::default();
            }
            full_update = self.accepted != accepted;
        }
        self.compare(view, now);
        self.last_sent = next_id(self.last_sent);

        let mut answer = Object::new();
        answer.insert("rid".to_owned(), self.last_sent.into());
        if full_update {
            self.unconfirmed = self.everything();
            answer.insert("full_update".to_owned(), true.into());
        }
        self.unconfirmed.write(&mut answer);
        answer
    }

    /// Adds what differs from the last view to the unconfirmed changes.
    fn compare(&mut self, view: Arc<SessionView>, now: i64) {
        let old = std::mem::replace(&mut self.view, view);
        let new = Arc::clone(&self.view);
        if !Arc::ptr_eq(&old.categories, &new.categories) {
            self.compare_categories(&old, &new);
        }
        if !Arc::ptr_eq(&old.tags, &new.tags) {
            let tags = &mut self.unconfirmed.tags;
            new.tags.difference(&old.tags).for_each(|tag| tags.set(tag.as_str().to_owned(), ()));
            old.tags.difference(&new.tags).for_each(|tag| tags.remove(tag.as_str().to_owned()));
        }
        if !Arc::ptr_eq(&old, &new) {
            self.compare_torrents(&old, &new, now);
        }
        let changes = process_map(
            Some(&server_state(&old.status)),
            &server_state(&new.status),
            Some(&self.unconfirmed.server_state),
        );
        if !changes.is_empty() {
            self.unconfirmed.server_state = changes;
        }
    }

    fn compare_categories(&mut self, old: &SessionView, new: &SessionView) {
        for (name, options) in new.categories.iter() {
            let before = old.categories.get(name);
            if before != Some(options) {
                let before = before.map(|options| category(name, options));
                self.unconfirmed.categories.merge(name.clone(), before.as_ref(), &category(name, options));
            }
        }
        for (name, _) in old.categories.iter().filter(|(name, _)| !new.categories.contains(name)) {
            self.unconfirmed.categories.remove(name.clone());
        }
    }

    fn compare_torrents(&mut self, old: &SessionView, new: &SessionView, now: i64) {
        // Trackers that gained or lost a torrent.
        let mut touched = BTreeSet::new();
        let (removed, changed) = differences(&old.torrents, &new.torrents);
        for (id, torrent) in removed {
            for url in urls(torrent) {
                self.forget_tracker(url, id);
                touched.insert(url);
            }
            self.torrents.remove(id);
            self.unconfirmed.torrents.remove(*id);
        }
        // Qt's invalid value equals a missing key, so upstream leaves a null `private` out of a new torrent.
        let unsent = Object::from_iter([("private".to_owned(), Value::Null)]);
        for (id, before, torrent) in changed {
            let known = before.map(|before| urls(before)).unwrap_or_default();
            let current = urls(torrent);
            for url in known.difference(&current) {
                self.forget_tracker(url, id);
                touched.insert(url);
            }
            for url in current.difference(&known) {
                self.trackers.entry((*url).to_owned()).or_default().insert(*id);
                touched.insert(url);
            }
            let data = shown(torrent, now);
            let previous = self.torrents.get(id).map_or(&unsent, Arc::as_ref);
            self.unconfirmed.torrents.merge(*id, Some(previous), &data);
            self.torrents.insert(*id, Arc::new(data));
        }
        for url in touched {
            match self.trackers.get(url) {
                Some(torrents) => self.unconfirmed.trackers.set(url.to_owned(), torrents.clone()),
                None => self.unconfirmed.trackers.remove(url.to_owned()),
            }
        }
    }

    fn forget_tracker(&mut self, url: &str, id: &TorrentId) {
        let Some(torrents) = self.trackers.get_mut(url) else { return };
        torrents.remove(id);
        if torrents.is_empty() {
            self.trackers.remove(url);
        }
    }

    /// The data of a full update. Torrents are shared, not copied.
    fn everything(&self) -> SyncData {
        let categories = self.view.categories.iter();
        SyncData {
            categories: categories.map(|(name, options)| (name.clone(), Arc::new(category(name, options)))).collect(),
            tags: self.view.tags.iter().map(|tag| (tag.as_str().to_owned(), ())).collect(),
            torrents: self.torrents.iter().map(|(id, data)| (*id, Arc::clone(data))).collect(),
            trackers: self.trackers.iter().map(|(url, torrents)| (url.clone(), torrents.clone())).collect(),
            server_state: server_state(&self.view.status),
        }
    }
}

/// What one answer holds.
#[derive(Default)]
struct SyncData {
    categories: Section<String, Arc<Object>>,
    tags: Section<String, ()>,
    torrents: Section<TorrentId, Arc<Object>>,
    trackers: Section<String, BTreeSet<TorrentId>>,
    server_state: Object,
}

impl SyncData {
    /// Parts without content are left out.
    fn write(&self, answer: &mut Object) {
        let object = |data: &Arc<Object>| Value::Object(data.as_ref().clone());
        self.categories.write(answer, "categories", object);
        if !self.tags.changed.is_empty() {
            answer.insert("tags".to_owned(), self.tags.changed.keys().map(String::as_str).collect());
        }
        self.tags.write_removed(answer, "tags");
        self.torrents.write(answer, "torrents", object);
        self.trackers.write(answer, "trackers", |torrents| torrents.iter().map(ToString::to_string).collect());
        if !self.server_state.is_empty() {
            answer.insert("server_state".to_owned(), Value::Object(self.server_state.clone()));
        }
    }
}

/// Entries that are new or changed, and keys that are gone. No key is in both.
struct Section<K, V> {
    changed: BTreeMap<K, V>,
    removed: BTreeSet<K>,
}

impl<K, V> Default for Section<K, V> {
    fn default() -> Self {
        Self { changed: BTreeMap::new(), removed: BTreeSet::new() }
    }
}

impl<K: Ord, V> FromIterator<(K, V)> for Section<K, V> {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(entries: I) -> Self {
        Self { changed: entries.into_iter().collect(), removed: BTreeSet::new() }
    }
}

impl<K: Ord + ToString, V> Section<K, V> {
    fn set(&mut self, key: K, value: V) {
        self.removed.remove(&key);
        self.changed.insert(key, value);
    }

    fn remove(&mut self, key: K) {
        self.changed.remove(&key);
        self.removed.insert(key);
    }

    fn write(&self, answer: &mut Object, name: &str, entry: impl Fn(&V) -> Value) {
        if !self.changed.is_empty() {
            let entries = self.changed.iter().map(|(key, value)| (key.to_string(), entry(value)));
            answer.insert(name.to_owned(), Value::Object(entries.collect()));
        }
        self.write_removed(answer, name);
    }

    fn write_removed(&self, answer: &mut Object, name: &str) {
        if !self.removed.is_empty() {
            answer.insert(format!("{name}_removed"), self.removed.iter().map(ToString::to_string).collect());
        }
    }
}

impl<K: Ord + ToString> Section<K, Arc<Object>> {
    /// Adds the difference between `previous` and `current` to what the key has unconfirmed.
    fn merge(&mut self, key: K, previous: Option<&Object>, current: &Object) {
        self.removed.remove(&key);
        let changes = process_map(previous, current, self.changed.get(&key).map(Arc::as_ref));
        if !changes.is_empty() {
            self.changed.insert(key, Arc::new(changes));
        }
    }
}

type Views = BTreeMap<TorrentId, Arc<TorrentView>>;
type Entry<'a> = (&'a TorrentId, &'a Arc<TorrentView>);
type Change<'a> = (&'a TorrentId, Option<&'a Arc<TorrentView>>, &'a Arc<TorrentView>);

/// The torrents that are gone, and those that are new or changed with what they were before. Goes through both maps
/// side by side, because looking up each of thousands of torrents takes longer than the rest of an answer.
fn differences<'a>(old: &'a Views, new: &'a Views) -> (Vec<Entry<'a>>, Vec<Change<'a>>) {
    let (mut removed, mut changed) = (Vec::new(), Vec::new());
    let mut old = old.iter().peekable();
    for (id, torrent) in new {
        while let Some(gone) = old.next_if(|(before, _)| *before < id) {
            removed.push(gone);
        }
        let before = old.next_if(|(before, _)| *before == id).map(|(_, before)| before);
        if !before.is_some_and(|before| Arc::ptr_eq(before, torrent)) {
            changed.push((id, before, torrent));
        }
    }
    removed.extend(old);
    (removed, changed)
}

/// The values of `current` that differ from `previous`, and those that are not confirmed yet. A
/// value that changed back is one of the latter.
fn process_map(previous: Option<&Object>, current: &Object, unconfirmed: Option<&Object>) -> Object {
    // Both usually have the same keys in the same order, which saves looking each one up.
    let mut in_order = previous.into_iter().flatten();
    let changed_or_unconfirmed = current.iter().filter_map(|(key, value)| {
        let same_place = in_order.next().filter(|(before, _)| *before == key).map(|(_, value)| value);
        let changed = same_place.or_else(|| previous?.get(key)) != Some(value);
        let value = if changed { Some(value) } else { unconfirmed.and_then(|unconfirmed| unconfirmed.get(key)) };
        value.map(|value| (key.clone(), value.clone()))
    });
    changed_or_unconfirmed.collect()
}

/// A torrent as `maindata` has it: without its ID, with what its trackers said.
fn shown(torrent: &TorrentView, now: i64) -> Object {
    let mut data = serialize::torrent(torrent, now);
    data.remove("hash");
    let trackers = torrent.trackers.iter();
    let has = |state| trackers.clone().any(|tracker| tracker.status.state == state);
    let working = trackers.clone().filter(|tracker| tracker.status.state == TrackerState::Working);
    let has_warning = working
        .flat_map(|tracker| &tracker.endpoints)
        .any(|end| end.status.state == TrackerState::Working && !end.status.message.is_empty());
    data.insert("has_tracker_warning".to_owned(), has_warning.into());
    data.insert("has_tracker_error".to_owned(), has(TrackerState::TrackerError).into());
    let has_other = has(TrackerState::NotWorking) || has(TrackerState::Unreachable);
    data.insert("has_other_announce_error".to_owned(), has_other.into());
    data
}

fn urls(torrent: &TorrentView) -> BTreeSet<&str> {
    torrent.trackers.iter().map(|tracker| tracker.url.as_str()).collect()
}

/// The options as `categories.json` holds them, with the names that the Web API has always used.
fn category(name: &str, options: &CategoryOptions) -> Object {
    let Value::Object(mut category) = options.to_json() else { return Object::new() };
    let save_path = category.remove("save_path").unwrap_or_default();
    category.insert("savePath".to_owned(), save_path);
    category.insert("name".to_owned(), name.into());
    category
}

/// Ported from `getTransferInfo` and what `maindata` adds to it.
fn server_state(status: &SessionStatus) -> Object {
    let (downloaded, uploaded) = (status.all_time_download, status.all_time_upload);
    let global_ratio =
        if downloaded > 0 && uploaded > 0 { two_decimals(uploaded as f64 / downloaded as f64) } else { "-".to_owned() };
    let overload = |queue: i64| {
        if queue > 0 && status.peers > 0 {
            two_decimals(100.0 * queue as f64 / status.peers as f64)
        } else {
            "0".to_owned()
        }
    };
    let connection_status = match (status.is_listening, status.has_incoming_connections) {
        (false, _) => "disconnected",
        (true, true) => "connected",
        (true, false) => "firewalled",
    };
    let fields: Vec<(&str, Value)> = vec![
        ("dl_info_speed", status.payload_download_rate.into()),
        ("dl_info_data", status.total_payload_download.into()),
        ("up_info_speed", status.payload_upload_rate.into()),
        ("up_info_data", status.total_payload_upload.into()),
        ("dl_rate_limit", status.download_limit.into()),
        ("up_rate_limit", status.upload_limit.into()),
        ("alltime_dl", downloaded.into()),
        ("alltime_ul", uploaded.into()),
        ("total_wasted_session", status.total_wasted.into()),
        ("global_ratio", global_ratio.into()),
        ("total_peer_connections", status.peers.into()),
        // The session does not count these. libtorrent 2 leaves reading to the system.
        ("read_cache_hits", "0".into()),
        ("total_buffers_size", (status.used_buffers * 16 * 1024).into()),
        ("write_cache_overload", overload(status.disk_write_queue).into()),
        ("read_cache_overload", overload(status.disk_read_queue).into()),
        ("queued_io_jobs", status.queued_jobs.into()),
        ("average_time_queue", status.average_job_time.into()),
        ("total_queued_size", status.queued_bytes.into()),
        ("request_latency", status.request_latency.into()),
        ("last_external_address_v4", status.external_ipv4.as_str().into()),
        ("last_external_address_v6", status.external_ipv6.as_str().into()),
        ("dht_nodes", status.dht_nodes.into()),
        ("connection_status", connection_status.into()),
        ("queued_tracker_announces", status.queued_tracker_announces.into()),
        ("free_space_on_disk", status.free_disk_space.into()),
        ("queueing", status.is_queueing.into()),
        ("refresh_interval", status.refresh_interval_ms.into()),
        ("session_state", status.is_paused.into()),
        ("use_alt_speed_limits", status.uses_alternative_limits.into()),
    ];
    fields.into_iter().map(|(key, value)| (key.to_owned(), value)).collect()
}

/// `Utils::String::fromDouble` with a precision of 2, which cuts off and does not round.
fn two_decimals(number: f64) -> String {
    format!("{:.2}", (number * 100.0).floor() / 100.0)
}
