//! Expected values come from upstream. `cargo xtask record-preferences` and `cargo xtask parity` record them.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use mr_config::{Profile, ProfileOptions, SettingsStore, Utf8PathBuf};
use mr_core::{Core, CoreConfig, Identity, Log, SessionSettings, WatchedFolders};
use mr_linguist::system_locale;
use mr_net::{Downloader, Services, Sites};
use mr_search::{SearchJobs, SearchPlugins};
use serde_json::{Map, Value, json};

use super::preferences::{self, Access, PREFERENCES};
use crate::WebConfig;
use crate::api::{ApiError, Body, Context, Request, parse};
use crate::json::to_bytes;
use crate::password::verify_password;

const RECORDING: &str = include_str!("../../../tests/recorded/preferences.json");
/// Upstream keeps an unknown number of these in memory and shows it until the next start. We show the
/// default at once, which is what upstream shows after it. With the count of the known numbers.
const SHOWN_UNTIL_RESTART: [(&str, i64); 6] = [
    ("disk_io_type", 4),
    ("disk_io_read_mode", 2),
    ("disk_io_write_mode", 3),
    ("utp_tcp_mixed_mode", 2),
    ("upload_slots_behavior", 2),
    ("upload_choking_algorithm", 3),
];
/// The session puts this list in order, and no session runs here.
const BANNED: (&str, &str) = ("banned_IPs", "State/BannedIPs");
/// The scheduler of upstream switches this.
const SPEED_MODE: &str = "BitTorrent/Session\\UseAlternativeGlobalSpeedLimit";
/// It has a random salt.
const PASSWORD: &str = "WebUI/Password_PBKDF2";

type Object = Map<String, Value>;

/// The recordings come from libtorrent 2.0. Upstream has two other defaults for newer versions, see the
/// constructor of `SessionImpl`.
fn recorded(text: &str) -> Value {
    let parts: Vec<u32> = mr_engine::versions().libtorrent.split('.').map(|part| part.parse().unwrap()).collect();
    let mut text = text.to_owned();
    if parts >= vec![2, 1, 0] {
        text = text.replace("disk_queue_size\": 1048576", "disk_queue_size\": 104857600");
        text = text.replace("DiskQueueSize\": \"1048576\"", "DiskQueueSize\": \"104857600\"");
    }
    if parts >= vec![2, 1, 3] {
        text = text.replace("request_queue_size\": 500", "request_queue_size\": 1500");
        text = text.replace("RequestQueueSize\": \"500\"", "RequestQueueSize\": \"1500\"");
    }
    serde_json::from_str(&text).unwrap()
}

fn object(value: &Value) -> Object {
    value.as_object().expect("the recording holds an object here").clone()
}

fn apply(state: &mut Object, changes: &Value) {
    for (key, value) in object(changes) {
        if value.is_null() {
            state.remove(&key)
        } else {
            state.insert(key, value)
        };
    }
}

/// The text of each entry of a settings file under `<section>/<name as written>`. An empty list is the
/// same as none.
fn entries(file: &str) -> BTreeMap<String, String> {
    let mut section = "";
    let mut entries = BTreeMap::new();
    for line in file.lines() {
        if let Some(name) = line.strip_prefix('[').and_then(|line| line.strip_suffix(']')) {
            section = name;
        } else if let Some((key, value)) = line.split_once('=').filter(|(_, value)| *value != "@Invalid()") {
            entries.insert(format!("{section}/{key}"), value.to_owned());
        }
    }
    entries
}

/// A profile whose paths are those of the recording.
struct Rig {
    _directory: tempfile::TempDir,
    profile: Profile,
    store: Arc<SettingsStore>,
    log: Arc<Log>,
    watched_folders: WatchedFolders,
    download_path: Utf8PathBuf,
}

