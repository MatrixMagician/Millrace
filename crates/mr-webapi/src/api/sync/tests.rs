//! `maindata` against sequences of views and numbers. The expected answers are upstream's, from
//! the recordings of `sync/maindata`, without the fields that differ between two runs.

use std::collections::BTreeMap;
use std::sync::Arc;

use mr_core::{CategoryOptions, SessionView, Tag, TorrentId, TorrentState, TorrentView};
use serde_json::{Map, Value, json};

use super::SyncState;
use crate::api::serialize::testing::{V1, hashes, sent, torrent, trackers};

const ANNOUNCE: &str = "http://127.0.0.1:9/announce";
const ANNOUNCE_2: &str = "http://127.0.0.1:9/announce-2";
/// The fields that a recording of a partial answer leaves out.
const VOLATILE: [&str; 11] = [
    "added_on",
    "completion_on",
    "dlspeed",
    "eta",
    "last_activity",
    "popularity",
    "reannounce",
    "seeding_time",
    "seen_complete",
    "time_active",
    "upspeed",
];

/// A session and the answers about it.
#[derive(Default)]
struct Server {
    view: SessionView,
    state: SyncState,
}

impl Server {
    /// The answer without the server state.
    fn ask(&mut self, rid: i32) -> Value {
        let mut answer = self.ask_all(rid);
        answer.as_object_mut().map(|answer| answer.remove("server_state"));
        answer
    }

    fn ask_all(&mut self, rid: i32) -> Value {
        let mut answer = sent(self.state.maindata(Arc::new(self.view.clone()), rid, 5000));
        let torrents = answer.get_mut("torrents").and_then(Value::as_object_mut);
        for data in torrents.into_iter().flat_map(|torrents| torrents.values_mut()) {
            VOLATILE.iter().for_each(|key| drop(data.as_object_mut().and_then(|data| data.remove(*key))));
        }
        answer
    }

    fn add(&mut self, torrent: TorrentView) {
        self.view.torrents.insert(torrent.id, Arc::new(torrent));
    }

    fn change(&mut self, id: TorrentId, change: impl FnOnce(&mut TorrentView)) {
        let torrent = self.view.torrents.get_mut(&id).expect("the torrent is there");
        change(Arc::make_mut(torrent));
    }

    fn create_category(&mut self, name: &str, save_path: &str) {
        let options = CategoryOptions { save_path: save_path.into(), ..CategoryOptions::default() };
        let categories = Arc::make_mut(&mut self.view.categories);
        if !categories.edit(name, options.clone()) {
            categories.add(name, options);
        }
    }

    fn remove_category(&mut self, name: &str) {
        Arc::make_mut(&mut self.view.categories).remove(name);
    }

    fn create_tag(&mut self, name: &str) {
        Arc::make_mut(&mut self.view.tags).extend(Tag::new(name));
    }

    fn delete_tag(&mut self, name: &str) {
        Arc::make_mut(&mut self.view.tags).retain(|tag| tag.as_str() != name);
    }
}

fn category(name: &str, save_path: &str) -> Value {
    json!({
        "download_path": null, "inactive_seeding_time_limit": -2, "name": name, "ratio_limit": -2,
        "savePath": save_path, "seeding_time_limit": -2, "share_limit_action": "Default",
        "share_limits_mode": "Default"
    })
}

