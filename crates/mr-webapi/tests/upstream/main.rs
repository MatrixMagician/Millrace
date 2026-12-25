//! Sends the requests in `cases.json` to the WebUI and compares its answers and its log with those that
//! `record.py` got from upstream.

mod client;

use std::collections::BTreeMap;
use std::fs;
use std::net::TcpListener;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use mr_config::{Profile, ProfileOptions, SettingsStore, Utf8Path, Utf8PathBuf};
use mr_core::{Core, CoreConfig, Identity, Log, LogKind, WatchedFolders};
use mr_net::{Downloader, Services, Sites};
use mr_search::{SearchJobs, SearchPlugins};
use mr_webapi::{ApiError, WebConfig, WebUi, WebUiStatus};
use regex::Regex;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::task::JoinSet;

use client::{Answers, Client, normalise};

const HERE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/upstream");
/// "parity-harness", as in `record.py`.
const PASSWORD: &str = "BwcHBwcHBwcHBwcHBwcHBw==:\
    qtUwKauIbYfdR5LzK553lCcfpO17JIFmPPZAQMhcjlfau5zWWdFyURF867n2x9anyPbgi4IAOXQjQfgXylSLHw==";

#[derive(Deserialize)]
struct Group {
    name: String,
    settings: Vec<String>,
    #[serde(default)]
    files: BTreeMap<String, String>,
    #[serde(default)]
    links: BTreeMap<String, String>,
    requests: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    #[serde(default)]
    wait: f32,
    raw: Option<String>,
    #[serde(default)]
    head: Vec<String>,
    #[serde(default)]
    body: String,
}

#[derive(Deserialize)]
struct Recorded {
    name: String,
    results: Vec<Answers>,
    log: Vec<String>,
}

fn read_json<T: for<'a> Deserialize<'a>>(name: &str) -> Result<T> {
    let text = fs::read_to_string(Path::new(HERE).join(name)).with_context(|| name.to_owned())?;
    serde_json::from_str(&text).with_context(|| name.to_owned())
}

/// The WebUI on a profile of its own.
struct Instance {
    web: WebUi,
    core: Core,
    settings: Arc<SettingsStore>,
    log: Arc<Log>,
    port: u16,
    root: Utf8PathBuf,
    _directory: tempfile::TempDir,
}

impl Instance {
    /// `settings` are lines of the section `WebUI` and of sections behind it.
    async fn start(settings: &str) -> Result<Self> {
        let directory = tempfile::tempdir()?;
        let root = Utf8PathBuf::try_from(directory.path().canonicalize()?)?;
        let port = mr_swarm::free_port()?;
        let options = ProfileOptions { root: Some(root.join("profile")), ..Default::default() };
        let profile = Arc::new(Profile::open("test", &options)?);
        let settings =
            settings.replace("{password}", PASSWORD).replace("{here}", HERE).replace("{root}", root.as_str());
        let text = format!(
            "[Network]\nPortForwardingEnabled=false\n[BitTorrent]\nSession\\DHTEnabled=false\nSession\\LSDEnabled=false\nSession\\Port=0\n[WebUI]\nPort={port}\n{settings}\n"
        );
        fs::write(profile.settings_path(), text)?;
        let settings = Arc::new(SettingsStore::open(profile.settings_path())?);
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
        .await?;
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
        .await?;
        let search =
            SearchPlugins::new(Arc::clone(&settings), Arc::clone(&log), downloader.clone(), &profile.directories.data);
        let search = SearchJobs::load(search, Arc::clone(&settings), Arc::clone(&log), &profile.directories.data);
        let web = WebUi::new(WebConfig {
            is_enabled_by_default: true,
            launch_time: 0,
            core: core.handle.clone(),
            watched_folders: WatchedFolders::load(&profile, &settings, Arc::clone(&log)),
            settings: Arc::clone(&settings),
            profile,
            log: Arc::clone(&log),
            downloader,
            services,
            rss,
            search,
            upstream_version: "5.3.1",
            upstream_api_version: "2.16.2",
            apply_log_settings: Box::new(|| ()),
            shut_down: Box::new(|| ()),
            temporary_password: Some("temporary".to_owned()),
        });
        web.start().await;
        Ok(Self { web, core, settings, log, port, root, _directory: directory })
    }