impl Rig {
    fn new(settings: &str) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(directory.path().to_owned()).unwrap();
        let mut profile =
            Profile::open("test", &ProfileOptions { root: Some(root), ..ProfileOptions::default() }).unwrap();
        profile.directories.downloads = "/profile/qBittorrent/downloads".into();
        fs::write(profile.settings_path(), settings).unwrap();
        let store = Arc::new(SettingsStore::open(profile.settings_path()).unwrap());
        let log = Arc::new(Log::default());
        let watched_folders = WatchedFolders::load(&profile, &store, Arc::clone(&log));
        let mut rig =
            Self { _directory: directory, profile, store, log, watched_folders, download_path: Utf8PathBuf::default() };
        rig.reopen();
        rig
    }

    fn from_entries(settings: &Object) -> Self {
        let mut sections: BTreeMap<&str, String> = BTreeMap::new();
        for (key, value) in settings {
            let (section, name) = key.split_once('/').unwrap();
            *sections.entry(section).or_default() += &format!("{name}={}\n", value.as_str().unwrap());
        }
        Self::new(&sections.iter().map(|(name, lines)| format!("[{name}]\n{lines}\n")).collect::<String>())
    }

    /// As a new start of the program.
    fn reopen(&mut self) {
        self.store = Arc::new(SettingsStore::open(self.profile.settings_path()).unwrap());
        self.download_path = self.session_settings().default_paths().download;
        self.watched_folders = WatchedFolders::load(&self.profile, &self.store, Arc::clone(&self.log));
    }

    fn session_settings(&self) -> SessionSettings {
        SessionSettings::new(Arc::clone(&self.store), self.profile.directories.downloads.clone())
    }

    fn access(&self) -> Access<'_> {
        let Self { store, profile, watched_folders, download_path, .. } = self;
        Access { store, profile, watched_folders, download_path: download_path.clone() }
    }

    fn write(&mut self, request: &Object) -> Result<(), ApiError> {
        let outcome = preferences::write(&self.access(), request);
        // The session does the same.
        self.download_path = self.store.get("BitTorrent/Session/TempPath", self.download_path.clone());
        self.store.save().unwrap();
        outcome
    }

    /// The answer as a client gets it.
    fn read(&self) -> Object {
        object(&serde_json::from_slice(&to_bytes(preferences::read(&self.access()))).unwrap())
    }

    fn file(&self) -> BTreeMap<String, String> {
        entries(&fs::read_to_string(self.profile.settings_path()).unwrap())
    }

    fn watched(&self) -> Value {
        let file = self.profile.directories.config.join("watched_folders.json");
        fs::read(file).map_or_else(|_| json!({}), |bytes| serde_json::from_slice(&bytes).unwrap())
    }
}

#[track_caller]
fn assert_same<T: PartialEq + std::fmt::Debug>(
    what: &str,
    ours: impl IntoIterator<Item = (String, T)>,
    upstreams: impl IntoIterator<Item = (String, T)>,
    except: &[&str],
) {
    let collect = |items: BTreeMap<String, T>| -> BTreeMap<String, T> {
        items.into_iter().filter(|(key, _)| !except.contains(&key.as_str())).collect()
    };
    let (ours, upstreams) = (collect(ours.into_iter().collect()), collect(upstreams.into_iter().collect()));
    let keys: BTreeSet<_> = ours.keys().chain(upstreams.keys()).collect();
    let differences: Vec<_> = keys
        .into_iter()
        .filter(|key| ours.get(*key) != upstreams.get(*key))
        .map(|key| format!("{key}: ours {:?}, upstream's {:?}", ours.get(key), upstreams.get(key)))
        .collect();
    assert!(differences.is_empty(), "{what}\n{}", differences.join("\n"));
}

/// What upstream shows, without the numbers that it forgets at the next start.
fn lasting(shown: &Object, settings: &Object) -> Object {
    let mut lasting = shown.clone();
    for (name, count) in SHOWN_UNTIL_RESTART {
        if !(0..count).contains(&lasting[name].as_i64().unwrap()) {
            let default = matches!(name, "disk_io_read_mode" | "disk_io_write_mode" | "upload_choking_algorithm");
            lasting[name] = i32::from(default).into();
        }
    }
    if !settings.contains_key("Preferences/General\\Locale") {
        lasting["locale"] = system_locale().into();
    }
    lasting
}