#[test]
fn categories_and_tags_as_upstream_recorded_them() {
    let mut server = Server::default();
    assert_eq!(server.ask(0), json!({"full_update": true, "rid": 1}));
    assert_eq!(server.ask(1), json!({"rid": 2}));

    server.create_category("films", "/p/films");
    server.create_tag("one");
    server.create_tag("two");
    let changes = json!({"categories": {"films": category("films", "/p/films")}, "tags": ["one", "two"]});
    let with_rid = |rid| {
        let mut answer = changes.clone();
        answer["rid"] = json!(rid);
        answer
    };
    assert_eq!(server.ask(2), with_rid(3));
    // The same number again, so the changes come again.
    assert_eq!(server.ask(2), with_rid(4));

    server.create_category("films", "/p/movies");
    server.create_category("books", "");
    server.delete_tag("one");
    // Changes add up until they are accepted.
    let both = json!({"books": category("books", ""), "films": category("films", "/p/movies")});
    assert_eq!(server.ask(2), json!({"categories": both, "rid": 5, "tags": ["two"], "tags_removed": ["one"]}));
    assert_eq!(server.ask(5), json!({"rid": 6}));

    server.remove_category("films");
    server.delete_tag("two");
    assert_eq!(server.ask(6), json!({"categories_removed": ["films"], "rid": 7, "tags_removed": ["two"]}));
    // Back again before the removal was accepted.
    server.create_category("films", "");
    server.create_tag("two");
    let films = json!({"films": category("films", "")});
    assert_eq!(server.ask(6), json!({"categories": films, "rid": 8, "tags": ["two"]}));

    // A number that was never sent, an old one and none at all ask for everything.
    let categories = json!({"books": category("books", ""), "films": category("films", "")});
    for (rid, next) in [(99, 9), (2, 10), (0, 11), (-3, 12)] {
        let full = json!({"categories": categories, "full_update": true, "rid": next, "tags": ["two"]});
        assert_eq!(server.ask(rid), full, "{rid}");
    }
    assert_eq!(server.ask(12), json!({"rid": 13}));
}

/// What upstream's recording has for a new torrent.
fn new_torrent() -> Value {
    let recorded = r#"{
        "amount_left": 1500000, "auto_tmm": false, "availability": 0, "category": "", "comment": "v1",
        "completed": 0, "connections_count": 0, "connections_limit": 100,
        "content_path": "/p/downloads/single.bin", "created_by": "mr-swarm", "creation_date": 1798039873,
        "dl_limit": 0, "download_path": "", "downloaded": 0, "downloaded_session": 0, "f_l_piece_prio": false,
        "force_start": false, "has_metadata": true, "has_other_announce_error": false,
        "has_tracker_error": false, "has_tracker_warning": false, "inactive_seeding_time_limit": -2,
        "infohash_v1": "82fedc2d5cde21e83894b38534a26d02d00dc323", "infohash_v2": "",
        "magnet_uri": "magnet:?xt=urn:btih:82fedc2d5cde21e83894b38534a26d02d00dc323&dn=single.bin&xl=1500000&tr=http%3A%2F%2F127.0.0.1%3A9%2Fannounce",
        "max_inactive_seeding_time": -1, "max_ratio": -1, "max_seeding_time": -1, "name": "single.bin",
        "num_complete": 0, "num_incomplete": 0, "num_leechs": 0, "num_seeds": 0, "piece_size": 65536,
        "pieces_have": 0, "pieces_num": 23, "priority": 1, "private": false, "progress": 0, "ratio": 0,
        "ratio_limit": -2, "root_path": "", "save_path": "/p/downloads", "seeding_time_limit": -2,
        "seq_dl": false, "share_limit_action": "Default", "share_limits_mode": "Default", "size": 1500000,
        "state": "stoppedDL", "super_seeding": false, "tags": "", "total_size": 1500000, "total_wasted": 0,
        "tracker": "http://127.0.0.1:9/announce", "trackers_count": 1, "up_limit": 0, "uploaded": 0,
        "uploaded_session": 0
    }"#;
    serde_json::from_str(recorded).expect("the recording is JSON")
}

fn magnet(name: &str, trackers: &[&str]) -> String {
    let trackers: String =
        trackers.iter().map(|url| format!("&tr={}", url.replace(':', "%3A").replace('/', "%2F"))).collect();
    format!("magnet:?xt=urn:btih:{V1}&dn={name}&xl=1500000{trackers}")
}

