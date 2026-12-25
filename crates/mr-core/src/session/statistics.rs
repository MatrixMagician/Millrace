//! Figures about the whole session. Ported from `SessionImpl::handleSessionStatsAlert`.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use mr_config::{Profile, SettingsStore, Value, Variant};
use mr_engine::session_metrics;

use super::Session;
use crate::{Log, LogKind, SessionStatus, TrafficRates};

const KEY: &str = "Stats/AllStats";
const DOWNLOADED: &str = "AlltimeDL";
const UPLOADED: &str = "AlltimeUL";
/// Reports that waited together come at almost the same time, which would make any rate huge.
const SHORTEST_INTERVAL: Duration = Duration::from_millis(100);

/// Where each counter is in the engine's list.
struct Metrics(BTreeMap<String, usize>);

impl Metrics {
    fn find() -> Self {
        let index = |metric: mr_engine::Metric| Some((metric.name, usize::try_from(metric.index).ok()?));
        Self(session_metrics().into_iter().filter_map(index).collect())
    }

    fn read(&self, counters: &[i64], name: &str) -> i64 {
        self.0.get(name).and_then(|index| counters.get(*index)).copied().unwrap_or(0)
    }
}

/// Bytes, with the overhead of protocols.
#[derive(Clone, Copy, Default, PartialEq)]
struct Totals {
    download: i64,
    upload: i64,
}

pub(super) struct Statistics {
    metrics: Metrics,
    /// `None` if the file or the totals cannot be read. They are not written then either.
    store: Option<SettingsStore>,
    /// Of all earlier runs.
    before: Totals,
    current: Totals,
    is_dirty: bool,
    saved: Instant,
    /// All bytes so far, and when they were counted.
    traffic: (TrafficRates, Instant),
}

impl Statistics {
    pub fn load(profile: &Profile, log: &Log) -> Self {
        let path = profile.named_settings_path("-data");
        let loaded = SettingsStore::open(path.clone()).map_err(|error| error.to_string());
        let loaded = loaded.and_then(|store| match store.get(KEY, Value::Invalid) {
            Value::Variant(Variant::IntegerHash(totals)) => {
                let total = |name| totals.get(name).copied().unwrap_or(0);
                Ok((Some(store), Totals { download: total(DOWNLOADED), upload: total(UPLOADED) }))
            }
            Value::Invalid => Ok((Some(store), Totals::default())),
            _ => Err("The totals are in an unknown format".to_owned()),
        });
        let (store, before) = loaded.unwrap_or_else(|error| {
            let text = format!("Failed to load the all-time statistics. File: \"{path}\". Error: \"{error}\"");
            log.add(LogKind::Warning, text);
            (None, Totals::default())
        });
        let metrics = Metrics::find();
        let now = Instant::now();
        let traffic = (TrafficRates::default(), now);
        Self { metrics, store, before, current: Totals::default(), is_dirty: false, saved: now, traffic }
    }

    fn all_time(&self) -> Totals {
        Totals {
            download: self.before.download + self.current.download,
            upload: self.before.upload + self.current.upload,
        }
    }

    /// Ported from `SessionImpl::saveStatistics`.
    pub fn save(&mut self, log: &Log) {
        let Some(store) = self.store.as_ref().filter(|_| self.is_dirty) else { return };
        let Totals { download, upload } = self.all_time();
        let totals = [(DOWNLOADED.to_owned(), download), (UPLOADED.to_owned(), upload)];
        store.set(KEY, &Value::Variant(Variant::IntegerHash(totals.into())));
        if let Err(error) = store.save() {
            log.add(LogKind::Warning, format!("Failed to save the all-time statistics. Error: \"{error}\""));
        }
        self.saved = Instant::now();
        self.is_dirty = false;
    }

