//! Records what upstream makes of requests to `app/setPreferences`, for the tests of `mr-webapi`.

use std::collections::BTreeMap;
use std::fs;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use serde_json::{Map, Value, json};

use crate::parity::Instance;
use crate::upstream::repo_root;

const RECORDING: &str = "crates/mr-webapi/tests/recorded/preferences.json";
/// Upstream picks this port at random if it is not set.
const SSL_PORT: &str = "[BitTorrent]\nSession\\SSL\\Port=26882\n\n";

type Object = Map<String, Value>;

/// Sends every request in the recording again and writes the new answers next to it.
pub fn record(port: u16) -> Result<()> {
    let path = repo_root().join(RECORDING);
    let mut recording: Value = serde_json::from_str(&fs::read_to_string(&path)?)?;
    let not_in_every = recording["not_in_every"].as_array().context("not_in_every is missing")?.clone();

    let mut upstream = Instance::boot_with(port, SSL_PORT, &[])?;
    // Saves what upstream sets by itself at its first start.
    upstream.post("app/setPreferences", &[("json", "{}")])?;
    let first = State::of(&upstream)?;
    recording["start"] =
        json!({"preferences": first.preferences, "settings": first.settings, "watched": first.watched});
    let mut before = first.clone();
    for step in recording["steps"].as_array_mut().context("steps are missing")? {
        let step = step.as_object_mut().context("a step is not an object")?;
        println!("{}", step["about"]);
        step.retain(|name, _| ["about", "request", "text", "every", "restart"].contains(&name.as_str()));
        let request = match step.get("text").and_then(Value::as_str) {
            Some(text) => text.to_owned(),
            None => request(step, &before.preferences, &first.preferences, &not_in_every)?.to_string(),
        };
        if let Err(error) = upstream.post("app/setPreferences", &[("json", &request)]) {
            // A new address closes the connection before the answer.
            match error.to_string().strip_prefix("app/setPreferences returned ") {
                Some(refusal) => drop(step.insert("refused".to_owned(), refusal.into())),
                None => println!("  no answer: {error}"),
            }
        }
        let after = State::of(&upstream)?;
        step.extend(after.since(&before));
        before = after;
        if step.contains_key("restart") {
            upstream.restart()?;
            let after = State::of(&upstream)?;
            step.insert("restarted".to_owned(), after.since(&before).into());
            before = after;
        }
    }
    fs::write(&path, serde_json::to_string_pretty(&recording)? + "\n")?;
    println!("recorded {}", path.display());
    Ok(())
}

/// A value for every key, or the request as written, with `$answer`, `$first` and `$<key>` filled in.
fn request(step: &Object, answer: &Object, first: &Object, not_in_every: &[Value]) -> Result<Value> {
    if let Some(value) = step.get("every") {
        let keys = answer.keys().filter(|key| !not_in_every.contains(&json!(key)));
        return Ok(keys.map(|key| (key.clone(), value.clone())).collect::<Object>().into());
    }
    match step.get("request").context("a step without a request")? {
        Value::String(name) if name == "$answer" => Ok(answer.clone().into()),
        Value::String(name) if name == "$first" => Ok(first.clone().into()),
        Value::Object(fields) => {
            let fill = |value: &Value| {
                let known = value.as_str().and_then(|text| answer.get(text.strip_prefix('$')?));
                known.unwrap_or(value).clone()
            };
            Ok(fields.iter().map(|(key, value)| (key.clone(), fill(value))).collect::<Object>().into())
        }
        other => anyhow::bail!("unknown request {other}"),
    }
}

#[derive(Clone)]
struct State {
    preferences: Object,
    /// The text of each entry of `qBittorrent.conf` under `<section>/<name as written>`.
    settings: Object,
    watched: Value,
}

impl State {
    fn of(upstream: &Instance) -> Result<Self> {
        let config = upstream.profile.join("qBittorrent/config");
        // A refused request is saved by a timer of five seconds.
        let deadline = Instant::now() + Duration::from_secs(6);
        let mut settings = entries(&fs::read_to_string(config.join("qBittorrent.conf"))?);
        let mut answer = upstream.get("app/preferences");
        while answer.is_err() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(200));
            answer = upstream.get("app/preferences");
        }
        let preferences: Object = serde_json::from_str(&answer?)?;
        while Instant::now() < deadline && config.join("qBittorrent_new.conf").exists() {
            std::thread::sleep(Duration::from_millis(20));
            settings = entries(&fs::read_to_string(config.join("qBittorrent.conf"))?);
        }
        if let Some(hash) = settings.get_mut("WebUI/Password_PBKDF2") {
            ensure!(hash.as_str().is_some_and(|hash| hash.starts_with("\"@ByteArray(")), "{hash}");
            *hash = "<volatile>".into();
        }
        let watched = serde_json::from_str(&fs::read_to_string(config.join("watched_folders.json"))?)?;
        Ok(Self { preferences, settings, watched })
    }

    fn since(&self, before: &Self) -> Object {
        let mut changes = Object::new();
        changes.insert("preferences".to_owned(), difference(&before.preferences, &self.preferences).into());
        changes.insert("settings".to_owned(), difference(&before.settings, &self.settings).into());
        if self.watched != before.watched {
            changes.insert("watched".to_owned(), self.watched.clone());
        }
        changes
    }
}

/// The entries that are new or different, and `null` for the ones that are gone.
fn difference(before: &Object, after: &Object) -> Object {
    let changed = after.iter().filter(|(key, value)| before.get(*key) != Some(*value));
    let gone = before.keys().filter(|key| !after.contains_key(*key));
    let all: BTreeMap<_, _> = changed
        .map(|(key, value)| (key.clone(), value.clone()))
        .chain(gone.map(|key| (key.clone(), Value::Null)))
        .collect();
    all.into_iter().collect()
}

fn entries(file: &str) -> Object {
    let mut section = "";
    let mut entries = Object::new();
    for line in file.lines() {
        if let Some(name) = line.strip_prefix('[').and_then(|line| line.strip_suffix(']')) {
            section = name;
        } else if let Some((key, value)) = line.split_once('=') {
            entries.insert(format!("{section}/{key}"), value.into());
        }
    }
    entries
}
