//! A torrent as `torrents/info` and `sync/maindata` show it. Ported from upstream's
//! `serialize_torrent.cpp` and the getters of `torrentimpl.cpp` behind it.

use mr_core::{Tag, TorrentView};
use mr_engine::TorrentFlags;
use serde_json::{Map, Value};

/// `now` is in seconds since the Unix epoch.
pub fn torrent(torrent: &TorrentView, now: i64) -> Map<String, Value> {
    let status = &torrent.status;
    let metadata = torrent.metadata.as_deref();
    let flags = TorrentFlags::from_bits_retain(status.flags);
    let hashes = &torrent.hashes;
    let (limits, effective) = (&torrent.share_limits, &torrent.effective_share_limits);
    // Upstream suppresses the speed of a stopped torrent.
    let speed = |rate: i32| if torrent.is_stopped { 0 } else { rate };
    let time = |seconds: i64| if seconds > 0 { seconds } else { -1 };
    let ratio = torrent.ratio();
    let last_activity = torrent.seconds_since_activity().map_or(status.added_time, |since| now - since);
    let seeds = if status.num_complete > -1 { status.num_complete } else { status.list_seeds };
    let leechers =
        if status.num_incomplete > -1 { status.num_incomplete } else { status.list_peers - status.list_seeds };
    let tags: Vec<&str> = torrent.tags.iter().map(Tag::as_str).collect();

    let fields: Vec<(&str, Value)> = vec![
        ("hash", torrent.id.to_string().into()),
        ("infohash_v1", if hashes.has_v1 { hex(&hashes.v1) } else { String::new() }.into()),
        ("infohash_v2", if hashes.has_v2 { hex(&hashes.v2) } else { String::new() }.into()),
        ("name", torrent.name.as_str().into()),
        ("has_metadata", metadata.is_some().into()),
        ("created_by", torrent.creator.as_str().into()),
        ("creation_date", time(torrent.creation_date).into()),
        ("private", metadata.map(|metadata| metadata.is_private).into()),
        ("total_size", metadata.map_or(-1, |metadata| metadata.total_size).into()),
        ("pieces_num", metadata.map_or(-1, |metadata| metadata.num_pieces).into()),
        ("piece_size", metadata.map_or(-1, |metadata| metadata.piece_length).into()),
        ("magnet_uri", torrent.magnet_uri().into()),
        ("size", status.total_wanted.into()),
        ("progress", torrent.progress.into()),
        ("total_wasted", (status.total_failed_bytes + status.total_redundant_bytes).into()),
        ("pieces_have", status.num_pieces.into()),
        ("dlspeed", speed(status.download_payload_rate).into()),
        ("upspeed", speed(status.upload_payload_rate).into()),
        ("priority", if status.queue_position < 0 { 0 } else { status.queue_position + 1 }.into()),
        ("num_seeds", status.num_seeds.into()),
        ("num_complete", seeds.into()),
        ("num_leechs", (status.num_peers - status.num_seeds).into()),
        ("num_incomplete", leechers.into()),
        ("state", torrent.state.as_str().into()),
        ("eta", torrent.eta.into()),
        ("seq_dl", flags.contains(TorrentFlags::SEQUENTIAL_DOWNLOAD).into()),
        ("f_l_piece_prio", torrent.has_first_last_piece_priority.into()),
        ("category", torrent.category.as_str().into()),
        ("tags", tags.join(", ").into()),
        ("super_seeding", flags.contains(TorrentFlags::SUPER_SEEDING).into()),
        ("force_start", torrent.is_forced.into()),
        ("save_path", torrent.save_path.as_str().into()),
        ("download_path", torrent.download_path.as_str().into()),
        ("content_path", torrent.content_path().as_str().into()),
        ("root_path", torrent.root_path().as_str().into()),
        ("added_on", status.added_time.into()),
        ("completion_on", time(status.completed_time).into()),
        ("tracker", torrent.current_tracker().into()),
        ("trackers_count", torrent.trackers.len().into()),
        ("dl_limit", torrent.download_limit.into()),
        ("up_limit", torrent.upload_limit.into()),
        ("downloaded", status.all_time_download.into()),
        ("uploaded", status.all_time_upload.into()),
        ("downloaded_session", status.total_payload_download.into()),
        ("uploaded_session", status.total_payload_upload.into()),
        ("amount_left", (status.total_wanted - status.total_wanted_done).into()),
        ("completed", status.total_wanted_done.into()),
        ("connections_count", status.num_connections.into()),
        ("connections_limit", status.connections_limit.into()),
        ("max_ratio", effective.ratio.into()),
        ("max_seeding_time", effective.seeding_minutes.into()),
        ("max_inactive_seeding_time", effective.inactive_seeding_minutes.into()),
        // An infinite ratio means that nothing was downloaded.
        ("ratio", if ratio == f64::INFINITY { -1.0 } else { ratio }.into()),
        ("ratio_limit", limits.ratio.into()),
        ("popularity", torrent.popularity().into()),
        ("seeding_time_limit", limits.seeding_minutes.into()),
        ("inactive_seeding_time_limit", limits.inactive_seeding_minutes.into()),
        ("share_limits_mode", limits.mode.as_str().into()),
        ("share_limit_action", limits.action.as_str().into()),
        ("seen_complete", time(status.last_seen_complete_time).into()),
        ("auto_tmm", torrent.is_auto_tmm.into()),
        ("time_active", status.active_seconds.into()),
        ("seeding_time", status.finished_seconds.into()),
        ("last_activity", last_activity.into()),
        ("availability", f64::from(status.distributed_copies).into()),
        ("reannounce", status.next_announce_seconds.into()),
        ("comment", torrent.comment.as_str().into()),
    ];
    fields.into_iter().map(|(key, value)| (key.to_owned(), value)).collect()
}