    fn update(&mut self, status: &mut SessionStatus, counters: &[i64]) {
        let read = |name| self.metrics.read(counters, name);
        status.has_incoming_connections = read("net.has_incoming_connections") != 0;
        status.total_payload_download = read("net.recv_payload_bytes");
        status.total_payload_upload = read("net.sent_payload_bytes");
        status.total_wasted = read("net.recv_redundant_bytes") + read("net.recv_failed_bytes");
        status.dht_nodes = read("dht.dht_nodes");
        status.peers = read("peer.num_peers_connected");
        status.disk_read_queue = read("peer.num_peers_up_disk");
        status.disk_write_queue = read("peer.num_peers_down_disk");
        status.queued_tracker_announces = read("tracker.num_queued_tracker_announces");
        status.used_buffers = read("disk.disk_blocks_in_use");
        status.queued_jobs = read("disk.queued_disk_jobs");
        let jobs = read("disk.num_write_ops") + read("disk.num_read_ops") + read("disk.num_blocks_hashed");
        status.average_job_time = if jobs > 0 { read("disk.disk_job_time") / jobs } else { 0 };
        status.request_latency = read("disk.request_latency");

        let (overhead_download, overhead_upload) =
            (read("net.recv_ip_overhead_bytes"), read("net.sent_ip_overhead_bytes"));
        let download = read("net.recv_bytes") + overhead_download;
        let upload = read("net.sent_bytes") + overhead_upload;
        let traffic = TrafficRates {
            download,
            upload,
            overhead_download,
            overhead_upload,
            dht_download: read("dht.dht_bytes_in"),
            dht_upload: read("dht.dht_bytes_out"),
            tracker_download: read("net.recv_tracker_bytes"),
            tracker_upload: read("net.sent_tracker_bytes"),
        };
        let elapsed = self.traffic.1.elapsed();
        if elapsed >= SHORTEST_INTERVAL {
            status.rates = rates(&self.traffic.0, &traffic, elapsed);
            self.traffic = (traffic, Instant::now());
        }

        let current = Totals { download: self.current.download.max(download), upload: self.current.upload.max(upload) };
        self.is_dirty |= current != self.current;
        self.current = current;
        (status.all_time_download, status.all_time_upload) = (self.all_time().download, self.all_time().upload);
    }
}

fn rates(before: &TrafficRates, now: &TrafficRates, elapsed: Duration) -> TrafficRates {
    let rate = |bytes: fn(&TrafficRates) -> i64| {
        let grown = (bytes(now) - bytes(before)).max(0);
        (grown as f64 / elapsed.as_secs_f64()) as i64
    };
    TrafficRates {
        download: rate(|traffic| traffic.download),
        upload: rate(|traffic| traffic.upload),
        overhead_download: rate(|traffic| traffic.overhead_download),
        overhead_upload: rate(|traffic| traffic.overhead_upload),
        dht_download: rate(|traffic| traffic.dht_download),
        dht_upload: rate(|traffic| traffic.dht_upload),
        tracker_download: rate(|traffic| traffic.tracker_download),
        tracker_upload: rate(|traffic| traffic.tracker_upload),
    }
}

impl Session {
    pub(super) fn statistics_ready(&mut self, counters: &[i64]) {
        let mut status = self.status.clone();
        self.statistics.update(&mut status, counters);
        status.is_listening = self.engine.is_listening();
        let running = self.torrents.values().filter(|torrent| !torrent.stopped);
        let rates = running.map(|t| (t.status.download_payload_rate, t.status.upload_payload_rate));
        (status.payload_download_rate, status.payload_upload_rate) =
            rates.fold((0, 0), |sum, rate| (sum.0 + i64::from(rate.0), sum.1 + i64::from(rate.1)));
        self.set_status(status);

        let interval = self.settings.statistics_interval_minutes().map(|minutes| Duration::from_secs(60 * minutes));
        if interval.is_some_and(|interval| self.statistics.saved.elapsed() >= interval) {
            self.save_statistics();
        }
    }

    pub(super) fn set_status(&mut self, status: SessionStatus) {
        self.view_changed |= status != self.status;
        self.status = status;
    }

    pub(crate) fn save_statistics(&mut self) {
        self.statistics.save(&self.log);
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use mr_engine::AlertBody;

    use crate::testing::Rig;

    #[test]
    fn the_totals_are_saved_when_their_interval_is_over() {
        for (minutes, waited, is_saved) in [(3, 2, false), (3, 4, true), (0, 1000, false)] {
            let mut rig = Rig::new();
            rig.settings.set("BitTorrent/Session/SaveStatisticsInterval", &minutes);
            let start = Instant::now().checked_sub(Duration::from_secs(60 * waited)).unwrap();
            rig.session.statistics.saved = start;
            rig.alert(AlertBody::SessionStats(vec![5; 1000]));
            assert_eq!(!rig.session.statistics.is_dirty, is_saved, "{waited} of {minutes} minutes");
            assert_eq!(rig.session.statistics.saved != start, is_saved);
        }
    }
}
