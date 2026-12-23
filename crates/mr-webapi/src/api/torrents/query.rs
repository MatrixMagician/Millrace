//! What clients can ask about one torrent.

use mr_config::{Utf8PathBuf, clean_path};
use mr_core::{AnnounceStatus, CoreHandle, TorrentView, TrackerState, TrackerStatus};
use mr_engine::{Metadata, PeerInfo, TorrentState as EngineState};
use serde_json::{Map, Value, json};

use super::url::Url;
use super::{ApiError, conflict, find, not_found, requested, ssl};
use crate::api::{Answer, Body, Context, Request, Result, parse, serialize};

/// The keys of `torrents/properties` that show the same value as a key of `torrents/info`.
const PROPERTIES: [(&str, &str); 32] = [
    ("addition_date", "added_on"),
    ("availability", "availability"),
    ("comment", "comment"),
    ("completion_date", "completion_on"),
    ("created_by", "created_by"),
    ("creation_date", "creation_date"),
    ("dl_speed", "dlspeed"),
    ("download_path", "download_path"),
    ("eta", "eta"),
    ("has_metadata", "has_metadata"),
    ("hash", "hash"),
    ("infohash_v1", "infohash_v1"),
    ("infohash_v2", "infohash_v2"),
    ("last_seen", "seen_complete"),
    ("name", "name"),
    ("nb_connections", "connections_count"),
    ("nb_connections_limit", "connections_limit"),
    ("peers", "num_leechs"),
    ("peers_total", "num_incomplete"),
    ("piece_size", "piece_size"),
    ("pieces_have", "pieces_have"),
    ("pieces_num", "pieces_num"),
    ("private", "private"),
    ("progress", "progress"),
    ("reannounce", "reannounce"),
    ("save_path", "save_path"),
    ("seeds", "num_seeds"),
    ("seeds_total", "num_complete"),
    ("share_ratio", "ratio"),
    ("total_size", "total_size"),
    ("total_wasted", "total_wasted"),
    ("up_speed", "upspeed"),
];

pub fn properties(context: &Context, request: &Request) -> Result {
    let torrent = requested(context, request)?;
    let mut shown = serialize::torrent(&torrent, 0);
    let mut properties: Map<String, Value> =
        PROPERTIES.iter().map(|(key, same)| ((*key).to_owned(), shown.remove(*same).unwrap_or_default())).collect();
    let Value::Object(more) = own_properties(&torrent, torrent.popularity()) else { return Err(not_found()) };
    properties.extend(more);
    Ok(Value::Object(properties).into())
}

fn own_properties(torrent: &TorrentView, popularity: f64) -> Value {
    let status = &torrent.status;
    let average = |bytes: i64, seconds: i64| if seconds > 0 { bytes / seconds } else { -1 };
    let limit = |limit: i32| if limit > 0 { limit } else { -1 };
    json!({
        "time_elapsed": status.active_seconds,
        "seeding_time": status.finished_seconds,
        "total_downloaded": status.all_time_download,
        "total_downloaded_session": status.total_payload_download,
        "total_uploaded": status.all_time_upload,
        "total_uploaded_session": status.total_payload_upload,
        "dl_speed_avg": average(status.all_time_download, status.active_seconds - status.finished_seconds),
        "up_speed_avg": average(status.all_time_upload, status.active_seconds),
        "dl_limit": limit(torrent.download_limit),
        "up_limit": limit(torrent.upload_limit),
        "popularity": if popularity == f64::INFINITY { -1.0 } else { popularity },
        "is_private": torrent.metadata.as_ref().is_some_and(|metadata| metadata.is_private),
    })
}