#[test]
fn torrents_and_trackers_as_upstream_recorded_them() {
    let mut server = Server::default();
    assert_eq!(server.ask(0), json!({"full_update": true, "rid": 1}));
    let id = torrent().id;

    server.add(torrent());
    let added = json!({"rid": 2, "torrents": {V1: new_torrent()}, "trackers": {ANNOUNCE: [V1]}});
    assert_eq!(server.ask(1), added);
    assert_eq!(server.ask(2), json!({"rid": 3}));

    server.create_category("films", "");
    server.create_tag("one");
    server.change(id, |torrent| {
        torrent.category = "films".to_owned();
        torrent.tags.extend(Tag::new("one"));
        torrent.name = "Renamed".to_owned();
    });
    let renamed = json!({
        "category": "films", "magnet_uri": magnet("Renamed", &[ANNOUNCE]), "name": "Renamed", "tags": "one"
    });
    assert_eq!(
        server.ask(3),
        json!({
            "categories": {"films": category("films", "")}, "rid": 4, "tags": ["one"], "torrents": {V1: renamed}
        })
    );

    server.change(id, |torrent| torrent.trackers = trackers(&[ANNOUNCE, ANNOUNCE_2]));
    let with_two = json!({"magnet_uri": magnet("Renamed", &[ANNOUNCE, ANNOUNCE_2]), "trackers_count": 2});
    assert_eq!(server.ask(4), json!({"rid": 5, "torrents": {V1: with_two}, "trackers": {ANNOUNCE_2: [V1]}}));

    server.change(id, |torrent| torrent.trackers = trackers(&[ANNOUNCE_2]));
    let with_one = json!({
        "magnet_uri": magnet("Renamed", &[ANNOUNCE_2]), "tracker": ANNOUNCE_2, "trackers_count": 1
    });
    assert_eq!(server.ask(5), json!({"rid": 6, "torrents": {V1: with_one}, "trackers_removed": [ANNOUNCE]}));

    server.view.torrents.clear();
    assert_eq!(server.ask(6), json!({"rid": 7, "torrents_removed": [V1], "trackers_removed": [ANNOUNCE_2]}));
    assert_eq!(server.ask(7), json!({"rid": 8}));
}

#[test]
fn a_value_that_changes_back_is_sent_until_it_is_confirmed() {
    let mut server = Server::default();
    server.add(torrent());
    let id = torrent().id;
    server.ask(0);
    assert_eq!(server.ask(1), json!({"rid": 2}));
    server.change(id, |torrent| torrent.name = "other".to_owned());
    assert_eq!(server.ask(2)["torrents"][V1]["name"], "other");
    server.change(id, |torrent| torrent.name = "single.bin".to_owned());
    // The last answer was lost, and then the one that takes the change back.
    for rid in [4, 5] {
        assert_eq!(
            server.ask(2),
            json!({"rid": rid, "torrents": {V1: {
                "name": "single.bin", "magnet_uri": magnet("single.bin", &[ANNOUNCE])
            }}})
        );
    }
    assert_eq!(server.ask(5), json!({"rid": 6}));
}

#[test]
fn what_is_gone_takes_its_unconfirmed_changes_with_it() {
    let mut server = Server::default();
    server.ask(0);
    server.add(torrent());
    server.create_category("films", "");
    server.create_tag("one");
    server.ask(1);
    server.view.torrents.clear();
    server.remove_category("films");
    server.delete_tag("one");
    let gone = json!({
        "categories_removed": ["films"], "rid": 3, "tags_removed": ["one"], "torrents_removed": [V1],
        "trackers_removed": [ANNOUNCE]
    });
    assert_eq!(server.ask(1), gone);
}

#[test]
fn a_lost_full_update_is_asked_for_again() {
    let mut server = Server::default();
    server.add(torrent());
    assert_eq!(server.ask(0)["full_update"], true);
    let again = server.ask(0);
    assert_eq!((&again["full_update"], &again["rid"]), (&json!(true), &json!(2)));
    assert_eq!(again["torrents"][V1]["private"], false);
    assert_eq!(again["trackers"], json!({ANNOUNCE: [V1]}));
}

#[test]
fn numbers_cycle() {
    assert_eq!((super::next_id(0), super::next_id(999_999), super::next_id(1_000_000)), (1, 1_000_000, 1));
}

/// A torrent whose metadata is still to come.
fn magnet_link(hashes: mr_engine::InfoHashes) -> TorrentView {
    let mut magnet = torrent();
    magnet.hashes = hashes;
    magnet.id = TorrentId::new(&hashes);
    magnet.state = TorrentState::DownloadingMetadata;
    magnet.metadata = None;
    magnet.files = Arc::default();
    magnet
}

