//! Reads the files of a profile, and those of older versions.

use std::fs;
use std::io::ErrorKind;

use mr_config::{NestedHash, Settings, SettingsStore, Utf8Path};
use mr_core::{Log, LogKind};
use serde_json::{Map, Value};

use crate::feed::{Feed, is_feed, read_articles};
use crate::rule::Rule;
use crate::state::{Item, State, join, split};
use crate::uid::Uid;

const MAX_SIZE: u64 = 10 * 1024 * 1024;

/// Settings that older versions left behind.
const OLD_KEYS: &[&str] = &[
    "Rss/streamList",
    "Rss/streamAlias",
    "Rss/open_folders",
    "Rss/qt5/splitter_h",
    "Rss/qt5/splitterMain",
    "Rss/hosts_cookies",
    "RSS/streamList",
    "RSS/streamAlias",
    "RSS/open_folders",
    "RSS/qt5/splitter_h",
    "RSS/qt5/splitterMain",
    "RSS/hosts_cookies",
    "Rss/Session/EnableProcessing",
    "Rss/Session/RefreshInterval",
    "Rss/Session/MaxArticlesPerFeed",
    "Rss/AutoDownloader/EnableProcessing",
];

/// `None` if there is no file.
fn read(path: &Utf8Path) -> Result<Option<Vec<u8>>, String> {
    let describe = |error: std::io::Error| format!("File read error. File: \"{path}\". Error: \"{error}\"");
    match fs::metadata(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(describe(error)),
        Ok(metadata) if metadata.len() > MAX_SIZE => {
            let size = metadata.len();
            return Err(format!(
                "File size exceeds limit. File: \"{path}\". File size: {size}. Size limit: {MAX_SIZE}"
            ));
        }
        Ok(_) => {}
    }
    fs::read(path).map(Some).map_err(describe)
}

/// Fills in the feeds. True if their file has to be written again.
pub(crate) fn feeds(state: &mut State, file: &Utf8Path, settings: &SettingsStore, log: &Log) -> bool {
    let warn = |text: String| log.add(LogKind::Warning, text);
    let has_changed = match read(file) {
        Ok(None) => {
            older_feeds(state, settings, log);
            true
        }
        Ok(Some(data)) => match serde_json::from_slice(&data) {
            Ok(Value::Object(json)) => folder(state, &json, "", log),
            Ok(_) => {
                warn(format!("Failed to load RSS session data. File: \"{file}\". Error: \"Invalid data format.\""));
                false
            }
            Err(error) => {
                warn(format!("Failed to parse RSS session data. File: \"{file}\". Error: \"{error}\""));
                false
            }
        },
        Err(error) => {
            warn(format!("Failed to read RSS session data. {error}"));
            false
        }
    };
    for key in OLD_KEYS {
        settings.remove(key);
    }
    has_changed
}

fn folder(state: &mut State, json: &Map<String, Value>, path: &str, log: &Log) -> bool {
    let mut has_changed = false;
    for (name, value) in json {
        let place = join(path, name);
        let warn = |text: String| log.add(LogKind::Warning, text);
        let item = match value {
            // Older files have only the address, and no ID.
            Value::String(url) => {
                has_changed = true;
                let url = if url.is_empty() { name } else { url };
                Item::Feed(Box::new(Feed::new(Uid::random(), url.clone(), 0)))
            }
            Value::Object(fields) if is_feed(fields) => {
                let Some(url) = fields["url"].as_str() else {
                    warn(format!("Couldn't load RSS feed. Feed: \"{path}\\{name}\". Reason: URL is required."));
                    continue;
                };
                let uid = match fields.get("uid") {
                    Some(uid) => uid.as_str().and_then(Uid::parse),
                    None => {
                        has_changed = true;
                        Some(Uid::random())
                    }
                };
                let Some(uid) = uid else {
                    warn(format!("Couldn't load RSS feed. Feed: \"{path}\\{name}\". Reason: UID is invalid."));
                    continue;
                };
                if state.feed(uid).is_some() {
                    warn(format!(
                        "Duplicate RSS feed found. UID: \"{uid}\". Error: Configuration seems to be corrupted."
                    ));
                    continue;
                }
                let interval = fields.get("refreshInterval").and_then(Value::as_u64).unwrap_or(0);
                Item::Feed(Box::new(Feed::new(uid, url.to_owned(), interval)))
            }
            Value::Object(_) => Item::Folder,
            _ => {
                warn(format!("Couldn't load RSS item. Item: \"{path}\\{name}\". Invalid data format."));
                continue;
            }
        };
        let is_folder = matches!(item, Item::Folder);
        if let Err(error) = state.insert(&place, item) {
            warn(format!("Couldn't load RSS item. Item: \"{path}\\{name}\". {error}"));
        } else if let Value::Object(fields) = value
            && is_folder
        {
            has_changed |= folder(state, fields, &place, log);
        }
    }
    has_changed
}