    async fn stop(self) {
        self.web.stop().await;
        self.core.shut_down().await;
    }

    fn client(&self) -> Client {
        Client::new(self.port)
    }

    /// The lines about the WebUI, in the form of `recorded.json`.
    fn web_log(&self) -> Vec<String> {
        let messages = self.log.since(None).into_iter().filter(|message| message.text.contains("Web"));
        let line = |kind: LogKind, text: &str| {
            let kind = match kind {
                LogKind::Normal => 'N',
                LogKind::Info => 'I',
                LogKind::Warning => 'W',
                LogKind::Critical => 'C',
            };
            format!(
                "{kind} {}",
                text.lines()
                    .next()
                    .unwrap_or_default()
                    .replace(&self.port.to_string(), "{port}")
                    .replace(self.root.as_str(), "{root}")
            )
        };
        messages.map(|message| line(message.kind, &message.text)).collect()
    }
}

/// The folder of an alternative WebUI.
fn place_files(root: &Utf8Path, group: &Group) -> Result<()> {
    for (name, text) in &group.files {
        let file = root.join(name);
        fs::create_dir_all(file.parent().context("a file has a parent")?)?;
        fs::write(file, client::to_latin1(text))?;
    }
    for (name, target) in &group.links {
        std::os::unix::fs::symlink(target, root.join(name))?;
    }
    if !group.files.is_empty() {
        fs::create_dir(root.join("translations"))?;
        fs::copy(Path::new(HERE).join("webui_xx.qm"), root.join("translations/webui_xx.qm"))?;
    }
    Ok(())
}