#[test]
fn private_is_left_out_of_a_new_torrent_without_metadata() {
    let mut server = Server::default();
    server.ask(0);
    server.add(magnet_link(hashes(V1)));
    let added = server.ask(1)["torrents"][V1].clone();
    assert!(added.get("private").is_none() && added["has_metadata"] == false, "{added}");
    assert_eq!(server.ask(0)["torrents"][V1].get("private"), Some(&Value::Null));
    server.change(torrent().id, |magnet| magnet.metadata = torrent().metadata);
    assert_eq!(server.ask(3)["torrents"][V1]["private"], false);
}

#[test]
fn a_hybrid_torrent_changes_its_id_with_its_metadata() {
    let mut hybrid = hashes(V1);
    let mut server = Server::default();
    server.add(magnet_link(hybrid));
    server.ask(0);
    (hybrid.has_v2, hybrid.v2) = (true, [0xab; 32]);
    server.view.torrents.clear();
    server.add(magnet_link(hybrid));
    let new = "ab".repeat(20);
    let answer = server.ask(1);
    assert_eq!(answer["torrents_removed"], json!([V1]));
    assert_eq!(answer["torrents"][&new]["infohash_v1"], V1);
    assert_eq!(answer["trackers"], json!({ANNOUNCE: [new]}));
    assert!(answer.get("trackers_removed").is_none(), "{answer}");
}

#[test]
fn a_tracker_of_several_torrents_stays_until_the_last_one_leaves() {
    let other = "01".repeat(20);
    let mut second = torrent();
    second.hashes = hashes(&other);
    second.id = TorrentId::new(&second.hashes);
    let (first_id, second_id) = (torrent().id, second.id);
    let mut server = Server::default();
    server.add(torrent());
    server.ask(0);
    server.add(second);
    assert_eq!(server.ask(1)["trackers"], json!({ANNOUNCE: [other, V1]}));
    server.view.torrents.remove(&first_id);
    let answer = server.ask(2);
    assert_eq!(answer["trackers"], json!({ANNOUNCE: [other]}));
    assert!(answer.get("trackers_removed").is_none(), "{answer}");
    server.change(second_id, |torrent| torrent.trackers = trackers(&[]));
    assert_eq!(server.ask(3)["trackers_removed"], json!([ANNOUNCE]));
    // It comes back before the client has confirmed that it left.
    server.change(second_id, |torrent| torrent.trackers = trackers(&[ANNOUNCE]));
    let answer = server.ask(3);
    assert_eq!(answer["trackers"], json!({ANNOUNCE: [other]}));
    assert!(answer.get("trackers_removed").is_none(), "{answer}");
}

#[test]
fn an_unchanged_torrent_is_not_looked_at_again() {
    let other = "01".repeat(20);
    let mut server = Server::default();
    let mut active = torrent();
    active.status.last_upload = mr_engine::clock_now();
    server.add(active);
    server.add(magnet_link(hashes(&other)));
    server.ask(0);
    server.change(magnet_link(hashes(&other)).id, |torrent| torrent.name = "x".to_owned());
    // Much later, the `last_activity` of the active torrent would differ if it were made again.
    let answer = sent(server.state.maindata(Arc::new(server.view.clone()), 1, 9000));
    assert_eq!(answer["torrents"].as_object().map(|torrents| torrents.keys().collect()), Some(vec![&other]));
}