/// From before version 4.1.
fn older_feeds(state: &mut State, settings: &SettingsStore, log: &Log) {
    let paths = settings.get("Rss/streamList", Vec::<String>::new());
    let aliases = settings.get("Rss/streamAlias", Vec::<String>::new());
    if paths.len() != aliases.len() {
        log.add(LogKind::Warning, "Corrupted RSS list, not loading it.");
        return;
    }
    for (path, alias) in paths.iter().zip(&aliases) {
        let path = path.strip_prefix('\\').unwrap_or(path);
        let (parent, url) = split(path);
        let mut folder = String::new();
        for name in parent.split('\\').filter(|name| !name.is_empty()) {
            folder = join(&folder, name);
            // The folder may be there from the feed before.
            let _ = state.insert(&folder, Item::Folder);
        }
        let place = if alias.is_empty() { path.to_owned() } else { join(parent, alias) };
        let feed = Item::Feed(Box::new(Feed::new(Uid::random(), url.to_owned(), 0)));
        if let Err(error) = state.check_new_url(url).and_then(|()| state.insert(&place, feed)) {
            log.add(LogKind::Warning, format!("Failed to add RSS feed item. Reason: \"{error}\""));
        }
    }
}

pub(crate) fn articles(state: &mut State, folder: &Utf8Path, log: &Log) {
    let most = state.config.most_articles;
    let warn = |text: String| log.add(LogKind::Warning, text);
    for feed in state.feeds_mut() {
        let file = folder.join(feed.uid.hex()).with_extension("json");
        if !file.exists() {
            // Named after the address before version 4.1.2.
            let _ = fs::rename(folder.join(format!("{}.json", file_name(&feed.url))), &file);
        }
        let data = match fs::read(&file) {
            Ok(data) => data,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => {
                warn(format!("Failed to read RSS session data. File: \"{file}\". Error: \"{error}\""));
                continue;
            }
        };
        match read_articles(&data) {
            Ok(Some(items)) => {
                for index in feed.load(items, most) {
                    warn(format!("Couldn't load RSS article '{}#{index}'. Invalid data format.", feed.url));
                }
            }
            Ok(None) => warn("Couldn't load RSS Session data. Invalid data format.".to_owned()),
            Err(error) => warn(format!("Couldn't parse RSS Session data. Error: {error}")),
        }
    }
}

/// `Utils::Fs::toValidFileName`.
fn file_name(url: &str) -> String {
    let mut name = String::new();
    let mut was_bad = false;
    for letter in url.trim().chars() {
        let is_bad = "\\/:?\"*<>|".contains(letter);
        if !is_bad {
            name.push(letter);
        } else if !was_bad {
            name.push('_');
        }
        was_bad = is_bad;
    }
    name
}

/// `old_file` is the one of versions before 4.1.
pub(crate) fn rules(state: &mut State, file: &Utf8Path, old_file: &Utf8Path, log: &Log) {
    match read(file) {
        Ok(None) => {
            let settings = fs::read(old_file).map(|data| Settings::parse(&data)).unwrap_or_default();
            let rules = settings.0.get("download_rules").and_then(NestedHash::from_value);
            for rule in rules.iter().flat_map(|rules| rules.0.values()).filter_map(Rule::from_old) {
                state.put_rule(rule);
                state.are_rules_dirty = true;
            }
        }
        Ok(Some(data)) => {
            let json = serde_json::from_slice(&data).map_err(|error| error.to_string());
            match json.and_then(|json| read_rules(&json)) {
                Ok(rules) => rules.into_iter().for_each(|rule| state.put_rule(rule)),
                Err(error) => {
                    log.add(LogKind::Critical, format!("Couldn't load RSS AutoDownloader rules. Reason: {error}"));
                }
            }
        }
        Err(error) => log.add(LogKind::Warning, format!("Failed to read RSS AutoDownloader rules. {error}")),
    }
}

/// All of them or none.
pub(crate) fn read_rules(json: &Value) -> Result<Vec<Rule>, String> {
    let invalid = || "Invalid data format.".to_owned();
    let rules = json.as_object().ok_or_else(invalid)?;
    let read = |(name, rule): (&String, &Value)| Ok(Rule::from_json(rule.as_object().ok_or_else(invalid)?, name));
    rules.iter().map(read).collect()
}