/// Bytes as upstream writes an info-hash or a peer ID.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
pub mod testing {
    use std::collections::BTreeSet;
    use std::sync::Arc;

    use mr_core::{FileView, ShareLimits, StopCondition, TorrentId, TorrentState, TorrentView, TrackerStatus};
    use mr_engine::{FileEntry, InfoHashes, Metadata, TorrentStatus};
    use serde_json::Value;

    /// The `v1` torrent of the parity fixtures.
    pub const V1: &str = "82fedc2d5cde21e83894b38534a26d02d00dc323";

    pub fn hashes(v1: &str) -> InfoHashes {
        let mut hashes = InfoHashes { has_v1: true, ..InfoHashes::default() };
        for (byte, index) in hashes.v1.iter_mut().zip(0..) {
            *byte = u8::from_str_radix(&v1[2 * index..2 * index + 2], 16).expect("hexadecimal");
        }
        hashes
    }

    pub fn trackers(urls: &[&str]) -> Arc<[TrackerStatus]> {
        urls.iter().map(|&url| TrackerStatus { url: url.to_owned(), ..TrackerStatus::default() }).collect()
    }

    /// The `v1` torrent as upstream had it when it was added stopped, with the profile in `/p`.
    pub fn torrent() -> TorrentView {
        let hashes = hashes(V1);
        let size = 1_500_000;
        TorrentView {
            id: TorrentId::new(&hashes),
            hashes,
            name: "single.bin".to_owned(),
            state: TorrentState::StoppedDownloading,
            progress: 0.0,
            category: String::new(),
            tags: BTreeSet::new(),
            save_path: "/p/downloads".into(),
            download_path: "".into(),
            location: "/p/downloads".into(),
            comment: "v1".to_owned(),
            is_auto_tmm: false,
            is_stopped: true,
            is_forced: false,
            was_finished: false,
            stop_condition: StopCondition::None,
            share_limits: ShareLimits::default(),
            effective_share_limits: ShareLimits {
                ratio: -1.0,
                seeding_minutes: -1,
                inactive_seeding_minutes: -1,
                ..ShareLimits::default()
            },
            download_limit: 0,
            upload_limit: 0,
            eta: 8_640_000,
            creator: "mr-swarm".to_owned(),
            creation_date: 1_798_039_873,
            trackers: trackers(&["http://127.0.0.1:9/announce"]),
            url_seeds: Arc::default(),
            has_first_last_piece_priority: false,
            files: [FileView {
                path: mr_config::Utf8Path::new("single.bin").into(),
                size,
                priority: 1,
                progress: 0.0,
                disk_path: mr_config::Utf8Path::new("single.bin").into(),
                engine_index: 0,
            }]
            .into(),
            error: None,
            metadata: Some(Arc::new(Metadata {
                name: "single.bin".to_owned(),
                info_hashes: hashes,
                piece_length: 65536,
                num_pieces: 23,
                total_size: size,
                is_private: false,
                files: vec![FileEntry { path: "single.bin".to_owned(), size, offset: 0, is_pad: false }],
            })),
            status: TorrentStatus {
                added_time: 1000,
                total_wanted: size,
                connections_limit: 100,
                ..TorrentStatus::default()
            },
        }
    }