/// The request as the recorder built it.
fn request(step: &Value, answer: &Object, first: &Object, not_in_every: &[Value]) -> Object {
    if let Some(text) = step["text"].as_str() {
        return parse::json(text).ok().and_then(|value| value.as_object().cloned()).unwrap_or_default();
    }
    if let Some(value) = step.get("every") {
        let keys = answer.keys().filter(|key| !not_in_every.contains(&json!(key)));
        return keys.map(|key| (key.clone(), value.clone())).collect();
    }
    match &step["request"] {
        Value::String(name) if name == "$answer" => answer.clone(),
        Value::String(name) if name == "$first" => first.clone(),
        fields => {
            let fill = |value: Value| {
                value.as_str().and_then(|text| answer.get(text.strip_prefix('$')?)).cloned().unwrap_or(value)
            };
            object(fields).into_iter().map(|(key, value)| (key, fill(value))).collect()
        }
    }
}

/// Every request of the recording leads to upstream's answers and upstream's settings file, and a new
/// start keeps them.
#[test]
fn requests_do_what_they_do_upstream() {
    let recording = recorded(RECORDING);
    let first = object(&recording["start"]["preferences"]);
    let (mut shown, mut settings) = (first.clone(), object(&recording["start"]["settings"]));
    let mut watched = recording["start"]["watched"].clone();
    let not_in_every = recording["not_in_every"].as_array().unwrap();
    let mut rig = Rig::from_entries(&settings);
    assert_same("at the start", rig.read(), lasting(&shown, &settings), &[]);

    let is_text = |value: Value| value.as_str().unwrap().to_owned();
    for step in recording["steps"].as_array().unwrap() {
        let about = step["about"].as_str().unwrap();
        let outcome = rig.write(&request(step, &shown, &first, not_in_every));
        let refusal = outcome.err().map(|error| format!("400 Bad Request: {error}"));
        assert_eq!(refusal.as_deref(), step["refused"].as_str(), "{about}");

        apply(&mut shown, &step["preferences"]);
        apply(&mut settings, &step["settings"]);
        assert_same(about, rig.read(), lasting(&shown, &settings), &[BANNED.0]);
        // Upstream saves what a refused request changed a little later, and so do we.
        if refusal.is_none() {
            let upstreams = settings.clone().into_iter().map(|(key, value)| (key, is_text(value)));
            let upstreams = upstreams.filter(|(_, value)| value != "@Invalid()");
            assert_same(about, rig.file(), upstreams, &[BANNED.1, SPEED_MODE, PASSWORD]);
        }
        watched = step.get("watched").unwrap_or(&watched).clone();
        assert_eq!(rig.watched(), watched, "{about}");

        if let Some(restarted) = step.get("restarted") {
            apply(&mut shown, &restarted["preferences"]);
            apply(&mut settings, &restarted["settings"]);
            rig = Rig::from_entries(&settings);
            fs::write(rig.profile.directories.config.join("watched_folders.json"), watched.to_string()).unwrap();
            rig.reopen();
            assert_same(&format!("{about} After a restart."), rig.read(), lasting(&shown, &settings), &[]);
        }
    }
}

/// Upstream's answer on the profile of the parity harness.
#[test]
fn the_fixture_reads_as_upstream_reads_it() {
    let fixture = include_str!("../../../../../tests/parity/fixtures/qBittorrent.conf");
    let answer = include_str!("../../../../../tests/parity/recorded/app_preferences.json");
    let rig = Rig::new(fixture);
    // The program does this when it brings an old profile up to date.
    rig.store.set("BitTorrent/Session/QueueingSystemEnabled", &true);
    let volatile = ["listen_port", "ssl_listen_port", "web_ui_port"];
    let ours = rig.read();
    for name in volatile {
        assert!(ours[name].is_u64(), "{name}");
    }
    assert_same("the fixture", ours, object(&recorded(answer)), &volatile);
}

/// Review correction C4.
#[test]
fn some_preferences_go_one_way() {
    let rig = Rig::new("");
    let readable: BTreeSet<_> = rig.read().into_iter().map(|(name, _)| name).collect();
    let names: BTreeSet<_> = PREFERENCES.iter().map(|preference| preference.name.to_owned()).collect();
    assert_eq!(names.len(), PREFERENCES.len(), "a name appears twice");
    let write_only: Vec<_> = names.difference(&readable).collect();
    assert_eq!(write_only, ["web_ui_password"]);

    let mut rig = rig;
    let read_only = ["add_trackers_url_list", "current_interface_name", "web_ui_api_key"];
    let before = rig.read();
    rig.write(&read_only.into_iter().map(|name| (name.to_owned(), json!("new"))).collect()).unwrap();
    assert_eq!(rig.read(), before);
}