#[test]
fn announce_errors_of_the_trackers() {
    let mut server = Server::default();
    server.add(torrent());
    server.ask(0);
    let mut warned = trackers(&[ANNOUNCE, ANNOUNCE_2]).to_vec();
    warned[0].status.state = mr_core::TrackerState::Working;
    let mut endpoint = warned[0].status.clone();
    endpoint.message = "slow down".to_owned();
    warned[0].endpoints = vec![mr_core::TrackerEndpoint { name: "a".to_owned(), bt_version: 1, status: endpoint }];
    warned[1].status.state = mr_core::TrackerState::Unreachable;
    server.change(torrent().id, |torrent| torrent.trackers = warned.clone().into());
    let data = server.ask(1)["torrents"][V1].clone();
    assert_eq!((&data["has_tracker_warning"], &data["has_other_announce_error"]), (&json!(true), &json!(true)));
    assert!(data.get("has_tracker_error").is_none(), "{data}");
    warned[1].status.state = mr_core::TrackerState::TrackerError;
    server.change(torrent().id, |torrent| torrent.trackers = warned.into());
    let data = server.ask(2)["torrents"][V1].clone();
    assert_eq!((&data["has_tracker_error"], &data["has_other_announce_error"]), (&json!(true), &json!(false)));
}

#[test]
fn server_state_follows_the_session() {
    let mut server = Server::default();
    let full = server.ask_all(0)["server_state"].clone();
    let expected = [
        "alltime_dl",
        "alltime_ul",
        "average_time_queue",
        "connection_status",
        "dht_nodes",
        "dl_info_data",
        "dl_info_speed",
        "dl_rate_limit",
        "free_space_on_disk",
        "global_ratio",
        "last_external_address_v4",
        "last_external_address_v6",
        "queued_io_jobs",
        "queued_tracker_announces",
        "queueing",
        "read_cache_hits",
        "read_cache_overload",
        "refresh_interval",
        "request_latency",
        "session_state",
        "total_buffers_size",
        "total_peer_connections",
        "total_queued_size",
        "total_wasted_session",
        "up_info_data",
        "up_info_speed",
        "up_rate_limit",
        "use_alt_speed_limits",
        "write_cache_overload",
    ];
    assert_eq!(full.as_object().map(|state| state.keys().collect::<Vec<_>>()).unwrap_or_default(), expected);
    assert_eq!((&full["global_ratio"], &full["connection_status"]), (&json!("-"), &json!("disconnected")));

    let status = &mut server.view.status;
    (status.is_listening, status.all_time_download, status.all_time_upload) = (true, 3, 2);
    (status.peers, status.disk_read_queue, status.used_buffers) = (3, 1, 2);
    // Ratios are cut off and not rounded.
    assert_eq!(
        server.ask_all(1)["server_state"],
        json!({
            "alltime_dl": 3, "alltime_ul": 2, "connection_status": "firewalled", "global_ratio": "0.66",
            "total_peer_connections": 3, "read_cache_overload": "33.33", "total_buffers_size": 32768
        })
    );
    assert!(server.ask_all(2).get("server_state").is_none());
}

/// A small generator, so that a failure can be run again from its seed.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % limit
    }

    fn pick<'a>(&mut self, options: &[&'a str]) -> &'a str {
        options[self.below(options.len() as u64) as usize]
    }
}

/// What `client.js` keeps of `maindata`.
#[derive(Default, PartialEq, Debug)]
struct Client {
    rid: i64,
    /// Categories, torrents and trackers by name, and the tags under their own names.
    maps: BTreeMap<&'static str, BTreeMap<String, Value>>,
    server_state: Map<String, Value>,
}

impl Client {
    fn apply(&mut self, answer: &Value) {
        if answer["full_update"] == true {
            self.maps.clear();
        }
        self.rid = answer["rid"].as_i64().unwrap_or(self.rid);
        for name in ["categories", "tags", "trackers", "torrents"] {
            let entries = self.maps.entry(name).or_default();
            for tag in answer[name].as_array().into_iter().flatten() {
                entries.insert(tag.as_str().unwrap_or_default().to_owned(), Value::Null);
            }
            for (key, value) in answer[name].as_object().into_iter().flatten() {
                match (entries.get_mut(key).and_then(Value::as_object_mut), value.as_object()) {
                    // A known category or torrent takes over the fields that the answer has.
                    (Some(known), Some(fields)) => known.extend(fields.clone()),
                    _ => drop(entries.insert(key.clone(), value.clone())),
                }
            }
            for gone in answer[format!("{name}_removed")].as_array().into_iter().flatten() {
                entries.remove(gone.as_str().unwrap_or_default());
            }
        }
        let changed = answer["server_state"].as_object().into_iter().flatten();
        self.server_state.extend(changed.map(|(key, value)| (key.clone(), value.clone())));
    }

