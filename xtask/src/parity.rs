//! Boots the upstream reference in a container, logs in and records Web API responses.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::thread::sleep;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, prelude::BASE64_STANDARD};
use serde_json::Value;

use crate::upstream::repo_root;

const IMAGE: &str = "millrace-upstream-nox:5.3.1";
const USER: &str = "admin";
const PASSWORD: &str = "parity-harness";
const BOOT_TIMEOUT: Duration = Duration::from_secs(60);

pub fn run(port: u16, check: bool) -> Result<()> {
    let upstream = Instance::boot(port)?;
    let version = upstream.get("app/version")?;
    ensure!(version == "v5.3.1", "upstream reports {version:?}");

    let recorded = repo_root().join("tests/parity/recorded");
    for action in ["app/preferences", "app/buildInfo"] {
        let mut value: Value = serde_json::from_str(&upstream.get(action)?)?;
        normalise(&mut value);
        let text = serde_json::to_string_pretty(&value)? + "\n";
        let path = recorded.join(format!("{}.json", action.replace('/', "_")));
        if check {
            let known: Value = serde_json::from_str(&fs::read_to_string(&path)?)?;
            let differences = differences(&known, &value);
            ensure!(differences.is_empty(), "{action} differs from {}:\n{}", path.display(), differences.join("\n"));
        } else {
            fs::write(&path, text)?;
        }
        let keys = value.as_object().map_or(0, |object| object.len());
        println!("{action}: {keys} keys");
    }
    let preferences: Value = serde_json::from_str(&upstream.get("app/preferences")?)?;
    compare_with_inventory(&preferences)
}