pub async fn trackers(context: &Context, request: &Request) -> Result {
    let torrent = requested(context, request)?;
    let peers = context.config.core.peers(torrent.id).await.unwrap_or_default();
    let is_enabled = |name| context.config.settings.get(&format!("BitTorrent/Session/{name}"), true);
    let is_enabled = [is_enabled("DHTEnabled"), is_enabled("PeXEnabled"), is_enabled("LSDEnabled")];
    let mut trackers = sticky_trackers(&torrent, &peers, is_enabled);
    trackers.extend(tracker_list(&torrent));
    Ok(Value::Array(trackers).into())
}

/// The sources of peers that are not trackers: DHT, PeX and LSD.
fn sticky_trackers(torrent: &TorrentView, peers: &[PeerInfo], is_enabled: [bool; 3]) -> Vec<Value> {
    // `lt::peer_info`
    const CONNECTING: u32 = 1 << 7;
    const SEED: u32 = 1 << 10;
    const SOURCES: [(&str, u8); 3] = [("DHT", 1 << 1), ("PeX", 1 << 2), ("LSD", 1 << 3)];

    let is_private = torrent.metadata.as_ref().is_some_and(|metadata| metadata.is_private);
    let entries = SOURCES.iter().zip(is_enabled).map(|((name, source), is_enabled)| {
        let count = |flags: u32| {
            let is_counted = |peer: &&PeerInfo| peer.source & source != 0 && peer.flags & (CONNECTING | SEED) == flags;
            peers.iter().filter(is_counted).count()
        };
        json!({
            "url": format!("** [{name}] **"),
            "tier": -1,
            "msg": if is_private { "This torrent is private" } else { "" },
            "status": if is_enabled && !is_private { TrackerState::Working as i32 } else { 0 },
            "num_peers": 0,
            "num_downloaded": 0,
            "num_seeds": count(SEED),
            "num_leeches": count(0),
        })
    });
    entries.collect()
}

pub fn tracker_list(torrent: &TorrentView) -> Vec<Value> {
    let tracker = |tracker: &TrackerStatus| {
        let endpoints = tracker.endpoints.iter().map(|endpoint| {
            let mut fields = announce_status(&endpoint.status);
            fields.insert("name".to_owned(), endpoint.name.as_str().into());
            fields.insert("bt_version".to_owned(), endpoint.bt_version.into());
            Value::Object(fields)
        });
        let mut fields = announce_status(&tracker.status);
        fields.insert("url".to_owned(), tracker.url.as_str().into());
        fields.insert("tier".to_owned(), tracker.tier.into());
        fields.insert("endpoints".to_owned(), endpoints.collect());
        Value::Object(fields)
    };
    torrent.trackers.iter().map(tracker).collect()
}

fn announce_status(status: &AnnounceStatus) -> Map<String, Value> {
    let fields: [(&str, Value); 9] = [
        ("updating", status.is_updating.into()),
        ("status", (status.state as i32).into()),
        ("msg", status.message.as_str().into()),
        ("num_peers", status.num_peers.into()),
        ("num_seeds", status.num_seeds.into()),
        ("num_leeches", status.num_leeches.into()),
        ("num_downloaded", status.num_downloaded.into()),
        ("next_announce", status.next_announce.into()),
        ("min_announce", status.min_announce.into()),
    ];
    fields.into_iter().map(|(key, value)| (key.to_owned(), value)).collect()
}

pub fn web_seeds(context: &Context, request: &Request) -> Result {
    let torrent = requested(context, request)?;
    let seeds = torrent.url_seeds.iter().map(|url| json!({ "url": shown_url(url) }));
    Ok(seeds.collect::<Value>().into())
}

/// The URL of a web seed as upstream shows it.
pub fn shown_url(url: &str) -> String {
    Url::parse(url).map(|url| url.to_string()).unwrap_or_default()
}

