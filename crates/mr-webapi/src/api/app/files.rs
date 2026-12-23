//! What a client may ask about the file system.

use std::fs::{self, DirEntry, Metadata};
use std::io;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use mr_config::{Utf8Path, clean_path};
use nix::sys::statvfs::statvfs;
use serde_json::{Value, json};

use crate::api::{ApiError, Result};

/// The folders and files in `path`, in the order of the file system. Hidden and special ones are left out.
pub fn list(path: &str, mode: &str, with_metadata: bool) -> Result<Value> {
    if !path.starts_with('/') {
        return Err(ApiError::BadParams("Invalid directory path".to_owned()));
    }
    if !Path::new(path).is_dir() {
        return Err(ApiError::NotFound("Directory does not exist".to_owned()));
    }
    let (wants_folders, wants_files) = match mode {
        "all" => (true, true),
        "dirs" => (true, false),
        "files" => (false, true),
        _ => return Err(ApiError::BadParams("Invalid mode, allowed values: all, dirs, files".to_owned())),
    };
    let describe = |entry: DirEntry| {
        let name = entry.file_name().to_string_lossy().into_owned();
        // This follows links, and fails for one that leads nowhere.
        let metadata = fs::metadata(entry.path()).ok()?;
        let is_wanted = (wants_folders && metadata.is_dir()) || (wants_files && metadata.is_file());
        if name.starts_with('.') || !is_wanted {
            return None;
        }
        Some(if with_metadata {
            with_times(name, &metadata)
        } else {
            clean_path(&format!("{path}/{name}")).into_string().into()
        })
    };
    // A folder that cannot be read looks empty.
    Ok(fs::read_dir(path).into_iter().flatten().flatten().filter_map(describe).collect())
}

fn with_times(name: String, metadata: &Metadata) -> Value {
    let mut entry = json!({
        "name": name,
        "type": if metadata.is_dir() { "dir" } else { "file" },
        "creation_date": seconds(metadata.created()),
        "last_access_date": seconds(metadata.accessed()),
        "last_modification_date": seconds(metadata.modified()),
    });
    if metadata.is_file() {
        entry["size"] = metadata.len().into();
    }
    entry
}

/// -1 if the file system does not know.
fn seconds(time: io::Result<SystemTime>) -> i64 {
    let since_epoch = time.ok().and_then(|time| time.duration_since(UNIX_EPOCH).ok());
    since_epoch.and_then(|time| i64::try_from(time.as_secs()).ok()).unwrap_or(-1)
}

/// In bytes. A path that does not exist yet counts as its nearest folder that does. -1 if there is none.
pub fn free_space(path: &str) -> i64 {
    let path = clean_path(path);
    let known = path.ancestors().filter(|path| !path.as_str().is_empty()).find_map(available);
    known.unwrap_or(-1)
}

fn available(path: &Utf8Path) -> Option<i64> {
    let status = statvfs(path.as_std_path()).ok()?;
    i64::try_from(status.blocks_available() * status.fragment_size()).ok()
}
