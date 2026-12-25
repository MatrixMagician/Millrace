//! Records what upstream answers to the scenarios in `tests/parity/scenarios/api`.

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::scope;

use anyhow::{Context, Result, ensure};
use mr_parity::{Action, Scenario, Site, differences};
use serde_json::{Value, json};

use crate::parity::{IMAGE, RUN, runtime, text};
use crate::states::{SWARM, programs};
use crate::upstream::repo_root;

/// Where `tests/parity` appears in the container.
const PARITY: &str = "/parity";

/// The controllers that the scenarios cover.
const CONTROLLERS: &[&str] =
    &["app", "auth", "clientdata", "log", "rss", "search", "sync", "torrentcreator", "torrents", "transfer"];
/// How often a scenario may differ from its recording before the check fails. Some answers of upstream depend on how
/// busy the machine is, and a recording is wrong only if upstream never gives it.
const ATTEMPTS: usize = 3;
/// Needs a mail server.
const EXCLUDED: &[&str] = &["app/sendTestEmail"];

fn directory(kind: &str) -> PathBuf {
    repo_root().join("tests/parity").join(kind).join("api")
}

fn names_in(directory: &Path) -> Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    for entry in fs::read_dir(directory).with_context(|| directory.display().to_string())? {
        let path = entry?.path();
        if path.extension().is_some_and(|extension| extension == "json") {
            names.extend(path.file_stem().and_then(|name| name.to_str()).map(str::to_owned));
        }
    }
    Ok(names)
}

pub fn record(names: &[String], jobs: usize, check: bool) -> Result<()> {
    let all = names_in(&directory("scenarios"))?;
    if check {
        let stale: Vec<_> = names_in(&directory("recorded"))?.difference(&all).cloned().collect();
        ensure!(stale.is_empty(), "recorded, but no longer a scenario: {stale:?}");
    }
    let names: Vec<_> = if names.is_empty() { all.into_iter().collect() } else { names.to_vec() };
    let container = Container::start()?;
    let next = AtomicUsize::new(0);
    let failures = Mutex::new(Vec::new());
    scope(|threads| {
        for _ in 0..jobs.min(names.len()) {
            threads.spawn(|| {
                while let Some(name) = names.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let mut outcome = record_one(&container, name, check);
                    for _ in 1..if check { ATTEMPTS } else { 1 } {
                        let Err(error) = &outcome else { break };
                        println!("{name}: another attempt, because of this: {error:#}");
                        outcome = record_one(&container, name, check);
                    }
                    match outcome {
                        Ok(steps) => println!("{name}: {steps} answers"),
                        Err(error) => {
                            failures.lock().unwrap_or_else(|lock| lock.into_inner()).push(format!("{name}: {error:#}"))
                        }
                    }
                }
            });
        }
    });
    let failures = failures.into_inner().unwrap_or_else(|lock| lock.into_inner());
    ensure!(failures.is_empty(), "{} of {} scenarios failed:\n{}", failures.len(), names.len(), failures.join("\n"));
    Ok(())
}

fn record_one(container: &Container, name: &str, check: bool) -> Result<usize> {
    let scenario = Scenario::load(&directory("scenarios").join(name).with_extension("json"))?;
    let transcript = container.replay(name, &scenario)?;
    let steps = transcript["steps"].as_array().context("a transcript has steps")?;
    if let Some(error) = transcript["error"].as_str() {
        anyhow::bail!("{error}");
    }
    for step in steps {
        ensure!(step.get("waited in vain for").is_none(), "{step}");
    }
    let path = directory("recorded").join(name).with_extension("json");
    if check {
        let known = fs::read_to_string(&path).with_context(|| path.display().to_string())?;
        let differences = differences(&serde_json::from_str(&known)?, &transcript);
        ensure!(differences.is_empty(), "upstream differs from the recording:\n  {}", differences.join("\n  "));
    } else {
        fs::create_dir_all(directory("recorded"))?;
        let steps: Vec<_> = steps.iter().map(readable).collect();
        fs::write(&path, serde_json::to_string_pretty(&json!({"steps": steps}))? + "\n")?;
    }
    Ok(steps.len())
}

/// Puts the request before the answer.
fn readable(step: &Value) -> Value {
    let fields = ["do", "note", "status", "headers", "body"];
    fields.iter().filter_map(|name| Some(((*name).to_owned(), step.get(name)?.clone()))).collect()
}