pub async fn files(context: &Context, request: &Request) -> Result {
    let torrent = requested(context, request)?;
    if torrent.metadata.is_none() {
        return Ok(json!([]).into());
    }
    let indexes = request.params.get("indexes").map(|text| file_indexes(text, torrent.files.len()));
    let mut files = file_list(&context.config.core, &torrent, &indexes.transpose()?.unwrap_or_default()).await;
    if let Some(first) = files.get_mut(0) {
        let state = EngineState::from(&torrent.status);
        first["is_seed"] = matches!(state, EngineState::Finished | EngineState::Seeding).into();
    }
    Ok(files.into())
}

fn file_indexes(text: &str, count: usize) -> Result<Vec<usize>> {
    let parse = |text: &str| {
        let index = parse::int(text).and_then(|index| usize::try_from(index).ok());
        let index = index.ok_or_else(|| ApiError::Conflict(format!("\"{text}\" is not a valid file index.")))?;
        let is_known = index < count;
        is_known.then_some(index).ok_or_else(|| ApiError::Conflict(format!("Index {text} is out of bounds.")))
    };
    text.split('|').map(parse).collect()
}

/// The files at `indexes`, or all of them if there are none.
pub async fn file_list(core: &CoreHandle, torrent: &TorrentView, indexes: &[usize]) -> Value {
    let Some(metadata) = &torrent.metadata else { return json!([]) };
    let availability = core.piece_availability(torrent.id).await.unwrap_or_default();
    describe_files(torrent, metadata, &availability, indexes)
}

/// `availability` counts the peers that have each piece. It is empty while seeding.
fn describe_files(torrent: &TorrentView, metadata: &Metadata, availability: &[i32], indexes: &[usize]) -> Value {
    let all: Vec<usize> = if indexes.is_empty() { (0..torrent.files.len()).collect() } else { Vec::new() };
    let file = |index: &usize| {
        let file = torrent.files.get(*index)?;
        let entry = metadata.files.get(usize::try_from(file.engine_index).ok()?)?;
        let length = i64::from(metadata.piece_length.max(1));
        let first = entry.offset / length;
        // A file without content ends before it begins.
        let last = if entry.size > 0 { (entry.offset + entry.size - 1) / length } else { first - 1 };
        let pieces = usize::try_from(first).ok()?..usize::try_from(last + 1).ok()?;
        let available = availability.get(pieces.clone()).unwrap_or_default().iter().filter(|peers| **peers > 0);
        let fraction = match pieces.len() {
            _ if availability.is_empty() => -1.0,
            0 => 1.0,
            count => available.count() as f64 / count as f64,
        };
        Some(json!({
            "index": index,
            "name": file.path.as_str(),
            "size": file.size,
            "progress": file.progress,
            "priority": file.priority,
            "piece_range": [first, last],
            "availability": fraction,
        }))
    };
    indexes.iter().chain(&all).filter_map(file).collect()
}

pub async fn piece_hashes(context: &Context, request: &Request) -> Result {
    let torrent = requested(context, request)?;
    let hashes = context.config.core.piece_hashes(torrent.id).await.ok_or_else(not_found)?;
    Ok(hashes.chunks(20).map(serialize::hex).collect::<Value>().into())
}

pub async fn piece_states(context: &Context, request: &Request) -> Result {
    let torrent = requested(context, request)?;
    let downloading = context.config.core.downloading_pieces(torrent.id).await.unwrap_or_default();
    Ok(describe_pieces(&torrent, &downloading).into())
}

/// 0 is a missing piece, 1 one that is being downloaded and 2 one that is there.
fn describe_pieces(torrent: &TorrentView, downloading: &[i32]) -> Value {
    let count = torrent.metadata.as_ref().map_or(0, |metadata| metadata.num_pieces);
    let count = usize::try_from(count).unwrap_or(0);
    let has = |index: usize| torrent.status.pieces.get(index / 8).is_some_and(|byte| byte << (index % 8) & 0x80 != 0);
    let mut states: Vec<u8> = (0..count).map(|index| if has(index) { 2 } else { 0 }).collect();
    for piece in downloading {
        if let Some(state) = usize::try_from(*piece).ok().and_then(|piece| states.get_mut(piece)) {
            *state = 1;
        }
    }
    states.into()
}