/// The recorder leaves these out, because upstream crashes or stops to answer.
#[test]
fn preferences_that_upstream_cannot_be_asked_about() {
    for (name, key) in [
        ("web_ui_port", "WebUI/Port"),
        ("socket_send_buffer_size", "BitTorrent/Session\\SocketSendBufferSize"),
        ("socket_receive_buffer_size", "BitTorrent/Session\\SocketReceiveBufferSize"),
        ("file_pool_size", "BitTorrent/Session\\FilePoolSize"),
    ] {
        let mut rig = Rig::new("");
        rig.write(&object(&json!({name: 2048}))).unwrap();
        assert_eq!(rig.file()[key], "2048");
        rig.reopen();
        assert_eq!(rig.read()[name], 2048);
    }
    let mut rig = Rig::new("");
    rig.write(&object(&json!({"use_https": true, "web_ui_password": "long password"}))).unwrap();
    assert_eq!(rig.file()["WebUI/HTTPS\\Enabled"], "true");
    assert!(rig.file()[PASSWORD].starts_with("\"@ByteArray("), "{}", rig.file()[PASSWORD]);
    rig.reopen();
    assert_eq!(rig.read()["use_https"], true);
    assert!(verify_password(&rig.store.get(PASSWORD, Vec::new()), "long password"));
}

/// The recordings come from libtorrent 2.0, which does not have this type. Upstream stores nothing for a type
/// that it does not know.
#[test]
fn libtorrent_2_1_has_one_more_type_of_disk_io() {
    let mut rig = Rig::new("");
    rig.write(&object(&json!({"disk_io_type": 4}))).unwrap();
    let is_new = !mr_engine::versions().libtorrent.starts_with("2.0.");
    let expected = if is_new { (json!(4), "PreadPwrite") } else { (json!(0), "") };
    let file = rig.file();
    assert_eq!((rig.read()["disk_io_type"].clone(), &*file["BitTorrent/Session\\DiskIOType"]), expected);
}

