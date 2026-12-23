//! Records the states that upstream reports for the steps in `tests/parity/scenarios/torrent-states.json`.

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::thread::{scope, sleep};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, ensure};
use serde_json::{Map, Value, json};

use crate::parity::Instance;
use crate::upstream::repo_root;

const PATIENCE: Duration = Duration::from_secs(40);
/// How long a state must last to count.
const SETTLED: Duration = Duration::from_secs(2);
/// How long a state that should pass must last to count.
const STUCK: Duration = Duration::from_secs(5);
/// Where the test programs from `containers/run cargo build -p mr-swarm` appear in the container.
pub const SWARM: &str = "/swarm";

type Scenarios = Map<String, Value>;

pub fn record(port: u16) -> Result<()> {
    let tests = repo_root().join("tests/parity");
    let mut groups: Map<String, Value> =
        serde_json::from_str(&fs::read_to_string(tests.join("scenarios/torrent-states.json"))?)?;
    let mut failures = Vec::new();
    scope(|threads| -> Result<()> {
        let mut ports = port..;
        let mut running = Vec::new();
        for (settings, scenarios) in &mut groups {
            let scenarios: &mut Scenarios = scenarios.as_object_mut().context("a group is an object")?;
            for (name, steps) in scenarios {
                let port = ports.next().context("ports do not run out")?;
                running.push(threads.spawn(move || {
                    let steps = steps.as_array_mut().context("a scenario is a list")?;
                    Scenario::run(settings, port, steps).with_context(|| format!("scenario {name:?}"))
                }));
            }
        }
        for thread in running {
            if let Err(error) = thread.join().map_err(|_| anyhow!("a scenario panicked"))? {
                failures.push(format!("{error:#}"));
            }
        }
        Ok(())
    })?;
    ensure!(failures.is_empty(), "nothing was written, because these scenarios failed:\n{}", failures.join("\n"));
    let path = tests.join("recorded/torrent-states.json");
    fs::write(&path, serde_json::to_string_pretty(&groups)? + "\n")?;
    println!("recorded {}", path.display());
    Ok(())
}

struct Scenario {
    upstream: Instance,
    seeder: Option<Child>,
    last: String,
}

impl Drop for Scenario {
    fn drop(&mut self) {
        if let Some(seeder) = &mut self.seeder {
            // It ends when its input closes.
            drop(seeder.stdin.take());
            let _ = seeder.wait();
        }
    }
}

impl Scenario {
    fn run(settings: &str, port: u16, steps: &mut [Value]) -> Result<()> {
        let programs = programs("mr-seeder")?;
        let settings = format!("[BitTorrent]\nSession\\RefreshInterval=250\n{settings}\n");
        let upstream = Instance::boot_with(port, &settings, &[(&programs, SWARM)])?;
        upstream.exec(&[
            &format!("{SWARM}/mr-fixtures"),
            "/profile/torrents",
            "http://127.0.0.1:9/announce",
            "/profile/content",
        ])?;
        let mut scenario = Self { upstream, seeder: None, last: String::new() };
        for step in steps {
            let action = step["do"].as_str().context("a step has an action")?.to_owned();
            scenario.act(&action, step).with_context(|| format!("step {action:?}"))?;
            scenario.last = scenario.settle(action == "wait").with_context(|| format!("step {action:?}"))?;
            step["state"] = json!(scenario.last);
        }
        Ok(())
    }

