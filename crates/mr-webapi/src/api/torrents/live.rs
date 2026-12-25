//! The actions on a running session.

use std::fs;
use std::sync::Arc;
use std::time::{Duration, Instant};

use mr_config::{Profile, ProfileOptions, SettingsStore, Utf8PathBuf};
use mr_core::{Core, CoreConfig, Identity, Log, LogKind, WatchedFolders};
use mr_engine::AddParams;
use mr_net::{Downloader, Services, Sites};
use mr_search::{SearchJobs, SearchPlugins};
use mr_swarm::{FileServer, Seed};
use serde_json::{Value, json as object};
use tempfile::TempDir;

use super::metadata::MetadataCache;
use super::testing::{fixture, request};
use crate::api::{self, ApiError, Body, ClientData, Context, Request, SessionState};
use crate::{WebConfig, json};

/// A profile that only talks to this machine.
const SETTINGS: &str = "[Network]
PortForwardingEnabled=false

[BitTorrent]
Session\\InterfaceAddress=127.0.0.1
Session\\Port=0
Session\\DHTEnabled=false
Session\\LSDEnabled=false
Session\\PeXEnabled=false
Session\\MultiConnectionsPerIp=true
Session\\RefreshInterval=100
";

struct Rig {
    _root: TempDir,
    core: Core,
    context: Context,
    session: SessionState,
}

impl Rig {
    async fn start(settings: &str) -> Self {
        let root = tempfile::tempdir().unwrap();
        let path = Utf8PathBuf::from_path_buf(root.path().to_owned()).unwrap();
        fs::create_dir_all(path.join("test/config")).unwrap();
        fs::write(path.join("test/config/test.conf"), format!("{SETTINGS}{settings}")).unwrap();
        let options = ProfileOptions { root: Some(path), ..ProfileOptions::default() };
        let profile = Arc::new(Profile::open("test", &options).unwrap());
        let settings = Arc::new(SettingsStore::open(profile.settings_path()).unwrap());
        let log = Arc::new(Log::default());
        let downloader = Downloader::new(Arc::clone(&settings));
        let core = Core::start(CoreConfig {
            profile: Arc::clone(&profile),
            settings: Arc::clone(&settings),
            log: Arc::clone(&log),
            identity: Identity { fingerprint: "-MR0100-".to_owned(), user_agent: "Millrace/test".to_owned() },
            downloader: downloader.clone(),
            torrenting_port: None,
        });
        let core = core.await.unwrap();
        assert!(core.handle.restored().await);
        let services = Arc::new(Services::new(
            Arc::clone(&settings),
            downloader.clone(),
            log.reporter(),
            Sites::at("http://127.0.0.1:1"),
            profile.directories.data.clone(),
        ));
        let rss = mr_rss::Rss::start(
            core.handle.clone(),
            &profile,
            Arc::clone(&settings),
            downloader.clone(),
            Arc::clone(&log),
        )
        .await
        .unwrap();
        let search =
            SearchPlugins::new(Arc::clone(&settings), Arc::clone(&log), downloader.clone(), &profile.directories.data);
        let search = SearchJobs::load(search, Arc::clone(&settings), Arc::clone(&log), &profile.directories.data);
        let config = WebConfig {
            is_enabled_by_default: true,
            core: core.handle.clone(),
            watched_folders: WatchedFolders::load(&profile, &settings, Arc::clone(&log)),
            settings,
            profile,
            log,
            downloader,
            services,
            rss,
            search,
            upstream_version: "5.3.1",
            upstream_api_version: "2.16.2",
            launch_time: 0,
            apply_log_settings: Box::new(|| ()),
            shut_down: Box::new(|| ()),
            temporary_password: None,
        };
        let context = Context::new(Arc::new(config));
        Self { _root: root, core, context, session: SessionState::default() }
    }

    /// The status and the body as a client gets them.
    async fn send(&self, action: &str, request: &Request) -> (u16, Vec<u8>) {
        let (scope, action) = action.split_once('/').unwrap();
        let answer = match api::run(scope, action, &self.context, &self.session, request).await.unwrap() {
            Ok(answer) => answer,
            Err(error) => {
                let status = match &error {
                    ApiError::BadParams(_) => 400,
                    ApiError::AccessDenied(_) => 403,
                    ApiError::NotFound(_) => 404,
                    ApiError::Conflict(_) => 409,
                    ApiError::BadData(_) => 415,
                };
                return (status, error.to_string().into_bytes());
            }
        };
        let status = if answer.is_accepted { 202 } else { 200 };
        match answer.body {
            Body::None => (204, Vec::new()),
            Body::Text(text) => (status, text.into_bytes()),
            Body::Json(value) => (status, json::to_bytes(value)),
            Body::Data { bytes, .. } => (status, bytes),
            Body::File(path) => (status, fs::read(path).unwrap()),
        }
    }