/// The session has defaults of its own. One that differs from ours shows up here, because spelling out
/// every default must not change what the session does.
#[test]
fn the_session_has_the_same_defaults() {
    let recording = recorded(RECORDING);
    let is_full = |step: &&Value| step["about"].as_str().unwrap().starts_with("A valid new value");
    let other_values = &recording["steps"].as_array().unwrap().iter().find(is_full).unwrap()["request"];

    let ports = "[BitTorrent]\nSession\\Port=1\nSession\\SSL\\Port=2\n";
    let untouched = Rig::new(ports);
    let mut spelled_out = Rig::new(ports);
    let defaults = spelled_out.read();
    spelled_out.write(&object(other_values)).unwrap();
    // Without a proxy the session looks at no other proxy setting.
    spelled_out.write(&defaults).unwrap();
    assert!(spelled_out.file().len() > 190, "{}", spelled_out.file().len());
    assert_same("shown", spelled_out.read(), defaults, &[]);

    let describe = |rig: &Rig| {
        let settings = rig.session_settings();
        let mut all: BTreeMap<String, String> =
            settings.engine_settings().into_iter().map(|(name, value)| (name, format!("{value:?}"))).collect();
        for (name, value) in [
            ("options", format!("{:?}", settings.session_options())),
            ("limits", format!("{:?}", settings.load_limits())),
            ("paths", format!("{:?}", settings.default_paths())),
            ("share limits", format!("{:?}", settings.share_limits())),
            ("alternative limits", format!("{:?}", settings.speed_limits(true))),
            ("auto TMM", format!("{:?}", settings.auto_tmm_by_default())),
            ("category paths", format!("{:?}", settings.category_paths_in_manual_mode())),
            ("category change", format!("{:?}", settings.leave_auto_tmm_on_category_change())),
            ("category path change", format!("{:?}", settings.leave_auto_tmm_on_category_path_change())),
            ("default path change", format!("{:?}", settings.leave_auto_tmm_on_default_path_change())),
            ("database", format!("{:?}", settings.uses_database())),
            ("extension", format!("{:?}", settings.append_extension())),
            ("unwanted folder", format!("{:?}", settings.unwanted_folder())),
            ("preallocate", format!("{:?}", settings.preallocate())),
            ("queueing", format!("{:?}", settings.queueing())),
            ("stopped", format!("{:?}", settings.add_stopped())),
            ("queue top", format!("{:?}", settings.add_to_queue_top())),
            ("stop condition", format!("{:?}", settings.stop_condition())),
            ("layout", format!("{:?}", settings.content_layout())),
            ("merge trackers", format!("{:?}", settings.merge_trackers())),
            ("recheck", format!("{:?}", settings.recheck_on_completion())),
            ("paused", format!("{:?}", settings.start_paused())),
            ("refresh", format!("{:?}", settings.refresh_interval_ms())),
            ("save", format!("{:?}", settings.save_interval_minutes())),
            ("statistics", format!("{:?}", settings.statistics_interval_minutes())),
            ("shutdown", format!("{:?}", settings.shutdown_timeout_seconds())),
            ("connections", format!("{:?}", settings.max_connections_per_torrent())),
            ("uploads", format!("{:?}", settings.max_uploads_per_torrent())),
            ("excluded names", format!("{:?}", settings.excluded_names().is_some())),
            ("trackers", format!("{:?}", settings.additional_trackers().len())),
            ("reannounce", format!("{:?}", settings.reannounces_on_address_change())),
            ("IP filter", format!("{:?}", settings.ip_filter_file())),
            ("LAN", format!("{:?}", settings.ignores_limits_on_lan())),
            ("uTP", format!("{:?}", settings.limits_utp())),
        ] {
            all.insert(name.to_owned(), value);
        }
        all
    };
    assert_same("in the session", describe(&spelled_out), describe(&untouched), &[]);
}

/// The controller on a running session.
struct Live {
    context: Context,
    core: Core,
    stopped: Arc<AtomicBool>,
    directory: tempfile::TempDir,
}

impl Live {
    async fn start() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(directory.path().to_owned()).unwrap();
        let options = ProfileOptions { root: Some(root), ..ProfileOptions::default() };
        let profile = Arc::new(Profile::open("test", &options).unwrap());
        let text = "[Network]\nPortForwardingEnabled=false\n[BitTorrent]\nSession\\DHTEnabled=false\nSession\\LSDEnabled=false\nSession\\Port=0\nSession\\SSL\\Port=0\n";
        fs::write(profile.settings_path(), text).unwrap();
        let settings = Arc::new(SettingsStore::open(profile.settings_path()).unwrap());
        let log = Arc::new(Log::default());
        let downloader = Downloader::new(Arc::clone(&settings));
        let core = Core::start(CoreConfig {
            profile: Arc::clone(&profile),
            settings: Arc::clone(&settings),
            log: Arc::clone(&log),
            identity: Identity { fingerprint: "-MR0000-".to_owned(), user_agent: "test".to_owned() },
            downloader: downloader.clone(),
            torrenting_port: None,
        })
        .await
        .unwrap();
        let stopped = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&stopped);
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
            launch_time: 1_700_000_000,
            apply_log_settings: Box::new(|| ()),
            shut_down: Box::new(move || stop.store(true, Ordering::SeqCst)),
            temporary_password: None,
        };
        let context = Context::new(Arc::new(config));
        Self { context, core, stopped, directory }
    }

    async fn ask(&self, action: &str, params: &[(&str, &str)]) -> Result<Body, ApiError> {
        let params = params.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect();
        let request = Request { params, ..Request::default() };
        super::run(action, &self.context, &request).await.map(|answer| answer.body)
    }

    async fn json(&self, action: &str, params: &[(&str, &str)]) -> Value {
        match self.ask(action, params).await {
            Ok(Body::Json(value)) => serde_json::from_slice(&to_bytes(value)).unwrap(),
            other => panic!("{action} answered {other:?}"),
        }
    }

    async fn set(&self, preferences: &Value) -> Result<Body, ApiError> {
        self.ask("setPreferences", &[("json", &preferences.to_string())]).await
    }

    /// libtorrent acts on settings a moment later.
    async fn set_and_wait(&self, preferences: Value) {
        assert_eq!(self.set(&preferences).await, nothing());
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(self.context.call(|_| ()).await, Ok(()), "the session has ended");
    }

    fn file(&self) -> BTreeMap<String, String> {
        entries(&fs::read_to_string(self.context.config.profile.settings_path()).unwrap())
    }

    fn logs(&self, text: &str) -> bool {
        self.context.config.log.since(None).iter().any(|message| message.text == text)
    }
}