/// Has upstream save one torrent of every kind with varied options, and keeps the profile it wrote
/// as the corpus for `mr-core`'s resume data tests.
pub fn record_profile(port: u16) -> Result<()> {
    let upstream = Instance::boot(port)?;
    let post = |action: &str, fields: &[(&str, &str)]| upstream.post(action, fields);
    post(
        "torrents/createCategory",
        &[("category", "films"), ("savePath", "/data/films"), ("downloadPathEnabled", "true")],
    )?;
    post("torrents/createCategory", &[("category", "films/old \u{e9}"), ("savePath", ""), ("ratioLimit", "1.5")])?;
    post("torrents/createCategory", &[("category", "plain"), ("savePath", ""), ("downloadPathEnabled", "false")])?;

    let options: &[&[(&str, &str)]] = &[
        &[("stopped", "true"), ("category", "films"), ("tags", "b,A10,a2"), ("autoTMM", "true")],
        &[
            ("stopped", "true"),
            ("savepath", "/data/one"),
            ("rename", "Renamed \u{4e2d}"),
            ("contentLayout", "Subfolder"),
        ],
        &[("stopped", "true"), ("contentLayout", "NoSubfolder"), ("ratioLimit", "2.25"), ("seedingTimeLimit", "90")],
        &[("stopped", "false"), ("forced", "true"), ("sequentialDownload", "true"), ("firstLastPiecePrio", "true")],
        &[("stopped", "true"), ("downloadPath", "/data/part"), ("useDownloadPath", "true"), ("savepath", "/data/full")],
        &[("stopped", "true"), ("dlLimit", "10240"), ("upLimit", "20480")],
        &[("stopped", "false"), ("inactiveSeedingTimeLimit", "-1"), ("shareLimitAction", "RemoveWithContent")],
        &[("stopped", "false"), ("stopCondition", "MetadataReceived"), ("shareLimitsMode", "MatchAll")],
    ];
    let fixtures = repo_root().join("tests/parity/fixtures/torrents");
    let mut torrents: Vec<_> = fs::read_dir(&fixtures)?.collect::<std::io::Result<_>>()?;
    torrents.sort_by_key(std::fs::DirEntry::file_name);
    ensure!(!torrents.is_empty(), "no torrents in {}", fixtures.display());
    for (torrent, options) in torrents.iter().zip(options.iter().cycle()) {
        upstream.add_torrent(&fs::read(torrent.path())?, options)?;
    }
    let magnet =
        "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=only+a+magnet&tr=http://127.0.0.1:9/announce";
    post(
        "torrents/add",
        &[("urls", magnet), ("stopped", "false"), ("stopCondition", "MetadataReceived"), ("tags", "x")],
    )?;

    let expected = torrents.len() + 1;
    let deadline = Instant::now() + BOOT_TIMEOUT;
    let infos = loop {
        let infos: Vec<Value> = serde_json::from_str(&upstream.get("torrents/info")?)?;
        if infos.len() == expected {
            break infos;
        }
        ensure!(Instant::now() < deadline, "upstream has {} of {expected} torrents", infos.len());
        sleep(Duration::from_millis(200));
    };
    post("torrents/setComment", &[("hashes", infos[0]["hash"].as_str().unwrap_or_default()), ("comment", "edited")])?;
    let private = infos.iter().find(|info| info["private"] == true).context("no private torrent")?;
    let private = private["hash"].as_str().unwrap_or_default();
    post("torrents/filePrio", &[("hash", private), ("id", "0|2"), ("priority", "0")])?;
    post("torrents/filePrio", &[("hash", private), ("id", "1"), ("priority", "7")])?;
    post("torrents/renameFile", &[("hash", private), ("oldPath", "multi/z.bin"), ("newPath", "multi/new name.bin")])?;
    sleep(Duration::from_secs(1));
    // A clean exit saves everything.
    post("app/shutdown", &[])?;
    upstream.wait_until_stopped()?;

    let corpus = repo_root().join("crates/mr-core/tests/corpus/upstream-profile");
    if corpus.exists() {
        fs::remove_dir_all(&corpus)?;
    }
    let base = upstream.profile.join("qBittorrent");
    let backup = base.join("data/BT_backup");
    for entry in fs::read_dir(&backup)? {
        let name = entry?.file_name();
        copy_new(&backup.join(&name), &corpus.join("data/BT_backup").join(name))?;
    }
    for name in ["qBittorrent.conf", "categories.json"] {
        copy_new(&base.join("config").join(name), &corpus.join("config").join(name))?;
    }
    let mut summary: Vec<Value> = infos;
    summary.sort_by_key(|info| info["hash"].as_str().unwrap_or_default().to_owned());
    for info in &mut summary {
        let kept = [
            "hash",
            "name",
            "category",
            "tags",
            "save_path",
            "download_path",
            "auto_tmm",
            "force_start",
            "seq_dl",
            "f_l_piece_prio",
        ];
        *info = kept.iter().map(|key| ((*key).to_owned(), info[*key].clone())).collect();
    }
    fs::write(corpus.join("torrents.json"), serde_json::to_string_pretty(&summary)? + "\n")?;
    println!("recorded {expected} torrents");
    Ok(())
}

fn copy_new(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to.parent().context("a corpus file has a parent")?)?;
    fs::copy(from, to).with_context(|| format!("copying {}", from.display()))?;
    Ok(())
}

/// The generated checklist 7.2 and the running program must name the same readable keys.
fn compare_with_inventory(preferences: &Value) -> Result<()> {
    let served: BTreeSet<&str> =
        preferences.as_object().context("preferences is not an object")?.keys().map(String::as_str).collect();
    let checklist = fs::read_to_string(repo_root().join("docs/parity/7.2-preferences.md"))?;
    let listed: BTreeSet<&str> = checklist
        .lines()
        .filter(|line| !line.contains("Write only") && !line.contains("not in libtorrent 2.0.11"))
        .filter_map(|line| line.strip_prefix("- [")?.split('`').nth(1))
        .collect();
    let difference: Vec<_> = served.symmetric_difference(&listed).collect();
    ensure!(difference.is_empty(), "checklist 7.2 and the running upstream disagree on {difference:?}");
    println!("checklist 7.2 matches the running upstream on {} keys", served.len());
    Ok(())
}

