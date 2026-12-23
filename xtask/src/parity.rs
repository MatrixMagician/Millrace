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
            ensure!(
                differences.is_empty(),
                "{action} differs from {}:\n{}",
                path.display(),
                differences.join("\n")
            );
        } else {
            fs::write(&path, text)?;
        }
        let keys = value.as_object().map_or(0, |object| object.len());
        println!("{action}: {keys} keys");
    }
    let preferences: Value = serde_json::from_str(&upstream.get("app/preferences")?)?;
    compare_with_inventory(&preferences)
}

/// The generated checklist 7.2 and the running program must name the same readable keys.
fn compare_with_inventory(preferences: &Value) -> Result<()> {
    let served: BTreeSet<&str> = preferences
        .as_object()
        .context("preferences is not an object")?
        .keys()
        .map(String::as_str)
        .collect();
    let checklist = fs::read_to_string(repo_root().join("docs/parity/7.2-preferences.md"))?;
    let listed: BTreeSet<&str> = checklist
        .lines()
        .filter(|line| !line.contains("Write only") && !line.contains("not in libtorrent 2.0.11"))
        .filter_map(|line| line.strip_prefix("- [")?.split('`').nth(1))
        .collect();
    let difference: Vec<_> = served.symmetric_difference(&listed).collect();
    ensure!(
        difference.is_empty(),
        "checklist 7.2 and the running upstream disagree on {difference:?}"
    );
    println!(
        "checklist 7.2 matches the running upstream on {} keys",
        served.len()
    );
    Ok(())
}

/// One line per top-level key whose value differs.
fn differences(known: &Value, actual: &Value) -> Vec<String> {
    let keys = |value: &Value| -> BTreeSet<String> {
        value
            .as_object()
            .into_iter()
            .flat_map(|object| object.keys().cloned())
            .collect()
    };
    keys(known)
        .union(&keys(actual))
        .filter(|key| known.get(key) != actual.get(key))
        .map(|key| {
            format!(
                "  {key}: recorded {:?}, now {:?}",
                known.get(key),
                actual.get(key)
            )
        })
        .collect()
}

/// Replaces values that change between runs. Upstream picks both listen ports at random for a
/// fresh profile, `--port` sets the WebUI port, and Debian updates change the library versions.
fn normalise(value: &mut Value) {
    const VOLATILE: &[&str] = &[
        "listen_port",
        "ssl_listen_port",
        "web_ui_port",
        "boost",
        "libtorrent",
        "openssl",
        "qt",
        "zlib",
    ];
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
        ensure!(
            output.status.success(),
            "starting {IMAGE}: {}",
            text(&output)
        );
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
        let logs = Command::new(&self.runtime)
            .args(["logs", &self.name])
            .output()?;
        bail!(
            "upstream did not answer within {BOOT_TIMEOUT:?}. Its log:\n{}",
            text(&logs)
        )
    }

    fn login(&mut self) -> Result<()> {
        let response = agent()
            .post(format!("{}/api/v2/auth/login", self.base))
            .send_form([("username", USER), ("password", PASSWORD)])?;
        ensure!(
            response.status().is_success(),
            "login returned {}",
            response.status()
        );
        let cookie = response
            .headers()
            .get("set-cookie")
            .context("login set no cookie")?;
        self.cookie = cookie
            .to_str()?
            .split(';')
            .next()
            .unwrap_or_default()
            .to_owned();
        Ok(())
    }

    fn get(&self, action: &str) -> Result<String> {
        let mut response = agent()
            .get(format!("{}/api/v2/{action}", self.base))
            .header("Cookie", &self.cookie)
            .call()?;
        ensure!(
            response.status().is_success(),
            "{action} returned {}",
            response.status()
        );
        Ok(response.body_mut().read_to_string()?)
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        for arguments in [
            &["stop", self.name.as_str()][..],
            &["rm", self.name.as_str()][..],
        ] {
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
    [&output.stdout[..], &output.stderr[..]]
        .map(String::from_utf8_lossy)
        .concat()
}

/// `MR_CONTAINER` or the first of Apple's `container`, `docker` and `podman` that has the image.
fn runtime() -> Result<String> {
    if let Ok(runtime) = std::env::var("MR_CONTAINER") {
        return Ok(runtime);
    }
    for runtime in ["container", "docker", "podman"] {
        let output = Command::new(runtime)
            .args(["image", "inspect", IMAGE])
            .output();
        if output.is_ok_and(|output| output.status.success()) {
            return Ok(runtime.to_owned());
        }
    }
    bail!("no container runtime has {IMAGE}. Build containers/upstream-nox.Containerfile first")
}

fn write_profile(profile: &Path) -> Result<()> {
    let salt = [7_u8; 16];
    let key = pbkdf2::pbkdf2_hmac_array::<sha2::Sha512, 64>(PASSWORD.as_bytes(), &salt, 100_000);
    let hash = format!(
        "{}:{}",
        BASE64_STANDARD.encode(salt),
        BASE64_STANDARD.encode(key)
    );
    let fixture = fs::read_to_string(repo_root().join("tests/parity/fixtures/qBittorrent.conf"))?;
    let directory = profile.join("qBittorrent/config");
    fs::create_dir_all(&directory)?;
    fs::write(
        directory.join("qBittorrent.conf"),
        fixture.replace("{password_hash}", &hash),
    )?;
    Ok(())
}