/// Gives a scenario its own network, processes, `/profile` and `/tmp`, starts upstream and replays the scenario.
/// Upstream deletes `/tmp/.qBittorrent` when it ends, also if another one still uses it.
/// $0 is its name, $1 the port of the WebUI, $2 the script that runs upstream and
/// the others pairs of a suffix and a fixture for further settings files.
const ISOLATED: &str = r#"set -e
    rm -rf "/profiles/$0"
    mkdir -p /profile /profiles/$0/qBittorrent/config
    cat > /profiles/$0/qBittorrent/config/qBittorrent.conf
    name=$0; port=$1; script=$2; shift 2
    while [ $# -gt 0 ]; do cp "/parity/fixtures/$2" "/profiles/$name/qBittorrent/config/qBittorrent$1.conf"; shift 2; done
    exec unshare --mount --net --pid --fork --kill-child --mount-proc sh -ec '
        mount --bind /profiles/$0 /profile
        mount -t tmpfs tmpfs /tmp
        python3 -c "import fcntl, socket, struct
fcntl.ioctl(socket.socket(), 0x8914, struct.pack(\"16sH14s\", b\"lo\", 0x49, b\"\"))"
        /swarm/mr-fixtures /tmp/torrents-$0 http://127.0.0.1:9/announce /profile/content
        sh -c "$2" $1 > /profile/output 2>&1 &
        exec /swarm/mr-parity /parity/scenarios/api/$0.json /parity/fixtures
    ' $name "$port" "$script""#;

/// One container for all scenarios.
struct Container {
    runtime: String,
    name: String,
}

impl Container {
    fn start() -> Result<Self> {
        let container = Self { runtime: runtime()?, name: format!("millrace-parity-api-{}", std::process::id()) };
        let programs = programs("mr-parity")?;
        let parity = repo_root().join("tests/parity");
        // The profile that Docker applies on Ubuntu forbids the mounts in `ISOLATED`. Apple's `container`
        // has neither the profile nor the option.
        let is_apple = Path::new(&container.runtime).ends_with("container");
        let security: &[&str] = if is_apple { &[] } else { &["--security-opt", "apparmor=unconfined"] };
        let output = Command::new(&container.runtime)
            .args(["run", "--detach", "--name", &container.name, "--cap-add", "ALL"])
            .args(security)
            .args(["--cpus", "4", "--memory", "4g"])
            .args(["--volume", &format!("{}:{SWARM}", programs.display())])
            .args(["--volume", &format!("{}:{PARITY}", parity.display())])
            .args(["--entrypoint", "sleep", IMAGE, "infinity"])
            .output()?;
        ensure!(output.status.success(), "starting {IMAGE}: {}", text(&output));
        Ok(container)
    }

    fn replay(&self, name: &str, scenario: &Scenario) -> Result<Value> {
        let site = Site::upstream(Path::new(PARITY).join("fixtures"));
        let settings = mr_parity::settings(scenario, &site)?;
        let mut child = Command::new(&self.runtime)
            .args(["exec", "--interactive", &self.name, "sh", "-c", ISOLATED])
            .args([name, &site.ports.web.to_string(), RUN])
            .args(scenario.named_settings.iter().flat_map(|(suffix, fixture)| [suffix, fixture]))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        child.stdin.take().context("the input is piped")?.write_all(settings.as_bytes())?;
        let output = child.wait_with_output()?;
        ensure!(output.status.success(), "{}", text(&output));
        serde_json::from_slice(&output.stdout).context("the transcript is not JSON")
    }
}

impl Drop for Container {
    fn drop(&mut self) {
        for arguments in [&["stop", "--time", "1", self.name.as_str()][..], &["rm", self.name.as_str()][..]] {
            match Command::new(&self.runtime).args(arguments).output() {
                Ok(output) if output.status.success() => {}
                Ok(output) => eprintln!("{} {arguments:?}: {}", self.runtime, text(&output)),
                Err(error) => eprintln!("{} {arguments:?}: {error}", self.runtime),
            }
        }
    }
}

/// Lists what checklist 7.1 has and no scenario sends.
pub fn coverage() -> Result<()> {
    let mut sent = BTreeSet::new();
    for name in names_in(&directory("scenarios"))? {
        let scenario = Scenario::load(&directory("scenarios").join(&name).with_extension("json"))?;
        for step in &scenario.steps {
            let (Some(endpoint), Action::Request { path, .. }) = (step.action.endpoint(), &step.action) else {
                continue;
            };
            sent.insert(endpoint.to_owned());
            let in_path = path.split_once('?').map_or("", |(_, query)| query).split('&');
            let in_path = in_path.filter_map(|pair| pair.split_once('=')).map(|(parameter, _)| parameter);
            let parameters = in_path.chain(step.query.keys().chain(step.form.keys()).map(String::as_str));
            sent.extend(parameters.map(|parameter| format!("{endpoint}?{parameter}")));
        }
    }
    let checklist = fs::read_to_string(repo_root().join("docs/parity/7.1-web-api.md"))?;
    let listed: Vec<_> = checklist
        .lines()
        .filter_map(|line| line.strip_prefix("- [")?.split('`').nth(1))
        .filter(|item| item.split_once('/').is_some_and(|(controller, _)| CONTROLLERS.contains(&controller)))
        .filter(|item| !EXCLUDED.contains(item))
        .collect();
    ensure!(!listed.is_empty(), "checklist 7.1 lists nothing");
    let missing: Vec<_> = listed.iter().copied().filter(|item| !sent.contains(*item)).collect();
    ensure!(missing.is_empty(), "no scenario sends {} of {}:\n{}", missing.len(), listed.len(), missing.join("\n"));
    println!("the scenarios send all {} actions and parameters", listed.len());
    Ok(())
}