/// One line per top-level key whose value differs.
fn differences(known: &Value, actual: &Value) -> Vec<String> {
    let keys = |value: &Value| -> BTreeSet<String> {
        value.as_object().into_iter().flat_map(|object| object.keys().cloned()).collect()
    };
    keys(known)
        .union(&keys(actual))
        .filter(|key| known.get(key) != actual.get(key))
        .map(|key| format!("  {key}: recorded {:?}, now {:?}", known.get(key), actual.get(key)))
        .collect()
}

/// Replaces values that change between runs. Upstream picks both listen ports at random for a
/// fresh profile, `--port` sets the WebUI port, and Debian updates change the library versions.
fn normalise(value: &mut Value) {
    const VOLATILE: &[&str] =
        &["listen_port", "ssl_listen_port", "web_ui_port", "boost", "libtorrent", "openssl", "qt", "zlib"];
    if let Some(object) = value.as_object_mut() {
        for key in VOLATILE {
            if let Some(value) = object.get_mut(*key) {
                *value = Value::from("<volatile>");
            }
        }
    }
}

/// A running container with a fresh profile. Dropping it removes the container and the profile.
struct Instance {
    runtime: String,
    name: String,
    profile: PathBuf,
    base: String,
    cookie: String,
}

impl Instance {
    fn boot(port: u16) -> Result<Self> {
        let name = format!("millrace-parity-{port}");
        let profile = repo_root().join("target/parity").join(&name);
        if profile.exists() {
            fs::remove_dir_all(&profile)?;
        }
        write_profile(&profile)?;
        let mut instance = Self {
            runtime: runtime()?,
            name,
            profile,
            base: format!("http://127.0.0.1:{port}"),
            cookie: String::new(),
        };
        // The WebUI rejects a Host header whose port is not its own, so both sides use one port.
        let output = Command::new(&instance.runtime)
            .args(["run", "--detach", "--name", &instance.name])
            .arg("--publish")
            .arg(format!("127.0.0.1:{port}:{port}"))
            .arg("--volume")
            .arg(format!("{}:/profile", instance.profile.display()))
            .args([IMAGE, "--profile=/profile", "--confirm-legal-notice"])
            .arg(format!("--webui-port={port}"))
            .output()?;
        ensure!(output.status.success(), "starting {IMAGE}: {}", text(&output));
        instance.wait_until_ready()?;
        instance.login()?;
        Ok(instance)
    }

    fn wait_until_ready(&self) -> Result<()> {
        let deadline = Instant::now() + BOOT_TIMEOUT;
        while Instant::now() < deadline {
            if agent().get(&self.base).call().is_ok() {
                return Ok(());
            }
            sleep(Duration::from_millis(200));
        }
        let logs = Command::new(&self.runtime).args(["logs", &self.name]).output()?;
        bail!("upstream did not answer within {BOOT_TIMEOUT:?}. Its log:\n{}", text(&logs))
    }

    fn login(&mut self) -> Result<()> {
        let response = agent()
            .post(format!("{}/api/v2/auth/login", self.base))
            .send_form([("username", USER), ("password", PASSWORD)])?;
        ensure!(response.status().is_success(), "login returned {}", response.status());
        let cookie = response.headers().get("set-cookie").context("login set no cookie")?;
        self.cookie = cookie.to_str()?.split(';').next().unwrap_or_default().to_owned();
        Ok(())
    }

    fn get(&self, action: &str) -> Result<String> {
        let mut response =
            agent().get(format!("{}/api/v2/{action}", self.base)).header("Cookie", &self.cookie).call()?;
        ensure!(response.status().is_success(), "{action} returned {}", response.status());
        Ok(response.body_mut().read_to_string()?)
    }