    /// What `torrents/info` of upstream said about `torrent()`, at a time of 1000.
    pub fn recorded() -> Value {
        let recorded = r#"{
            "added_on": 1000, "amount_left": 1500000, "auto_tmm": false, "availability": 0, "category": "",
            "comment": "v1", "completed": 0, "completion_on": -1, "connections_count": 0, "connections_limit": 100,
            "content_path": "/p/downloads/single.bin", "created_by": "mr-swarm", "creation_date": 1798039873,
            "dl_limit": 0, "dlspeed": 0, "download_path": "", "downloaded": 0, "downloaded_session": 0,
            "eta": 8640000, "f_l_piece_prio": false, "force_start": false, "has_metadata": true,
            "hash": "82fedc2d5cde21e83894b38534a26d02d00dc323", "inactive_seeding_time_limit": -2,
            "infohash_v1": "82fedc2d5cde21e83894b38534a26d02d00dc323", "infohash_v2": "", "last_activity": 1000,
            "magnet_uri": "magnet:?xt=urn:btih:82fedc2d5cde21e83894b38534a26d02d00dc323&dn=single.bin&xl=1500000&tr=http%3A%2F%2F127.0.0.1%3A9%2Fannounce",
            "max_inactive_seeding_time": -1, "max_ratio": -1, "max_seeding_time": -1, "name": "single.bin",
            "num_complete": 0, "num_incomplete": 0, "num_leechs": 0, "num_seeds": 0, "piece_size": 65536,
            "pieces_have": 0, "pieces_num": 23, "popularity": 0, "priority": 1, "private": false, "progress": 0,
            "ratio": 0, "ratio_limit": -2, "reannounce": 0, "root_path": "", "save_path": "/p/downloads",
            "seeding_time": 0, "seeding_time_limit": -2, "seen_complete": -1, "seq_dl": false,
            "share_limit_action": "Default", "share_limits_mode": "Default", "size": 1500000, "state": "stoppedDL",
            "super_seeding": false, "tags": "", "time_active": 0, "total_size": 1500000, "total_wasted": 0,
            "tracker": "http://127.0.0.1:9/announce", "trackers_count": 1, "up_limit": 0, "uploaded": 0,
            "uploaded_session": 0, "upspeed": 0
        }"#;
        serde_json::from_str(recorded).expect("the recording is JSON")
    }

    /// The value as a client reads it.
    pub fn sent(value: impl Into<Value>) -> Value {
        serde_json::from_slice(&crate::json::to_bytes(value.into())).expect("the server writes JSON")
    }
}

#[cfg(test)]
mod tests {
    use mr_core::Tag;
    use serde_json::{Value, json};

    use super::testing::{recorded, sent, torrent as example};

    #[test]
    fn a_torrent_looks_as_upstream_showed_it() {
        assert_eq!(sent(super::torrent(&example(), 5000)), recorded());
    }

    #[test]
    fn upstreams_conversions() {
        let mut torrent = example();
        torrent.metadata = None;
        torrent.creation_date = 0;
        torrent.is_stopped = false;
        torrent.tags = ["b10", "b9", "a"].into_iter().filter_map(Tag::new).collect();
        let status = &mut torrent.status;
        (status.download_payload_rate, status.upload_payload_rate) = (7, 8);
        (status.queue_position, status.completed_time, status.last_seen_complete_time) = (-1, 0, 2000);
        (status.num_complete, status.num_incomplete, status.list_seeds, status.list_peers) = (-1, -1, 3, 10);
        (status.num_peers, status.num_seeds) = (5, 2);
        (status.total_failed_bytes, status.total_redundant_bytes) = (1, 2);
        // Uploaded without ever downloading, two seconds ago.
        (status.all_time_upload, status.last_upload) = (100, mr_engine::clock_now() - 2);
        status.flags = 1 << 8 | 1 << 9;

        let data = sent(super::torrent(&torrent, 5000));
        let expected = json!({
            "private": null, "total_size": -1, "pieces_num": -1, "piece_size": -1, "has_metadata": false,
            "creation_date": -1, "completion_on": -1, "seen_complete": 2000, "dlspeed": 7, "upspeed": 8,
            "priority": 0, "num_complete": 3, "num_incomplete": 7, "num_leechs": 3, "tags": "a, b9, b10",
            "ratio": -1, "popularity": 0, "total_wasted": 3, "super_seeding": true, "seq_dl": true,
        });
        for (key, value) in expected.as_object().into_iter().flatten() {
            assert_eq!(&data[key], value, "{key}");
        }
        let age = 5000 - data["last_activity"].as_i64().unwrap_or_default();
        assert!((2..=3).contains(&age), "{age}");

        torrent.is_stopped = true;
        let data = sent(super::torrent(&torrent, 5000));
        assert_eq!((&data["dlspeed"], &data["upspeed"]), (&Value::from(0), &Value::from(0)));
    }
}