/// Adds the torrent of `record.py` with its content. Returns its ID.
async fn add_torrent(instance: &Instance) -> Result<String> {
    const FILES: [(&str, &str); 3] = [("ten.txt", "0123456789"), ("empty.bin", ""), ("\u{e9}\u{4e2d}.mkv", "m")];
    let content = instance.root.join("files");
    fs::create_dir(&content)?;
    for (name, text) in FILES {
        fs::write(content.join(name), text)?;
    }
    let torrent = client::from_latin1(&fs::read(Path::new(HERE).join("downloads.torrent"))?);
    let body = format!(
        "--b\r\nContent-Disposition: form-data; name=\"savepath\"\r\n\r\n{}\r\n\
         --b\r\nContent-Disposition: form-data; name=\"t\"; filename=\"t\"\r\n\r\n{torrent}\r\n--b--\r\n",
        instance.root
    );
    let head = "POST /api/v2/torrents/add HTTP/1.1\r\nHost: a\r\nContent-Type: multipart/form-data; boundary=b";
    let length = body.chars().count();
    let mut client = instance.client();
    let added = client.send(&format!("{head}\r\nContent-Length: {length}\r\n\r\n{body}")).await?;
    let ids = Regex::new("[0-9a-f]{40}")?;
    let id = ids.find(&added.answers[0].body).with_context(|| format!("{added:?}"))?.as_str().to_owned();
    let deadline = Instant::now() + Duration::from_secs(20);
    let request = format!("GET /api/v2/torrents/downloadFile?hash={id}&file=0 HTTP/1.1\r\nHost: a\r\n\r\n");
    while client.send(&request).await?.status() != Some(200) {
        ensure!(Instant::now() < deadline, "the torrent is not complete");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Ok(id)
}

async fn replay(group: Group, recorded: Recorded) -> Result<Vec<String>> {
    // The translations are read at the start, and the folder is known only then.
    let folder = tempfile::tempdir()?;
    let root = Utf8PathBuf::try_from(folder.path().canonicalize()?)?;
    place_files(&root, &group)?;
    let mut instance = Instance::start(&group.settings.join("\n").replace("{root}", root.as_str())).await?;
    instance.root = root;
    let mut client = instance.client();
    if group.name == "https" {
        client.trust(&fs::read(Path::new(HERE).join("cert.pem"))?)?;
    }
    let torrent = if group.name == "downloads" { add_torrent(&instance).await? } else { String::new() };
    let is_custom = group.name.starts_with("custom-ui");
    let mut differences = Vec::new();
    ensure!(group.requests.len() == recorded.results.len(), "{}: run record.py again", group.name);
    for (case, expected) in group.requests.iter().zip(recorded.results) {
        tokio::time::sleep(Duration::from_secs_f32(case.wait)).await;
        let request = case.encode().replace("{torrent}", &torrent);
        let is_static = !is_custom && !request.contains(" /api/");
        let answers = normalise(client.send(&request).await?, is_static, instance.port);
        let expected = expected.without_oddities();
        if answers != expected {
            differences.push(format!("{}: {request:?}\n  upstream {expected:?}\n  ours     {answers:?}", group.name));
        }
    }
    let log = instance.web_log();
    if log != recorded.log {
        let first = log.iter().zip(&recorded.log).position(|(ours, upstreams)| ours != upstreams);
        let from = first.unwrap_or(log.len().min(recorded.log.len()));
        let (ours, upstreams) = (&log[from..], &recorded.log[from..]);
        differences.push(format!("{}\n  upstream {upstreams:#?}\n  ours     {ours:#?}", group.name));
    }
    instance.stop().await;
    Ok(differences)
}

impl Case {
    fn encode(&self) -> String {
        if let Some(raw) = &self.raw {
            return raw.clone();
        }
        let mut head = self.head.clone();
        let has_length = head.iter().any(|line| line.to_lowercase().starts_with("content-length"));
        if !self.body.is_empty() && !has_length {
            head.push(format!("Content-Length: {}", self.body.chars().count()));
        }
        format!("{}\r\n\r\n{}", head.join("\r\n"), self.body)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn answers_as_upstream_does() -> Result<()> {
    let groups: Vec<Group> = read_json("cases.json")?;
    let recorded: Vec<Recorded> = read_json("recorded.json")?;
    ensure!(groups.iter().map(|group| &group.name).eq(recorded.iter().map(|group| &group.name)), "run record.py again");
    let mut running = JoinSet::new();
    for (group, recorded) in groups.into_iter().zip(recorded) {
        running.spawn(replay(group, recorded));
    }
    let mut differences = Vec::new();
    while let Some(result) = running.join_next().await {
        differences.extend(result??);
    }
    ensure!(differences.is_empty(), "{} differences\n{}", differences.len(), differences.join("\n"));
    Ok(())
}

/// Changes nothing itself. The server then reads what the tests have changed.
const RELOAD: &str = "POST /api/v2/app/setPreferences HTTP/1.1\r\nHost: a\r\n\
    Content-Type: application/x-www-form-urlencoded\r\nContent-Length: 7\r\n\r\njson={}";
const PAGE: &str = "GET /robots.txt HTTP/1.1\r\nHost: a\r\n\r\n";

#[derive(Deserialize)]
struct RecordedFiles {
    types: BTreeMap<String, [String; 2]>,
    hashes: BTreeMap<String, String>,
}

/// Every file in every language, byte for byte.
#[tokio::test(flavor = "multi_thread")]
async fn serves_the_same_files_as_upstream() -> Result<()> {
    let recorded: RecordedFiles = read_json("recorded_files.json")?;
    let instance = Instance::start("LocalHostAuth=false\nSessionsCountLimit=0").await?;
    let mut client = instance.client();
    let mut different = Vec::new();
    for (locale, expected) in &recorded.hashes {
        instance.settings.set("Preferences/General/Locale", locale);
        client.send(RELOAD).await?;
        let mut digest = Sha256::new();
        let mut cache_id = None;
        for (file, [kind, caching]) in &recorded.types {
            let path = file.split_once('/').context("a file is private or public")?.1;
            let answer = client.fetch(path).await?;
            ensure!(answer.header("content-type") == kind, "{file}: {:?}", answer.header("content-type"));
            ensure!(answer.header("cache-control") == caching, "{file}: {:?}", answer.header("cache-control"));
            let mut body = answer.body;
            if kind.starts_with("text/") {
                let text = String::from_utf8(body)?;
                // The first file has it in its links to scripts.
                let id = cache_id.get_or_insert_with(|| {
                    let rest = text.split_once("?v=").map_or("", |(_, rest)| rest);
                    rest.split('"').next().unwrap_or_default().to_owned()
                });
                ensure!(!id.is_empty(), "{file} has no cache ID");
                body = text.replace(id.as_str(), "${CACHEID}").into_bytes();
            }
            digest.update(file);
            digest.update(b"\0");
            digest.update(body);
        }
        let hash: String = digest.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
        if hash != *expected {
            different.push(locale);
        }
    }
    instance.stop().await;
    ensure!(different.is_empty(), "not as upstream: {different:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn follows_the_settings() -> Result<()> {
    let instance = Instance::start("LocalHostAuth=false").await?;
    let listening = |port| WebUiStatus::Listening { url: format!("http://localhost:{port}") };
    assert_eq!(instance.web.status(), listening(instance.port));

    let mut client = instance.client();
    let mut open = client.connect().await?;
    let busy_port = mr_swarm::free_port()?;
    let busy = TcpListener::bind(("::", busy_port))?;
    instance.settings.set("WebUI/Port", &busy_port);
    assert_eq!(client.send_on(&mut open, RELOAD).await?.status(), Some(200));
    let failure = format!("Unable to bind to IP: *, port: {busy_port}. Reason: The bound address is already in use");
    assert_eq!(instance.web.status(), WebUiStatus::Failed(failure));
    assert!(client.connect().await.is_err(), "the old address is closed");

    // The open connection still works, and the next change tries again.
    drop(busy);
    instance.settings.set("WebUI/CustomHTTPHeadersEnabled", &true);
    instance.settings.set("WebUI/CustomHTTPHeaders", &"X-New: yes".to_owned());
    client.send_on(&mut open, RELOAD).await?;
    assert_eq!(instance.web.status(), listening(busy_port));
    let mut moved = Client::new(busy_port);
    assert_eq!(moved.fetch("robots.txt").await?.header("x-new"), "yes");

    // HTTPS counts for new connections only.
    instance.settings.set("WebUI/HTTPS/Enabled", &true);
    instance.settings.set("WebUI/HTTPS/CertificatePath", &format!("{HERE}/cert.pem"));
    instance.settings.set("WebUI/HTTPS/KeyPath", &format!("{HERE}/key.pem"));
    let answers = client.send_on(&mut open, RELOAD).await?;
    assert_eq!(answers.status(), Some(200));
    assert_eq!(instance.web.status(), WebUiStatus::Listening { url: format!("https://localhost:{busy_port}") });
    moved.trust(&fs::read(Path::new(HERE).join("cert.pem"))?)?;
    assert_eq!(moved.fetch("robots.txt").await?.status, "HTTP/1.1 200 OK");

    instance.settings.set("WebUI/Enabled", &false);
    client.send_on(&mut open, RELOAD).await?;
    assert_eq!(instance.web.status(), WebUiStatus::Disabled);
    assert!(moved.connect().await.is_err());
    instance.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn the_window_can_change_the_settings() -> Result<()> {
    let instance = Instance::start("LocalHostAuth=false").await?;
    instance.core.handle.restored().await;
    let preferences = instance.web.preferences();
    assert_eq!(preferences.read().await?["web_ui_port"], instance.port);

    // The server moves although no client asked for it, and settings that are no preferences count as well.
    let port = mr_swarm::free_port()?;
    instance.settings.set("WebUI/CustomHTTPHeaders", &"X-New: yes".to_owned());
    let changes = serde_json::json!({ "web_ui_port": port, "web_ui_use_custom_http_headers_enabled": true });
    preferences.change(changes.as_object().context("an object")?.clone()).await?;
    let listening = WebUiStatus::Listening { url: format!("http://localhost:{port}") };
    assert_eq!(preferences.web_status(), listening);
    assert_eq!(Client::new(port).fetch("robots.txt").await?.header("x-new"), "yes");
    let saved = fs::read_to_string(instance.root.join("profile/test/config/test.conf"))?;
    assert!(saved.contains(&format!("Port={port}")), "{saved}");

    let refused = serde_json::json!({ "web_ui_username": "ab" });
    let outcome = preferences.change(refused.as_object().context("an object")?.clone()).await;
    let text = "WebUI username must be at least 3 characters long".to_owned();
    assert_eq!(outcome, Err(ApiError::BadParams(text)));

    let key = preferences.renew_api_key(true).await?;
    assert!(mr_webapi::is_valid_api_key(&key));
    assert_eq!(preferences.read().await?["web_ui_api_key"], key);
    assert_eq!(preferences.renew_api_key(false).await?, "");
    instance.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn connections_end_when_nobody_needs_them() -> Result<()> {
    let instance = Instance::start("").await?;
    let mut client = instance.client();
    let is_closed = async |request: &str| -> Result<bool> { Ok(instance.client().send(request).await?.closed) };
    assert!(is_closed("GET /robots.txt HTTP/1.1\r\nHost: a\r\nConnection: close\r\n\r\n").await?);
    assert!(is_closed("GET /robots.txt HTTP/1.0\r\nHost: a\r\n\r\n").await?);
    assert!(!is_closed("GET /robots.txt HTTP/1.0\r\nHost: a\r\nConnection: keep-alive\r\n\r\n").await?);

    let start = Instant::now();
    let (mut silent, mut slow) = (client.connect().await?, client.connect().await?);
    client.send_on(&mut slow, PAGE).await?;
    let (silent, slow) = tokio::join!(silent.closed(), slow.closed_after("GET / HTTP/1.1\r\n"));
    silent?;
    slow?;
    let idle = start.elapsed();
    assert!((7..10).contains(&idle.as_secs()), "{idle:?}");

    // One too many is closed at once, and there is room again as soon as others leave.
    let mut open = Vec::new();
    for _ in 0..500 {
        open.push(client.connect().await?);
    }
    let start = Instant::now();
    client.connect().await?.closed().await?;
    assert!(start.elapsed() < Duration::from_secs(5));
    assert_eq!(client.send_on(&mut open[499], PAGE).await?.status(), Some(200));
    drop(open);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(client.send(PAGE).await?.status(), Some(200));

    let mut last = client.connect().await?;
    client.send_on(&mut last, PAGE).await?;
    instance.stop().await;
    last.closed().await
}

#[tokio::test(flavor = "multi_thread")]
async fn many_guesses_at_once_do_not_get_around_the_ban() -> Result<()> {
    let instance = Instance::start("Password_PBKDF2=\"@ByteArray({password})\"\nMaxAuthenticationFailCount=3").await?;
    let body = "username=admin&password=wrong";
    let head = "POST /api/v2/auth/login HTTP/1.1\r\nHost: a\r\nContent-Type: application/x-www-form-urlencoded";
    let request = format!("{head}\r\nContent-Length: {}\r\n\r\n{body}", body.len());
    let mut guesses = JoinSet::new();
    for _ in 0..12 {
        let (mut client, request) = (instance.client(), request.clone());
        guesses.spawn(async move { client.send(&request).await });
    }
    let mut refused = Vec::new();
    while let Some(answers) = guesses.join_next().await {
        refused.extend(answers??.status());
    }
    refused.sort_unstable();
    assert_eq!(refused, [vec![401; 3], vec![403; 9]].concat());
    instance.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_temporary_password_counts_until_there_is_another() -> Result<()> {
    let instance = Instance::start("").await?;
    let mut client = instance.client();
    let mut log_in = async |password: &str| -> Result<Option<u16>> {
        let body = format!("username=admin&password={password}");
        let head = "POST /api/v2/auth/login HTTP/1.1\r\nHost: a\r\nContent-Type: application/x-www-form-urlencoded";
        Ok(client.send(&format!("{head}\r\nContent-Length: {}\r\n\r\n{body}", body.len())).await?.status())
    };
    assert_eq!(log_in("temporary").await?, Some(204));
    let reload = &RELOAD.replacen("Host: a", "Host: a\r\nCookie: {cookie}", 1);
    instance.settings.set("WebUI/Password_PBKDF2", &PASSWORD.as_bytes().to_vec());
    let mut session = instance.client();
    session.log_in("temporary").await?;
    session.send(reload).await?;
    assert_eq!(log_in("temporary").await?, Some(401));
    assert_eq!(log_in("parity-harness").await?, Some(204));

    instance.settings.remove("WebUI/Password_PBKDF2");
    session.send(reload).await?;
    assert_eq!(instance.web.status(), WebUiStatus::Failed("Credentials are not set".to_owned()));
    instance.stop().await;
    Ok(())
}