pub async fn piece_availability(context: &Context, request: &Request) -> Result {
    let torrent = requested(context, request)?;
    let availability = context.config.core.piece_availability(torrent.id).await.ok_or_else(not_found)?;
    Ok(Value::from(availability).into())
}

/// The answer has a key for every given text, with -1 for an unknown torrent.
pub fn limits(context: &Context, request: &Request, limit: impl Fn(&TorrentView) -> i32) -> Result {
    request.require(&["hashes"])?;
    let view = context.config.core.view();
    let limit = |id: &str| (id.to_owned(), find(&view, id).map_or(-1, |torrent| limit(&torrent)).into());
    let limits: Map<String, Value> = request.text("hashes").split('|').map(limit).collect();
    Ok(Value::Object(limits).into())
}

pub async fn export(context: &Context, request: &Request) -> Result {
    let torrent = requested(context, request)?;
    let failed = |error| ApiError::Conflict(format!("Unable to export torrent file. Error: {error}"));
    let bytes = context.config.core.export(torrent.id).await.ok_or_else(not_found)?.map_err(failed)?;
    let name = valid_file_name(&torrent.name).unwrap_or_else(|| torrent.id.to_string());
    Ok(torrent_file(bytes, &name))
}

pub fn torrent_file(bytes: Vec<u8>, name: &str) -> Answer {
    Body::Data { bytes, mime: "application/x-bittorrent", file_name: format!("{name}.torrent") }.into()
}

/// `None` if no usable character is left. Ported from `Utils::Fs::toValidFileName`.
fn valid_file_name(name: &str) -> Option<String> {
    let name = name.trim();
    let valid: String = name.chars().filter(|c| !is_reserved(*c)).collect();
    let valid = valid.trim();
    (!valid.is_empty() && name != "." && name != "..").then(|| valid.to_owned())
}

/// Characters that file names cannot have.
pub fn is_reserved(c: char) -> bool {
    c.is_ascii_control() || c == '/'
}

pub async fn ssl_parameters(context: &Context, request: &Request) -> Result {
    let id = requested(context, request)?.id;
    let ssl = context.call(move |session| session.ssl_parameters(id)).await?.ok_or_else(not_found)?;
    Ok(ssl::to_json(&ssl).into())
}

pub fn download_file(context: &Context, request: &Request) -> Result {
    request.require(&["hash", "file"])?;
    let torrent = find(&context.config.core.view(), request.text("hash"));
    let torrent = torrent.ok_or_else(|| ApiError::NotFound("Torrent not found".to_owned()))?;
    finished_file(&torrent, request.text("file")).map(|path| Body::File(path).into())
}