    fn act(&mut self, action: &str, step: &Value) -> Result<()> {
        let text = |key: &str| step[key].as_str().unwrap_or_default().to_owned();
        let flag = |key: &str| step[key].as_bool().unwrap_or(false).to_string();
        let (save_path, stopped, condition) = (text("save_path"), flag("stopped"), text("stop_condition"));
        let skip_check = flag("seed_mode");
        let mut options = vec![("stopped", stopped.as_str()), ("seedMode", skip_check.as_str())];
        if !condition.is_empty() {
            options.push(("stopCondition", &condition));
        }
        if !save_path.is_empty() {
            options.push(("savepath", &save_path));
        }
        let torrent = || fs::read(self.upstream.profile.join("torrents/v1.torrent"));
        let content = self.upstream.profile.join("content/single.bin");
        let away = self.upstream.profile.join("away.bin");
        match action {
            "add magnet" => {
                let magnet = self.start_seeder()?;
                options.push(("urls", &magnet));
                self.upstream.post("torrents/add", &options)
            }
            "add unknown magnet" => {
                options.push(("urls", "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567"));
                self.upstream.post("torrents/add", &options)
            }
            "add torrent" => self.upstream.add_torrent(&torrent()?, &options),
            "add complete torrent" => {
                options.push(("savepath", "/profile/content"));
                self.upstream.add_torrent(&torrent()?, &options)
            }
            "start" | "stop" | "recheck" => self.upstream.post(&format!("torrents/{action}"), &[("hashes", "all")]),
            "force" => self.upstream.post("torrents/setForceStart", &[("hashes", "all"), ("value", "true")]),
            "restart" => self.upstream.restart(),
            "remove files and restart" => {
                fs::rename(content, away)?;
                self.upstream.restart()
            }
            "remove files" => Ok(fs::rename(content, away)?),
            "restore files" => Ok(fs::rename(away, content)?),
            "wait" => Ok(()),
            _ => Err(anyhow!("unknown action")),
        }
    }

    /// Returns a magnet link to the seeder.
    fn start_seeder(&mut self) -> Result<String> {
        let seeder = format!("{SWARM}/mr-seeder");
        let arguments = [&seeder, "/profile/torrents/v1.torrent", "/profile/content", "0", "150000", "26881"];
        let mut command: Command = self.upstream.exec_command(&arguments);
        let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
        let mut magnet = String::new();
        BufReader::new(child.stdout.take().context("the output is piped")?).read_line(&mut magnet)?;
        self.seeder = Some(child);
        ensure!(magnet.starts_with("magnet:"), "the seeder did not start");
        Ok(magnet.trim().to_owned())
    }

    /// Waits until the only torrent keeps a state. `must_change` rules out the last one.
    fn settle(&self, must_change: bool) -> Result<String> {
        let deadline = Instant::now() + PATIENCE;
        let mut state = String::new();
        let mut since = Instant::now();
        loop {
            let torrents: Vec<Value> = serde_json::from_str(&self.upstream.get("torrents/info")?)?;
            let now = torrents.first().and_then(|torrent| torrent["state"].as_str()).unwrap_or_default();
            if now != state {
                now.clone_into(&mut state);
                since = Instant::now();
            }
            // With a seeder around, a download only stalls until the two have met.
            let waits_for_seeder = self.seeder.is_some() && ["stalledDL", "metaDL"].contains(&state.as_str());
            let is_same = must_change && state == self.last;
            let passes = state.starts_with("checking") || state == "moving";
            let enough = if passes { STUCK } else { SETTLED };
            if !state.is_empty() && !waits_for_seeder && !is_same && since.elapsed() >= enough {
                return Ok(state);
            }
            ensure!(Instant::now() < deadline, "the torrent does not settle. Its state is {state:?}");
            sleep(Duration::from_millis(50));
        }
    }
}

/// Where `containers/run cargo build` puts programs that also run in the container of upstream.
pub fn programs(needed: &str) -> Result<PathBuf> {
    let cache = std::env::var("MR_CACHE").map(PathBuf::from).or_else(|_| {
        std::env::var("HOME").map(|home| PathBuf::from(home).join(".cache/millrace")).context("HOME is not set")
    })?;
    let programs = cache.join("target-2.0/debug");
    ensure!(programs.join(needed).exists(), "run `containers/run cargo build --workspace` first");
    Ok(programs)
}
