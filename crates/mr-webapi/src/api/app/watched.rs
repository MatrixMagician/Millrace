//! `scan_dirs`, the older and smaller view on watched folders. Their options are in a file of their
//! own. Ported from upstream's `appcontroller.cpp` and `torrentfileswatcher.cpp`.

use std::fs;

use mr_config::{Utf8Path, clean_path, write_atomic};
use mr_core::{Log, LogKind};
use serde_json::{Map, Value, json};

use super::convert::{to_text, try_int};

const FILE_NAME: &str = "watched_folders.json";
/// Upstream does not read a larger file.
const MAX_SIZE: u64 = 10 * 1024 * 1024;

type Folders = Map<String, Value>;

/// Per folder 0 to save into the folder itself, 1 for the default path, or another path.
pub fn read(config: &Utf8Path) -> Value {
    let place = |(folder, options): (String, Value)| {
        let path = clean_path(options["add_torrent_params"]["save_path"].as_str().unwrap_or_default());
        let place = match path.as_str() {
            "" => 1.into(),
            path if path == folder => 0.into(),
            path => path.into(),
        };
        (folder, place)
    };
    load(config).into_iter().map(place).collect::<Folders>().into()
}

/// A folder that stays keeps its other options. A folder that `places` does not name is dropped.
pub fn write(config: &Utf8Path, places: &Value, log: &Log) {
    let old = load(config);
    let mut new = Folders::new();
    for (folder, place) in places.as_object().into_iter().flatten() {
        let folder = clean_path(folder);
        if !folder.is_absolute() {
            continue;
        }
        let mut options = old.get(folder.as_str()).cloned().unwrap_or_else(default_options);
        let save_path = match try_int(place) {
            Some(0) => Some(folder.clone()),
            Some(_) => None,
            None => Some(clean_path(&to_text(place))),
        };
        if let Some(path) = save_path {
            options["add_torrent_params"]["save_path"] = path.into_string().into();
            options["add_torrent_params"]["use_auto_tmm"] = false.into();
        }
        new.insert(folder.into_string(), options);
    }
    if new == old {
        return;
    }
    let path = config.join(FILE_NAME);
    let mut new = Value::Object(new);
    new.sort_all_objects();
    if let Err(error) = write_atomic(&path, format!("{new:#}\n").as_bytes()) {
        let text = format!("Couldn't store Watched Folders configuration to {path}. Error: {error}");
        log.add(LogKind::Warning, text);
    }
}

fn load(config: &Utf8Path) -> Folders {
    let path = config.join(FILE_NAME);
    if !fs::metadata(&path).is_ok_and(|metadata| metadata.len() <= MAX_SIZE) {
        return Folders::new();
    }
    let folders = fs::read(path).ok().and_then(|bytes| serde_json::from_slice::<Folders>(&bytes).ok());
    let folders = folders.unwrap_or_default().into_iter().map(|(folder, options)| (clean_path(&folder), options));
    let usable = folders.filter(|(folder, options)| folder.is_absolute() && options["add_torrent_params"].is_object());
    usable.map(|(folder, options)| (folder.into_string(), options)).collect()
}

/// What upstream writes for a folder without options.
fn default_options() -> Value {
    json!({
        "add_torrent_params": {
            "category": "",
            "download_limit": -1,
            "download_path": "",
            "inactive_seeding_time_limit": -2,
            "operating_mode": "AutoManaged",
            "ratio_limit": -2,
            "save_path": "",
            "seed_mode": false,
            "seeding_time_limit": -2,
            "share_limit_action": "Default",
            "share_limits_mode": "Default",
            "ssl_certificate": "",
            "ssl_dh_params": "",
            "ssl_private_key": "",
            "tags": [],
            "upload_limit": -1,
        },
        "recursive": false,
    })
}