    /// The page reads a field that is null like one that it never got.
    fn shown(mut self) -> Self {
        for data in self.maps.entry("torrents").or_default().values_mut() {
            data.as_object_mut().into_iter().for_each(|data| data.retain(|_, value| !value.is_null()));
        }
        self.rid = 0;
        self
    }
}

/// One random change of the session, from few values so that changes often undo each other.
fn disturb(server: &mut Server, random: &mut Random) {
    let which = random.below(5) as u8;
    let mut hashes = hashes(&format!("{which:02x}").repeat(20));
    let id = TorrentId::new(&hashes);
    // Odd torrents are hybrids. They get another ID when their metadata arrives.
    (hashes.has_v2, hashes.v2) = (which % 2 == 1, [0x80 | which; 32]);
    let full_id = TorrentId::new(&hashes);
    let present = [id, full_id].into_iter().find(|id| server.view.torrents.contains_key(id));
    let category = random.pick(&["a", "b", "c"]);
    let tag = random.pick(&["x", "y", "z"]);
    let urls = [ANNOUNCE, ANNOUNCE_2, "udp://t/"];
    let some_urls: Vec<&str> = urls.into_iter().filter(|_| random.below(2) == 0).collect();
    match (random.below(10), present) {
        (0, None) => {
            // An ID never comes back without the metadata that it once had. If it did, a client of
            // upstream would keep the old `private`.
            let mut torrent = magnet_link(hashes);
            if which.is_multiple_of(2) {
                torrent.metadata = self::torrent().metadata;
            } else {
                (torrent.id, torrent.hashes.has_v2) = (id, false);
            }
            server.add(torrent);
        }
        (0, Some(id)) => drop(server.view.torrents.remove(&id)),
        (1, Some(id)) => server.change(id, |torrent| torrent.name = tag.to_owned()),
        (2, Some(id)) => server.change(id, |torrent| {
            torrent.category = category.to_owned();
            torrent.tags = Tag::new(tag).into_iter().collect();
        }),
        (3, Some(id)) => server.change(id, |torrent| torrent.trackers = trackers(&some_urls)),
        (4, Some(old)) if server.view.torrents[&old].metadata.is_none() => {
            let mut torrent = (*server.view.torrents[&old]).clone();
            server.view.torrents.remove(&old);
            torrent.metadata = self::torrent().metadata;
            (torrent.id, torrent.hashes) = (full_id, hashes);
            server.add(torrent);
        }
        (5, _) => {
            let save_path = random.pick(&["", "/s"]);
            server.create_category(category, save_path);
        }
        (6, _) => server.remove_category(category),
        (7, _) => server.create_tag(tag),
        (8, _) => server.delete_tag(tag),
        _ => {
            server.view.status.is_paused = random.below(2) == 0;
            server.view.status.peers = random.below(3) as i64;
        }
    }
}

#[test]
fn a_client_that_loses_answers_ends_up_like_one_that_asks_for_everything() {
    let mut compared = 0;
    for seed in 1..=300_u64 {
        let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let mut server = Server::default();
        let mut client = Client::default();
        for step in 0..120 {
            for _ in 0..random.below(4) {
                disturb(&mut server, &mut random);
            }
            // Now and then the page is loaded again, and starts from none or from a number of its own.
            if random.below(40) == 0 {
                client = Client::default();
                client.rid = if random.below(2) == 0 { 0 } else { 5000 };
            }
            let answer = server.ask_all(client.rid as i32);
            if random.below(3) == 0 {
                continue;
            }
            client.apply(&answer);
            let mut fresh = Client::default();
            fresh.apply(&Server { view: server.view.clone(), state: SyncState::default() }.ask_all(0));
            let actual = Client { maps: client.maps.clone(), server_state: client.server_state.clone(), rid: 0 };
            assert_eq!(actual.shown(), fresh.shown(), "seed {seed}, step {step}");
            compared += 1;
        }
    }
    assert!(compared > 20_000, "{compared}");
}