    async fn text(&self, action: &str, params: &[(&str, &str)]) -> (u16, String) {
        let (status, body) = self.send(action, &request(params)).await;
        (status, String::from_utf8(body).unwrap())
    }

    /// The answer to a request that succeeds.
    async fn ok(&self, action: &str, params: &[(&str, &str)]) -> Value {
        let (status, body) = self.text(action, params).await;
        assert!((200..300).contains(&status), "{action} {params:?}: {status} {body}");
        serde_json::from_str(&body).unwrap_or(Value::Null)
    }

    async fn upload(&self, name: &str, params: &[(&str, &str)]) -> Value {
        let mut request = request(params);
        request.files.insert(format!("{name}.torrent"), fixture(name));
        let (status, body) = self.send("torrents/add", &request).await;
        assert_eq!(status, 200, "{name}");
        serde_json::from_slice(&body).unwrap()
    }

    /// Repeats a request until the answer satisfies `is_done`.
    async fn until(&self, action: &str, params: &[(&str, &str)], is_done: impl Fn(u16, &Value) -> bool) -> Value {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let (status, body) = self.text(action, params).await;
            let value = serde_json::from_str(&body).unwrap_or(Value::Null);
            if is_done(status, &value) {
                return value;
            }
            assert!(Instant::now() < deadline, "{action} stays at {status} {body}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

fn done(status: u16) -> (u16, String) {
    (status, String::new())
}

fn answer(status: u16, text: &str) -> (u16, String) {
    (status, text.to_owned())
}

/// The keys of `expected` with their values in `shown`.
fn same_keys(shown: &Value, expected: &Value) -> Value {
    Value::Object(expected.as_object().unwrap().keys().map(|key| (key.clone(), shown[key].clone())).collect())
}

const V1_MULTI: &str = "b46b171d871db536974e0890275a40f8ca9498a1";
const PRIVATE: &str = "5c28962be865eaebf78752d4aca6cb7539c213c0";

/// The session forgets a download as soon as it has answered. A client that asks in this moment must
/// not start another one, which would take the place of the answer.
#[tokio::test(flavor = "multi_thread")]
async fn metadata_that_arrives_between_two_requests_is_not_lost() {
    let rig = Rig::start("").await;
    let sender = MetadataCache::lock(&rig.session).expect(&format!("magnet:?xt=urn:btih:{V1_MULTI}"));
    let source = [("source", V1_MULTI)];
    assert_eq!(rig.text("torrents/fetchMetadata", &source).await.0, 202);
    let limits = rig.core.handle.load_limits();
    let metadata = AddParams::from_torrent(&fixture("v1-multi"), limits).unwrap().metadata().unwrap();
    assert!(sender.send(metadata).is_ok(), "nobody waits for the metadata any more");
    let shown = rig.ok("torrents/fetchMetadata", &source).await;
    assert_eq!(shown["info"]["name"], "multi");
    rig.core.shut_down().await;
}

/// The answers are upstream's.
#[tokio::test(flavor = "multi_thread")]
async fn changes_show_in_the_next_answer() {
    let rig = Rig::start("").await;
    let added = rig.upload("v1-multi", &[("stopped", "true"), ("category", "films/new"), ("tags", "b,a10,a2")]).await;
    let expected =
        object!({"added_torrent_ids": [V1_MULTI], "failure_count": 0, "pending_count": 0, "success_count": 1});
    assert_eq!(added, expected);
    rig.upload("private", &[("stopped", "true")]).await;
    let is_settled = |torrent: &Value| torrent["state"] == "stoppedDL";
    let are_settled =
        |_, torrents: &Value| torrents.as_array().is_some_and(|all| all.len() == 2 && all.iter().all(is_settled));
    rig.until("torrents/info", &[], are_settled).await;
    let both = format!("{V1_MULTI}|{PRIVATE}|unknown");

    let no_ssl = "Missing required parameters: ssl_certificate, ssl_private_key, ssl_dh_params";
    for (action, params, expected) in [
        ("rename", &[("hash", V1_MULTI), ("name", " n\r\ne\rw\n ")][..], done(200)),
        ("setComment", &[("hashes", V1_MULTI), ("comment", " co ")], done(204)),
        ("setTags", &[("hashes", V1_MULTI), ("tags", "z,b")], done(204)),
        ("filePrio", &[("hash", V1_MULTI), ("id", "0|2"), ("priority", "7")], done(200)),
        ("setUploadLimit", &[("hashes", &both), ("limit", "1000")], done(200)),
        ("setLocation", &[("hashes", V1_MULTI), ("location", "/proc/x")], answer(409, "Cannot make save path")),
        ("setCategory", &[("hashes", &both), ("category", "nope")], answer(409, "Incorrect category name")),
        ("setCategory", &[("hashes", PRIVATE), ("category", "films")], done(200)),
        (
            "renameFile",
            &[("hash", V1_MULTI), ("oldPath", "multi/none"), ("newPath", "multi/q")],
            answer(409, "No such file: 'multi/none'."),
        ),
        (
            "editTracker",
            &[("hash", PRIVATE), ("url", "http://127.0.0.1:9/announce"), ("newUrl", "http://127.0.0.1:9/b")],
            done(204),
        ),
        ("addWebSeeds", &[("hash", V1_MULTI), ("urls", "http://127.0.0.1:9/a%2520b")], done(200)),
        (
            "editWebSeed",
            &[("hash", V1_MULTI), ("origUrl", "http://x/"), ("newUrl", "http://y/")],
            answer(409, "\"http://x/\" is not an existing URL"),
        ),
        ("topPrio", &[("hashes", V1_MULTI)], answer(409, "Torrent queueing must be enabled")),
        ("setSSLParameters", &[("hash", V1_MULTI)], answer(400, no_ssl)),
        ("export", &[("hash", "unknown")], done(404)),
        ("nothing", &[], answer(404, "Endpoint does not exist")),
    ] {
        assert_eq!(rig.text(&format!("torrents/{action}"), params).await, expected, "{action}");
    }

    let shown = rig.ok("torrents/info", &[("sort", "private"), ("includeFiles", "true"), ("tag", "z")]).await;
    let expected = object!({
        "name": "n e w", "comment": "co", "tags": "b, z", "category": "films/new", "up_limit": 1000, "size": 1040002,
        "state": "stoppedDL",
    });
    assert_eq!(same_keys(&shown[0], &expected), expected);
    let priorities: Vec<_> = shown[0]["files"].as_array().unwrap().iter().map(|file| &file["priority"]).collect();
    assert_eq!(priorities, [7, 1, 7, 1, 1]);
    let properties = rig.ok("torrents/properties", &[("hash", PRIVATE)]).await;
    let expected = object!({
        "name": "multi", "up_limit": 1000, "dl_limit": -1, "is_private": true, "private": true, "pieces_num": 16,
        "share_ratio": 0, "total_size": 1040002, "completion_date": -1, "comment": "private",
    });
    assert_eq!(same_keys(&properties, &expected), expected);
    assert_eq!(properties.as_object().unwrap().len(), 44);
    let seeds = rig.ok("torrents/webseeds", &[("hash", V1_MULTI)]).await;
    assert_eq!(seeds, object!([{"url": "http://127.0.0.1:9/a b"}]));
    let trackers = rig.ok("torrents/trackers", &[("hash", PRIVATE)]).await;
    assert_eq!([&trackers[0]["msg"], &trackers[3]["url"]], ["This torrent is private", "http://127.0.0.1:9/b"]);
    assert_eq!(rig.ok("torrents/tags", &[]).await, object!(["a2", "a10", "b", "z"]));
    let limits = rig.ok("torrents/uploadLimit", &[("hashes", &both)]).await;
    assert_eq!(limits, object!({V1_MULTI: 1000, PRIVATE: 1000, "unknown": -1}));

    let deletion = [("hashes", "all"), ("deleteFiles", "false")];
    assert_eq!(rig.text("torrents/delete", &deletion).await, done(200));
    assert_eq!(rig.ok("torrents/info", &[("sort", "nothing")]).await, object!([]));
    rig.core.shut_down().await;
}

/// The way of the dialog that adds a torrent: look at it, choose files, add it.
#[tokio::test(flavor = "multi_thread")]
async fn a_magnet_link_is_looked_at_and_then_downloaded() {
    let seed = tokio::task::spawn_blocking(|| Seed::start("magnet", 0)).await.unwrap().unwrap();
    let link = seed.magnet().unwrap();
    let rig = Rig::start("").await;
    assert_eq!(rig.text("torrents/fetchMetadata", &[("source", &link)]).await.0, 202);
    let shown = rig.until("torrents/fetchMetadata", &[("source", &link)], |status, _| status == 200).await;
    assert_eq!(shown["info"]["files"][4], object!({"length": 40000, "path": "multi/z.bin"}));
    let id = shown["hash"].as_str().unwrap();
    assert_eq!(rig.ok("torrents/count", &[]).await, 0);
    let (status, saved) = rig.send("torrents/saveMetadata", &request(&[("source", id)])).await;
    assert!(status == 200 && saved.starts_with(b"d"));

    let wrong = rig.text("torrents/add", &[("urls", &link), ("filePriorities", "1")]).await;
    assert_eq!(wrong, answer(400, "Length of filePriorities must equal number of files in torrent"));
    let options = [("urls", link.as_str()), ("filePriorities", "0,1,1,1,1"), ("stopped", "false")];
    assert_eq!(rig.ok("torrents/add", &options).await["added_torrent_ids"], object!([id]));
    let finished = rig.until("torrents/info", &[], |_, torrents| torrents[0]["progress"] == 1).await;
    // libtorrent counts a piece before it is on the disk.
    let file = Utf8PathBuf::from(finished[0]["save_path"].as_str().unwrap()).join("multi/z.bin");
    let deadline = Instant::now() + Duration::from_secs(30);
    while fs::metadata(&file).map_or(0, |metadata| metadata.len()) < 40000 {
        assert!(Instant::now() < deadline, "{file} is not complete");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let (status, content) = rig.send("torrents/downloadFile", &request(&[("hash", id), ("file", "multi/z.bin")])).await;
    assert_eq!((status, content.len()), (200, 40000));
    let refused = rig.text("torrents/downloadFile", &[("hash", id), ("file", "0")]).await;
    assert_eq!(refused, answer(409, "File not fully downloaded"));
    assert_eq!(rig.ok("torrents/pieceStates", &[("hash", id)]).await[15], 2);
    rig.core.shut_down().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_torrent_behind_a_url() {
    let folder = tempfile::tempdir().unwrap();
    // Whoever decodes the address once too often asks for a file that is not there.
    fs::write(folder.path().join("a%20b"), fixture("v1-multi")).unwrap();
    fs::write(folder.path().join("bad"), "no torrent").unwrap();
    let server = FileServer::start(folder.path().to_owned()).unwrap();
    let [good, bad] = ["a%2520b", "bad"].map(|name| format!("{}{name}", server.url));
    let rig = Rig::start("").await;

    assert_eq!(rig.text("torrents/fetchMetadata", &[("source", &good)]).await, answer(202, "{}"));
    let shown = rig.until("torrents/fetchMetadata", &[("source", &good)], |status, _| status == 200).await;
    assert_eq!(shown["hash"], V1_MULTI);
    rig.until("torrents/fetchMetadata", &[("source", &bad)], |status, _| status == 415).await;
    let reason = rig.text("torrents/fetchMetadata", &[("source", &bad)]).await.1;
    assert_eq!(reason, format!("'{bad}' is not a valid torrent file."));

    // The first is in the cache and the second downloads again.
    let urls = format!("{good}\n{bad}\nmissing");
    let expected =
        object!({"added_torrent_ids": [V1_MULTI], "failure_count": 1, "pending_count": 1, "success_count": 1});
    assert_eq!(rig.ok("torrents/add", &[("urls", &urls), ("stopped", "true")]).await, expected);
    rig.until("torrents/count", &[], |_, count| *count == 1).await;
    assert_eq!(rig.text("torrents/add", &[("urls", V1_MULTI)]).await, done(409));
    rig.core.shut_down().await;
}

/// The answers are upstream's.
#[tokio::test(flavor = "multi_thread")]
async fn limits_and_bans() {
    let rig = Rig::start("Session\\GlobalDLSpeedLimit=5\n").await;
    let limits = rig.ok("transfer/getSpeedLimits", &[]).await;
    assert_eq!(limits, object!({"alt_dl_limit": 10240, "alt_up_limit": 10240, "dl_limit": 5120, "up_limit": 0}));
    for (limit, shown) in [("-5", "0"), ("1", "1024"), ("1500", "1024"), ("5000000000", "705032192"), ("x", "0")] {
        assert_eq!(rig.text("transfer/setUploadLimit", &[("limit", limit)]).await, done(200));
        assert_eq!(rig.text("transfer/uploadLimit", &[]).await, answer(200, shown), "{limit}");
    }
    let invalid = answer(400, "'mode': invalid argument");
    for (mode, expected, shown) in [("-7", done(200), "1"), ("x", invalid, "1"), ("0", done(200), "0")] {
        assert_eq!(rig.text("transfer/setSpeedLimitsMode", &[("mode", mode)]).await, expected);
        assert_eq!(rig.text("transfer/speedLimitsMode", &[]).await, answer(200, shown));
    }
    let new = [("up_limit", "1"), ("dl_limit", "2049"), ("alt_up_limit", "x"), ("alt_dl_limit", "-4")];
    assert_eq!(rig.text("transfer/setSpeedLimits", &new).await, done(204));
    assert_eq!(rig.text("transfer/toggleSpeedLimitsMode", &[]).await, done(200));
    let limits = rig.ok("transfer/getSpeedLimits", &[]).await;
    assert_eq!(limits, object!({"alt_dl_limit": 0, "alt_up_limit": 0, "dl_limit": 2048, "up_limit": 1024}));
    assert_eq!(rig.text("transfer/downloadLimit", &[]).await, answer(200, "0"));
    assert_eq!(rig.text("transfer/banPeers", &[("peers", "1.2.3.4:5| [::1]:9 |junk")]).await, done(200));
    let banned = rig.context.config.settings.get("State/BannedIPs", Vec::<String>::new());
    assert_eq!(banned, ["1.2.3.4", "::1"]);
    assert_eq!(rig.text("transfer/pauseSession", &[]).await, done(204));
    rig.core.shut_down().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn messages_of_the_log() {
    let rig = Rig::start("").await;
    let log = &rig.context.config.log;
    let last = log.since(None).last().unwrap().id.to_string();
    log.add(LogKind::Warning, "careful");
    log.add(LogKind::Critical, "stop");
    for (last, kind, value, expected) in [
        (last.as_str(), "normal", "true", object!(["careful", "stop"])),
        (&last, "warning", "false", object!(["stop"])),
        (&last, "critical", "0", object!(["careful", "stop"])),
        ("9999", "normal", "true", object!([])),
    ] {
        let messages = rig.ok("log/main", &[("last_known_id", last), (kind, value)]).await;
        let texts: Value = messages.as_array().unwrap().iter().map(|message| message["message"].clone()).collect();
        assert_eq!(texts, expected, "{kind}={value}");
    }
    let all = rig.ok("log/main", &[("last_known_id", "-5")]).await;
    assert_eq!(all, rig.ok("log/main", &[]).await);
    assert_eq!([&all[0]["id"], &all.as_array().unwrap().last().unwrap()["type"]], [0, 8]);
    rig.core.shut_down().await;
}

/// The answers are upstream's.
#[tokio::test(flavor = "multi_thread")]
async fn values_of_clients_outlive_the_program() {
    let mut rig = Rig::start("").await;
    let data = r#"{"b":{"x":[1.50,null,"é/<"]},"a":1}"#;
    assert_eq!(rig.text("clientdata/store", &[("data", data)]).await, done(204));
    let file = rig.context.config.profile.directories.data.join("web_clientdata.json");
    assert_eq!(fs::read_to_string(&file).unwrap(), r#"{"a":1,"b":{"x":[1.5,null,"é/<"]}}"#);
    assert_eq!(rig.ok("clientdata/load", &[("keys", r#"["a","zz"]"#)]).await, object!({"a": 1}));
    let removal = r#"{"a":null,"zz":null,"b":{"k":null}}"#;
    assert_eq!(rig.text("clientdata/store", &[("data", removal)]).await, done(204));
    let too_much = format!(r#"{{"big":"{}"}}"#, "x".repeat(1_100_000));
    for (action, params, expected) in [
        ("load", &[("keys", "{}")][..], answer(400, "`keys` must be an array")),
        ("load", &[("keys", "[1]")], answer(400, "Items of `keys` must be strings")),
        ("load", &[("keys", "[tru]")], answer(400, "illegal value")),
        ("store", &[("data", "[]")], answer(400, "`data` must be an object")),
        ("store", &[], answer(400, "Missing required parameters: data")),
        ("store", &[("data", &too_much)], answer(409, "Total web client data must not be larger than 1048576 bytes")),
    ] {
        assert_eq!(rig.text(&format!("clientdata/{action}"), params).await, expected, "{action}");
    }
    rig.context.client_data = ClientData::default();
    assert_eq!(rig.ok("clientdata/load", &[]).await, object!({"b": {"k": null}}));
    fs::write(&file, "[]").unwrap();
    rig.context.client_data = ClientData::default();
    assert_eq!(rig.ok("clientdata/load", &[]).await, object!({}));
    let warning = rig.context.config.log.since(None).pop().unwrap().text;
    assert_eq!(warning, format!("Failed to load web client data. File: \"{file}\". Error: \"Invalid data format\""));
    rig.core.shut_down().await;
}
