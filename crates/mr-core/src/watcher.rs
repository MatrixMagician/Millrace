//! Folders whose torrent files and magnet links are added as they appear.
//! Ported from upstream's `torrentfileswatcher.cpp`.

mod notify;
mod options;
#[cfg(test)]
mod tests;
mod worker;

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::sync::{Arc, Mutex, PoisonError};
use std::{fs, io};

use mr_config::{
    HashItem, Profile, SettingsStore, Utf8Path, Utf8PathBuf, Value as Stored, Variant, clean_path, write_atomic,
};
use serde_json::{Map, Value};
use tokio::sync::watch;

pub use options::WatchedFolderOptions;

use self::worker::{Pace, Worker};
use crate::{CoreHandle, Log, LogKind};

const FILE_NAME: &str = "watched_folders.json";
const MAX_SIZE: u64 = 10 * 1024 * 1024;
/// Where versions before 4.4 kept the folders.
const LEGACY_KEY: &str = "Preferences/Downloads/ScanDirsV2";

/// By absolute path.
type Folders = BTreeMap<Utf8PathBuf, WatchedFolderOptions>;

/// The watched folders and the only owner of their file. Cheap to clone.
#[derive(Clone)]
pub struct WatchedFolders(Arc<Shared>);

struct Shared {
    folders: watch::Sender<Folders>,
    /// Held during a change, so that the file gets the changes in their order.
    changing: Mutex<()>,
    file: Utf8PathBuf,
    log: Arc<Log>,
}

impl WatchedFolders {
    /// Reads the folders. Nothing watches them before `watch` runs.
    pub fn load(profile: &Profile, settings: &SettingsStore, log: Arc<Log>) -> Self {
        let file = profile.directories.config.join(FILE_NAME);
        let shared = Shared { folders: watch::Sender::default(), changing: Mutex::default(), file, log };
        let folders = match read(&shared.file) {
            Ok(Some(folders)) => shared.usable(folders),
            Ok(None) => match legacy(settings) {
                Some(folders) => {
                    let folders = shared.usable(folders);
                    shared.store(&folders);
                    settings.remove(LEGACY_KEY);
                    folders
                }
                // Without a file the next start tries again, so nothing is lost.
                None => {
                    let text =
                        format!("Cannot read the watched folders of an older version. Setting: \"{LEGACY_KEY}\"");
                    shared.log.add(LogKind::Warning, text);
                    Folders::new()
                }
            },
            Err(problem) => {
                shared.log.add(LogKind::Warning, problem);
                Folders::new()
            }
        };
        shared.folders.send_replace(folders);
        Self(Arc::new(shared))
    }

    pub fn folders(&self) -> BTreeMap<Utf8PathBuf, WatchedFolderOptions> {
        self.0.folders.borrow().clone()
    }

    /// Saves what `change` makes of the folders and hands it to the watcher. A folder without an
    /// absolute path is dropped. Waits for the disk.
    pub fn update(&self, change: impl FnOnce(&mut BTreeMap<Utf8PathBuf, WatchedFolderOptions>)) {
        let _changing = self.0.changing.lock().unwrap_or_else(PoisonError::into_inner);
        let old = self.folders();
        let mut new = old.clone();
        change(&mut new);
        new.retain(|folder, _| folder.is_absolute());
        if new != old {
            self.0.store(&new);
            self.0.folders.send_replace(new);
        }
    }

    /// Adds what appears in the folders, from when the saved torrents are back until the session ends.
    pub async fn watch(self, core: CoreHandle) {
        self.watch_at(core, Pace::default()).await;
    }

    async fn watch_at(self, core: CoreHandle, pace: Pace) {
        if core.restored().await {
            Worker::new(core, Arc::clone(&self.0.log), pace).run(self.0.folders.subscribe()).await;
        }
    }
}

impl Shared {
    fn usable(&self, folders: Folders) -> Folders {
        let is_usable = |folder: &Utf8Path| {
            if !folder.is_absolute() {
                let problem = if folder.as_str().is_empty() { "empty" } else { "relative" };
                self.log.add(LogKind::Warning, format!("Watched folder Path cannot be {problem}."));
            }
            folder.is_absolute()
        };
        folders.into_iter().filter(|(folder, _)| is_usable(folder)).collect()
    }

    fn store(&self, folders: &Folders) {
        let json = folders.iter().map(|(folder, options)| (folder.to_string(), options.to_json()));
        let mut json: Value = json.collect::<Map<_, _>>().into();
        // As Qt writes objects.
        json.sort_all_objects();
        if let Err(error) = write_atomic(&self.file, &pretty_json(&json)) {
            let text = format!("Couldn't store Watched Folders configuration to {}. Error: {error}", self.file);
            self.log.add(LogKind::Warning, text);
        }
    }
}

/// As Qt indents.
pub fn pretty_json(json: &Value) -> Vec<u8> {
    let mut text = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b"    ");
    let mut serializer = serde_json::Serializer::with_formatter(&mut text, formatter);
    serde::Serialize::serialize(json, &mut serializer).expect("a JSON value always serialises");
    text.push(b'\n');
    text
}

/// `None` if there is no file.
fn read(path: &Utf8Path) -> Result<Option<Folders>, String> {
    let describe = |error: io::Error| {
        format!("Failed to load Watched Folders configuration. File read error. File: \"{path}\". Error: \"{error}\"")
    };
    let size = match fs::metadata(path) {
        Ok(metadata) => metadata.len(),
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(describe(error)),
    };
    if size > MAX_SIZE {
        return Err(format!(
            "Failed to load Watched Folders configuration. File size exceeds limit. File: \"{path}\". File size: {size}. Size limit: {MAX_SIZE}"
        ));
    }
    let json = serde_json::from_slice(&fs::read(path).map_err(describe)?)
        .map_err(|error| format!("Failed to parse Watched Folders configuration from {path}. Error: \"{error}\""))?;
    let Value::Object(json) = json else {
        return Err(format!(
            "Failed to load Watched Folders configuration from {path}. Error: \"Invalid data format.\""
        ));
    };
    Ok(Some(json.iter().map(|(folder, json)| (clean_path(folder), WatchedFolderOptions::from_json(json))).collect()))
}

/// `None` if the setting holds something else.
fn legacy(settings: &SettingsStore) -> Option<Folders> {
    let places: Vec<(String, HashItem)> = match settings.get(LEGACY_KEY, Stored::Invalid) {
        Stored::Variant(Variant::MixedHash(places)) => places.into_iter().collect(),
        Stored::Variant(Variant::IntegerHash(places)) => {
            places.into_iter().map(|(folder, place)| (folder, HashItem::Integer(i32::from(place != 0)))).collect()
        }
        Stored::Invalid => Vec::new(),
        _ => return None,
    };
    let read = |(folder, place): (String, HashItem)| {
        let folder = clean_path(&folder);
        let mut options = WatchedFolderOptions::default();
        match place {
            HashItem::Integer(0) => options.save_to(folder.clone()),
            HashItem::Integer(_) => {}
            HashItem::Text(path) => options.save_to(clean_path(&path)),
        }
        (folder, options)
    };
    Some(places.into_iter().map(read).collect())
}
