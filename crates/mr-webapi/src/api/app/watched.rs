//! `scan_dirs`, the older and smaller view on watched folders. Ported from upstream's
//! `appcontroller.cpp`.

use mr_config::clean_path;
use mr_core::WatchedFolders;
use serde_json::{Map, Value};

use super::convert::{to_text, try_int};

/// Per folder 0 to save into the folder itself, 1 for the default path, or another path.
pub fn read(watched: &WatchedFolders) -> Value {
    let folders = watched.folders().into_iter().map(|(folder, options)| {
        let place = match options.add.save_path {
            path if path.as_str().is_empty() => 1.into(),
            path if path == folder => 0.into(),
            path => path.into_string().into(),
        };
        (folder.into_string(), place)
    });
    folders.collect::<Map<_, _>>().into()
}

/// A folder that stays keeps its other options. A folder that `places` does not name is dropped.
pub fn write(watched: &WatchedFolders, places: &Value) {
    watched.update(|folders| {
        let mut old = std::mem::take(folders);
        for (folder, place) in places.as_object().into_iter().flatten() {
            let folder = clean_path(folder);
            let mut options = folders.remove(&folder).or_else(|| old.remove(&folder)).unwrap_or_default();
            match try_int(place) {
                Some(0) => options.save_to(folder.clone()),
                Some(_) => {}
                None => options.save_to(clean_path(&to_text(place))),
            }
            folders.insert(folder, options);
        }
    });
}