fn nothing() -> Result<Body, ApiError> {
    Ok(Body::Text(String::new()))
}

fn full_request(recording: &Value) -> (Object, &Value) {
    let is_full = |step: &&Value| step["about"].as_str().unwrap().starts_with("A valid new value");
    let step = recording["steps"].as_array().unwrap().iter().find(is_full).unwrap();
    (object(&step["request"]), step)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_running_session_takes_over_every_preference() {
    let recording = recorded(RECORDING);
    let (mut request, step) = full_request(&recording);
    // Without a node of the DHT, because this looks up its name.
    request.insert("dht".to_owned(), false.into());
    let live = Live::start().await;
    assert_eq!(live.set(&request.into()).await, nothing());

    let mut upstreams = object(&recording["start"]["preferences"]);
    apply(&mut upstreams, &step["preferences"]);
    let ours = object(&live.json("preferences", &[]).await);
    assert_same("shown", ours, upstreams, &["dht", "web_ui_port"]);
    assert_eq!(live.file()["State/BannedIPs"], step["settings"]["State/BannedIPs"].as_str().unwrap());

    for text in [
        "Local Peer Discovery support: ON",
        "Encryption support: FORCED",
        "Anonymous mode: ON",
        "Rejected invalid IP address range while applying the list of banned IP addresses. IP range: \"nonsense\"",
    ] {
        assert!(live.logs(text), "{text}");
    }
    let status = live.context.config.core.view().status.clone();
    assert_eq!((status.download_limit, status.upload_limit), (102_400, 51_200));
    live.core.shut_down().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_request_changes_what_came_before() {
    let live = Live::start().await;
    let refusal = live.set(&json!({"dl_limit": 2048, "web_ui_username": "ab", "web_ui_max_auth_fail_count": 9})).await;
    assert_eq!(refusal, Err(ApiError::BadParams("WebUI username must be at least 3 characters long".to_owned())));
    assert_eq!(live.context.config.core.view().status.download_limit, 2048);
    let shown = live.json("preferences", &[]).await;
    assert_eq!((&shown["dl_limit"], &shown["web_ui_max_auth_fail_count"]), (&json!(2048), &json!(5)));
    assert_eq!(
        live.ask("setPreferences", &[]).await,
        Err(ApiError::BadParams("Missing required parameters: json".to_owned()))
    );
    live.core.shut_down().await;
}

/// Without a path of its own, unfinished files follow the save path at the next start only.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_save_path_leaves_unfinished_files_where_they_are() {
    let live = Live::start().await;
    let before = live.json("preferences", &[]).await["temp_path"].clone();
    let new = live.context.config.profile.directories.downloads.join("moved");
    live.set(&json!({"save_path": "moved", "temp_path": before})).await.unwrap();
    let shown = live.json("preferences", &[]).await;
    assert_eq!((&shown["save_path"], &shown["temp_path"]), (&json!(new.as_str()), &before));
    assert_eq!(live.ask("defaultSavePath", &[]).await, Ok(Body::Text(new.into_string())));
    assert!(!live.file().contains_key("BitTorrent/Session\\TempPath"));
    live.core.shut_down().await;
}

/// Upstream's process ends on this one.
#[tokio::test(flavor = "multi_thread")]
async fn a_negative_file_pool_does_not_end_the_program() {
    let live = Live::start().await;
    live.set_and_wait(json!({"file_pool_size": -5})).await;
    assert_eq!(live.json("preferences", &[]).await["file_pool_size"], -5);
    live.core.shut_down().await;
}

/// And on each new size here.
#[tokio::test(flavor = "multi_thread")]
async fn new_buffer_sizes_behind_a_proxy_do_not_end_the_program() {
    let live = Live::start().await;
    let proxy = json!({
        "proxy_type": "SOCKS5", "proxy_ip": "127.0.0.9", "proxy_bittorrent": true, "proxy_peer_connections": true,
    });
    live.set_and_wait(proxy).await;
    live.set_and_wait(json!({"socket_receive_buffer_size": 4096})).await;
    live.set_and_wait(json!({"proxy_bittorrent": false, "socket_send_buffer_size": 4096})).await;
    live.set_and_wait(json!({"socket_send_buffer_size": 0, "socket_receive_buffer_size": 0})).await;
    live.core.shut_down().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn versions_and_the_end_of_the_program() {
    let live = Live::start().await;
    assert_eq!(live.ask("version", &[]).await, Ok(Body::Text("v5.3.1".to_owned())));
    assert_eq!(live.ask("webapiVersion", &[]).await, Ok(Body::Text("2.16.2".to_owned())));
    assert_eq!(live.json("processInfo", &[]).await, json!({"launch_time": 1_700_000_000}));
    let upstreams = include_str!("../../../../../tests/parity/recorded/app_buildInfo.json");
    let mut names: Vec<_> = object(&recorded(upstreams)).into_iter().map(|(name, _)| name).collect();
    names.push("millrace".to_owned());
    names.sort();
    let info = object(&live.json("buildInfo", &[]).await);
    assert_eq!(info.keys().collect::<Vec<_>>(), names.iter().collect::<Vec<_>>());
    assert_eq!((&info["qt"], &info["bitness"], &info["platform"]), (&json!("6.6.0"), &json!(64), &json!("linux")));
    let is_version = |name: &str| info[name].as_str().unwrap().split('.').filter(|part| !part.is_empty()).count() >= 3;
    assert!(["libtorrent", "boost", "openssl", "millrace"].into_iter().all(is_version), "{info:?}");

    assert_eq!(live.ask("sendTestEmail", &[]).await, nothing());
    assert_eq!(live.ask("nothing", &[]).await, Err(ApiError::NotFound("Endpoint does not exist".to_owned())));
    assert_eq!(live.ask("shutdown", &[]).await, nothing());
    assert!(!live.stopped.load(Ordering::SeqCst), "the answer comes first");
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(live.stopped.load(Ordering::SeqCst));
    live.core.shut_down().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn api_keys_come_and_go() {
    let live = Live::start().await;
    let shown = async || live.json("preferences", &[]).await["web_ui_api_key"].clone();
    let key = live.json("rotateAPIKey", &[]).await["apiKey"].clone();
    assert!(key.as_str().is_some_and(|key| key.starts_with("qbt_") && key.len() == 32), "{key}");
    assert_eq!((shown().await, live.file()["WebUI/APIKey"].as_str()), (key.clone(), key.as_str().unwrap()));
    assert_ne!(live.json("rotateAPIKey", &[]).await["apiKey"], key);
    assert_eq!(live.ask("deleteAPIKey", &[]).await, Ok(Body::None));
    assert_eq!((shown().await, live.file()["WebUI/APIKey"].as_str()), (json!(""), ""));
    live.core.shut_down().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cookies_are_replaced_as_a_whole() {
    let live = Live::start().await;
    let cookies = json!([
        {"name": "a", "domain": "example.org", "path": "/", "value": "1", "expirationDate": 4_000_000_000_i64},
        {"name": "b", "value": 5},
        {"name": "c", "expirationDate": "soon"},
    ]);
    assert_eq!(live.ask("setCookies", &[("cookies", &format!(" {cookies} "))]).await, nothing());
    let cookie = |name: &str, domain: &str, path: &str, value: &str, date: i64| json!({"name": name, "domain": domain, "path": path, "value": value, "expirationDate": date});
    let all = json!([
        cookie("a", "example.org", "/", "1", 4_000_000_000),
        cookie("b", "", "", "", -1),
        cookie("c", "", "", "", 0),
    ]);
    assert_eq!(live.json("cookies", &[]).await, all);
    for (text, error) in
        [("{}", "cookies must be array"), ("[1]", ""), ("[", "unterminated array"), ("", "illegal value")]
    {
        assert_eq!(live.ask("setCookies", &[("cookies", text)]).await, Err(ApiError::BadParams(error.to_owned())));
    }
    assert_eq!(live.json("cookies", &[]).await, all);
    live.core.shut_down().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn folders_and_free_space() {
    let live = Live::start().await;
    let root = Utf8PathBuf::from_path_buf(live.directory.path().join("shown")).unwrap();
    fs::create_dir_all(root.join("folder")).unwrap();
    fs::write(root.join("file"), "12345").unwrap();
    fs::write(root.join(".hidden"), "").unwrap();
    std::os::unix::fs::symlink(root.join("folder"), root.join("link")).unwrap();
    std::os::unix::fs::symlink("/nowhere", root.join("broken")).unwrap();
    let list = async |params: &[(&str, &str)]| {
        let mut entries = live.json("getDirectoryContent", params).await.as_array().unwrap().clone();
        entries.sort_by_key(Value::to_string);
        entries
    };
    let path = root.as_str();
    let paths = |names: &[&str]| names.iter().map(|name| json!(root.join(name).as_str())).collect::<Vec<_>>();
    assert_eq!(list(&[("dirPath", &format!("{path}//"))]).await, paths(&["file", "folder", "link"]));
    assert_eq!(list(&[("dirPath", path), ("mode", "dirs")]).await, paths(&["folder", "link"]));
    assert_eq!(list(&[("dirPath", path), ("mode", "files")]).await, paths(&["file"]));
    let details = list(&[("dirPath", path), ("mode", "files"), ("withMetadata", "true")]).await;
    assert_eq!(
        (&details[0]["name"], &details[0]["type"], &details[0]["size"]),
        (&json!("file"), &json!("file"), &json!(5))
    );
    assert!(details[0]["last_modification_date"].as_i64().is_some_and(|date| date > 1_700_000_000), "{details:?}");
    let details = list(&[("dirPath", path), ("mode", "dirs"), ("withMetadata", "true")]).await;
    assert_eq!((&details[0]["type"], details[0].get("size")), (&json!("dir"), None));

    let bad = |text: &str| Err(ApiError::BadParams(text.to_owned()));
    for (params, error) in [
        (&[][..], bad("Missing required parameters: dirPath")),
        (&[("dirPath", "")], bad("Invalid directory path")),
        (&[("dirPath", ":/")], bad("Invalid directory path")),
        (&[("dirPath", "relative")], bad("Invalid directory path")),
        (&[("dirPath", "/nowhere"), ("mode", "x")], Err(ApiError::NotFound("Directory does not exist".to_owned()))),
        (&[("dirPath", "/"), ("mode", "")], bad("Invalid mode, allowed values: all, dirs, files")),
    ] {
        assert_eq!(live.ask("getDirectoryContent", params).await, error);
    }

    let space = async |path: &str| match live.ask("getFreeSpaceAtPath", &[("path", path)]).await {
        Ok(Body::Text(text)) => text.parse::<i64>().unwrap(),
        other => panic!("{other:?}"),
    };
    assert!(space(path).await > 0);
    assert!(space(root.join("not/there/yet").as_str()).await > 0);
    assert_eq!((space("").await, space("not-there").await), (-1, -1));
    live.core.shut_down().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn network_interfaces() {
    let live = Live::start().await;
    let interfaces = live.json("networkInterfaceList", &[]).await;
    assert!(interfaces.as_array().unwrap().contains(&json!({"name": "lo", "value": "lo"})), "{interfaces}");
    let addresses = async |name: &str| live.json("networkInterfaceAddressList", &[("iface", name)]).await;
    let of_lo = addresses("lo").await;
    assert_eq!(of_lo[0], "127.0.0.1");
    let all = addresses("").await;
    assert!(of_lo.as_array().unwrap().iter().all(|address| all.as_array().unwrap().contains(address)), "{all}");
    assert_eq!(addresses("nope0").await, json!([]));
    live.core.shut_down().await;
}
