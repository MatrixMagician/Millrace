//! Replays the steps that `cargo xtask record-states` took with upstream, and compares the states.

use std::collections::BTreeMap;
use std::fs;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use mr_config::Utf8PathBuf;
use mr_core::{AddOptions, OperatingMode, StopCondition};
use mr_engine::AddParams;
use mr_swarm::{LIMITS, Seed};
use serde_json::Value;
use tokio::task::JoinSet;

use crate::{PATIENCE, Rig, Running, fixture};

/// How long a state must last to count.
const SETTLED: Duration = Duration::from_secs(1);
const PORT: u16 = 26881;

type Groups = BTreeMap<String, BTreeMap<String, Vec<Value>>>;

struct Scenario {
    rig: Rig,
    running: Running,
    seed: Option<Seed>,
    torrent: Vec<u8>,
}

#[tokio::test(flavor = "multi_thread")]
async fn states_follow_upstream() -> Result<()> {
    let recorded = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/parity/recorded/torrent-states.json");
    let groups: Groups = serde_json::from_str(&fs::read_to_string(recorded)?)?;
    let mut scenarios = JoinSet::new();
    for (settings, group) in groups {
        for (name, steps) in group {
            // Only one scenario needs to be reachable, and it cannot share its port.
            let port = if name == "a download" { PORT } else { 0 };
            let settings = format!("{settings}Session\\Port={port}\n");
            scenarios.spawn(async move { run(&settings, &steps).await.with_context(|| name) });
        }
    }
    let mut differences = Vec::new();
    while let Some(result) = scenarios.join_next().await {
        match result? {
            Ok(count) => ensure!(count > 0, "a scenario without steps"),
            Err(error) => differences.push(format!("{error:#}")),
        }
    }
    ensure!(differences.is_empty(), "{}", differences.join("\n"));
    Ok(())
}

async fn run(settings: &str, steps: &[Value]) -> Result<usize> {
    let rig = Rig::new(settings)?;
    let content = rig.path("content");
    fs::create_dir_all(&content)?;
    let torrent = fixture("v1").create(content.as_std_path(), "http://127.0.0.1:9/announce", None)?;
    let running = rig.start().await?;
    let mut scenario = Scenario { rig, running, seed: None, torrent };
    for (step, number) in steps.iter().zip(1..) {
        let action = step["do"].as_str().context("a step has an action")?;
        let expected = step["state"].as_str().context("a step has a state")?;
        scenario = scenario.act(action, step).await.with_context(|| format!("step {number} {action:?}"))?;
        scenario.settle(expected).await.with_context(|| format!("step {number} {action:?}"))?;
    }
    scenario.running.core.shut_down().await;
    Ok(steps.len())
}

impl Scenario {
    async fn act(mut self, action: &str, step: &Value) -> Result<Self> {
        let content = self.rig.path("content");
        let (file, away) = (content.join("single.bin"), self.rig.path("away.bin"));
        let text = |key: &str| step[key].as_str().unwrap_or_default();
        let options = AddOptions {
            save_path: Utf8PathBuf::from(if action == "add complete torrent" {
                content.as_str()
            } else {
                text("save_path")
            }),
            stopped: Some(step["stopped"] == true),
            seed_mode: step["seed_mode"] == true,
            stop_condition: StopCondition::parse(text("stop_condition")),
            ..AddOptions::default()
        };
        let restarts = action.ends_with("restart");
        match action {
            "add magnet" => {
                let seed = tokio::task::spawn_blocking(|| Seed::start("v1", 150_000)).await??;
                self.running.add(AddParams::from_magnet(&seed.magnet()?)?, options).await?;
                self.seed = Some(seed);
            }
            "add unknown magnet" => {
                let magnet = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567";
                self.running.add(AddParams::from_magnet(magnet)?, options).await?;
            }
            "add torrent" | "add complete torrent" => {
                self.running.add(AddParams::from_torrent(&self.torrent, LIMITS)?, options).await?;
            }
            "remove files" | "remove files and restart" => fs::rename(file, away)?,
            "restore files" => fs::rename(away, file)?,
            "wait" | "restart" => {}
            _ => {
                let id = *self.running.handle().view().torrents.keys().next().context("no torrent")?;
                let done = match action {
                    "start" => {
                        self.running.handle().call(move |session| session.start(id, OperatingMode::AutoManaged)).await
                    }
                    "force" => {
                        self.running.handle().call(move |session| session.start(id, OperatingMode::Forced)).await
                    }
                    "stop" => self.running.handle().call(move |session| session.stop(id)).await,
                    "recheck" => self.running.handle().call(move |session| session.recheck(id)).await,
                    _ => bail!("unknown action"),
                };
                ensure!(done == Some(true), "the session refused");
            }
        }
        if restarts {
            self.running.core.shut_down().await;
            self.running = self.rig.start().await?;
        }
        Ok(self)
    }

    async fn settle(&mut self, expected: &str) -> Result<()> {
        let deadline = Instant::now() + PATIENCE;
        let mut seen: Vec<&str> = Vec::new();
        let mut since = Instant::now();
        let mut last_call = None;
        loop {
            let view = self.running.handle().view();
            let state = view.torrents.values().next().context("the torrent is gone")?.state.as_str();
            if seen.last() != Some(&state) {
                seen.push(state);
                since = Instant::now();
            }
            if state == expected && since.elapsed() >= SETTLED {
                return Ok(());
            }
            ensure!(Instant::now() < deadline, "upstream has {expected}, but the states here were {seen:?}");
            if let Some(seed) = &self.seed
                && last_call.is_none_or(|time: Instant| time.elapsed() > Duration::from_millis(500))
            {
                seed.connect_to(PORT)?;
                last_call = Some(Instant::now());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}