    fn post(&self, action: &str, fields: &[(&str, &str)]) -> Result<()> {
        let request = agent().post(format!("{}/api/v2/{action}", self.base)).header("Cookie", &self.cookie);
        let mut response = request.send_form(fields.iter().copied())?;
        let body = response.body_mut().read_to_string()?;
        ensure!(response.status().is_success(), "{action} returned {}: {body}", response.status());
        Ok(())
    }

    fn add_torrent(&self, torrent: &[u8], options: &[(&str, &str)]) -> Result<()> {
        const BOUNDARY: &str = "millrace-parity";
        let mut body = Vec::new();
        for (name, value) in options {
            let part = format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n");
            body.extend(part.into_bytes());
        }
        let head = format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"torrents\"; filename=\"a.torrent\"\r\nContent-Type: application/x-bittorrent\r\n\r\n"
        );
        body.extend(head.into_bytes());
        body.extend(torrent);
        body.extend(format!("\r\n--{BOUNDARY}--\r\n").into_bytes());
        let request = agent().post(format!("{}/api/v2/torrents/add", self.base)).header("Cookie", &self.cookie);
        let mut response =
            request.header("Content-Type", format!("multipart/form-data; boundary={BOUNDARY}")).send(&body)?;
        let text = response.body_mut().read_to_string()?;
        ensure!(response.status().is_success(), "torrents/add returned {}: {text}", response.status());
        Ok(())
    }

    fn wait_until_stopped(&self) -> Result<()> {
        let deadline = Instant::now() + BOOT_TIMEOUT;
        while agent().get(&self.base).call().is_ok() {
            ensure!(Instant::now() < deadline, "upstream did not stop");
            sleep(Duration::from_millis(200));
        }
        // The WebUI closes before the last files are written. The container ends after them.
        while Command::new(&self.runtime).args(["exec", &self.name, "true"]).output()?.status.success() {
            ensure!(Instant::now() < deadline, "the container did not stop");
            sleep(Duration::from_millis(200));
        }
        Ok(())
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        for arguments in [&["stop", self.name.as_str()][..], &["rm", self.name.as_str()][..]] {
            match Command::new(&self.runtime).args(arguments).output() {
                Ok(output) if output.status.success() => {}
                Ok(output) => eprintln!("{} {arguments:?}: {}", self.runtime, text(&output)),
                Err(error) => eprintln!("{} {arguments:?}: {error}", self.runtime),
            }
        }
        if let Err(error) = fs::remove_dir_all(&self.profile) {
            eprintln!("removing {}: {error}", self.profile.display());
        }
    }
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .into()
}

fn text(output: &Output) -> String {
    [&output.stdout[..], &output.stderr[..]].map(String::from_utf8_lossy).concat()
}

/// `MR_CONTAINER` or the first of Apple's `container`, `docker` and `podman` that has the image.
fn runtime() -> Result<String> {
    if let Ok(runtime) = std::env::var("MR_CONTAINER") {
        return Ok(runtime);
    }
    for runtime in ["container", "docker", "podman"] {
        let output = Command::new(runtime).args(["image", "inspect", IMAGE]).output();
        if output.is_ok_and(|output| output.status.success()) {
            return Ok(runtime.to_owned());
        }
    }
    bail!("no container runtime has {IMAGE}. Build containers/upstream-nox.Containerfile first")
}

fn write_profile(profile: &Path) -> Result<()> {
    let salt = [7_u8; 16];
    let key = pbkdf2::pbkdf2_hmac_array::<sha2::Sha512, 64>(PASSWORD.as_bytes(), &salt, 100_000);
    let hash = format!("{}:{}", BASE64_STANDARD.encode(salt), BASE64_STANDARD.encode(key));
    let fixture = fs::read_to_string(repo_root().join("tests/parity/fixtures/qBittorrent.conf"))?;
    let directory = profile.join("qBittorrent/config");
    fs::create_dir_all(&directory)?;
    fs::write(directory.join("qBittorrent.conf"), fixture.replace("{password_hash}", &hash))?;
    Ok(())
}