/// `name` is an index or a path in the torrent.
fn finished_file(torrent: &TorrentView, name: &str) -> Result<Utf8PathBuf> {
    if torrent.metadata.is_none() {
        return Err(conflict("Torrent metadata not available"));
    }
    let invalid = |kind| ApiError::Conflict(format!("\"{name}\" is not a valid file {kind}"));
    let file = match parse::int(name) {
        Some(index) => {
            let position = usize::try_from(index).map_err(|_| invalid("index"))?;
            let out_of_bounds = || ApiError::Conflict(format!("File index {index} is out of bounds"));
            torrent.files.get(position).ok_or_else(out_of_bounds)?
        }
        None => {
            let path = clean_path(name);
            torrent.files.iter().find(|file| file.path == path).ok_or_else(|| invalid("path"))?
        }
    };
    if file.progress < 1.0 {
        return Err(conflict("File not fully downloaded"));
    }
    Ok(torrent.location.join(&file.disk_path))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use mr_core::{AnnounceStatus, TrackerEndpoint, TrackerState, TrackerStatus};
    use mr_engine::{Endpoint, PeerInfo};
    use serde_json::{Value, json};

    use super::{
        describe_files, describe_pieces, file_indexes, finished_file, own_properties, sticky_trackers, tracker_list,
        valid_file_name,
    };
    use crate::api::ApiError;
    use crate::api::torrents::testing::torrent;

    fn conflict<T>(text: &str) -> Result<T, ApiError> {
        Err(ApiError::Conflict(text.to_owned()))
    }

    #[test]
    fn files_as_upstream_describes_them() {
        let torrent = torrent("a");
        let metadata = torrent.metadata.clone().unwrap();
        let files = describe_files(&torrent, &metadata, &[0; 18], &[]);
        let expected = [
            (0.0, "multi/a.bin", [0, 10], 0.0, 700_001),
            (1.0, "multi/empty", [11, 10], 1.0, 0),
            (0.0, "multi/one", [11, 11], 0.0, 1),
            (0.0, "multi/sub/é中.bin", [12, 16], 0.0, 300_000),
            (0.0, "multi/z.bin", [17, 17], 0.0, 40_000),
        ];
        let expected = expected.iter().enumerate().map(|(index, (availability, name, pieces, progress, size))| {
            json!({
                "availability": availability, "index": index, "name": name, "piece_range": pieces, "priority": 1,
                "progress": progress, "size": size,
            })
        });
        let expected: Value = expected.collect();
        assert_eq!(files, expected);

        let mut peers = [0; 18];
        (peers[12], peers[13]) = (3, 1);
        assert_eq!(describe_files(&torrent, &metadata, &peers, &[3])[0]["availability"], json!(0.4));
        let seeding = describe_files(&torrent, &metadata, &[], &[1, 1]);
        assert_eq!([&seeding[0]["availability"], &seeding[1]["index"]], [&json!(-1.0), &json!(1)]);
    }

    #[test]
    fn indexes_of_files() {
        assert_eq!(file_indexes("0|4|0", 5), Ok(vec![0, 4, 0]));
        assert_eq!(file_indexes("", 5), conflict("\"\" is not a valid file index."));
        assert_eq!(file_indexes("-1", 5), conflict("\"-1\" is not a valid file index."));
        assert_eq!(file_indexes("0|5", 5), conflict("Index 5 is out of bounds."));
    }

    #[test]
    fn only_finished_files_are_served() {
        let mut torrent = torrent("a");
        for (name, error) in [
            ("-1", "\"-1\" is not a valid file index"),
            ("5", "File index 5 is out of bounds"),
            ("nope", "\"nope\" is not a valid file path"),
            ("0", "File not fully downloaded"),
        ] {
            assert_eq!(finished_file(&torrent, name), conflict(error));
        }
        for name in ["1", "multi//empty"] {
            assert_eq!(finished_file(&torrent, name), Ok("/downloads/multi/empty".into()));
        }
        torrent.metadata = None;
        assert_eq!(finished_file(&torrent, "1"), conflict("Torrent metadata not available"));
    }

    #[test]
    fn pieces_that_are_there_or_on_their_way() {
        let mut torrent = torrent("a");
        torrent.status.pieces = vec![0b1010_0000, 0, 0b0100_0000];
        let expected = json!([2, 0, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2]);
        assert_eq!(describe_pieces(&torrent, &[2, 3, 99]), expected);
        torrent.metadata = None;
        assert_eq!(describe_pieces(&torrent, &[]), json!([]));
    }

    #[test]
    fn averages_and_limits() {
        let mut torrent = torrent("a");
        let properties = own_properties(&torrent, f64::INFINITY);
        for key in ["dl_speed_avg", "up_speed_avg", "dl_limit", "up_limit"] {
            assert_eq!(properties[key], json!(-1), "{key}");
        }
        assert_eq!(properties["popularity"], json!(-1.0));
        torrent.download_limit = 2048;
        let status = &mut torrent.status;
        (status.active_seconds, status.finished_seconds) = (10, 7);
        (status.all_time_download, status.all_time_upload) = (100, 55);
        let properties = own_properties(&torrent, 0.5);
        let shown = ["dl_speed_avg", "up_speed_avg", "dl_limit", "popularity"].map(|key| properties[key].clone());
        assert_eq!(shown, [json!(33), json!(5), json!(2048), json!(0.5)]);
    }

    fn peer(flags: u32, source: u8) -> PeerInfo {
        PeerInfo {
            endpoint: Endpoint::default(),
            is_i2p: false,
            client: Vec::new(),
            peer_id: [0; 20],
            flags,
            source,
            is_web_seed: false,
            progress: 0.0,
            payload_up_speed: 0,
            payload_down_speed: 0,
            total_upload: 0,
            total_download: 0,
            downloading_piece: -1,
            pieces: Vec::new(),
        }
    }

    #[test]
    fn sources_of_peers_count_as_trackers() {
        let mut torrent = torrent("a");
        // A leecher from DHT and PeX, a seed from PeX, one that is still connecting, and one from a tracker.
        let peers = [peer(0, 0b110), peer(1 << 10 | 1, 0b100), peer(1 << 7, 0b1110), peer(0, 1)];
        let shown = sticky_trackers(&torrent, &peers, [true, false, true]);
        let expected = [("DHT", 2, 0, 1), ("PeX", 0, 1, 1), ("LSD", 2, 0, 0)].map(|(name, status, seeds, leeches)| {
            json!({
                "url": format!("** [{name}] **"), "tier": -1, "msg": "", "status": status, "num_peers": 0,
                "num_downloaded": 0, "num_seeds": seeds, "num_leeches": leeches,
            })
        });
        assert_eq!(shown, expected);

        let mut metadata = (**torrent.metadata.as_ref().unwrap()).clone();
        metadata.is_private = true;
        torrent.metadata = Some(Arc::new(metadata));
        for source in sticky_trackers(&torrent, &[], [true; 3]) {
            assert_eq!((&source["msg"], &source["status"]), (&json!("This torrent is private"), &json!(0)));
        }
    }

    #[test]
    fn trackers_with_their_endpoints() {
        let mut torrent = torrent("a");
        let status = AnnounceStatus { state: TrackerState::Working, num_seeds: 7, ..AnnounceStatus::default() };
        let endpoint = TrackerEndpoint { name: "10.0.0.1:6881".to_owned(), bt_version: 2, status };
        let fresh = TrackerStatus { url: "http://127.0.0.1:9/announce".to_owned(), ..TrackerStatus::default() };
        torrent.trackers = [fresh.clone(), TrackerStatus { endpoints: vec![endpoint], ..fresh }].into();
        let shown = json!(tracker_list(&torrent));
        // Upstream shows this before the first announce.
        let expected = json!({"endpoints": [], "min_announce": 0, "msg": "", "next_announce": 0, "num_downloaded": -1,
            "num_leeches": -1, "num_peers": -1, "num_seeds": -1, "status": 1, "tier": 0, "updating": false,
            "url": "http://127.0.0.1:9/announce"});
        assert_eq!(shown[0], expected);
        let expected = json!([{"bt_version": 2, "min_announce": 0, "msg": "", "name": "10.0.0.1:6881",
            "next_announce": 0, "num_downloaded": -1, "num_leeches": -1, "num_peers": -1, "num_seeds": 7, "status": 2,
            "updating": false}]);
        assert_eq!(shown[1]["endpoints"], expected);
    }

    #[test]
    fn names_of_exported_files() {
        for (name, expected) in [(" a/b\n ", Some("ab")), ("..", None), ("/", None), ("a:b", Some("a:b")), ("", None)] {
            assert_eq!(valid_file_name(name).as_deref(), expected, "{name:?}");
        }
    }
}
