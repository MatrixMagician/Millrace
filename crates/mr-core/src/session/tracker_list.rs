//! Trackers from a list on the web. Ported from `updateTrackersFromURL`, `updateTrackersFromFile` and
//! the setters around them in `sessionimpl.cpp`.

use std::fs::File;
use std::io::Read;

use mr_config::{Utf8PathBuf, write_atomic};
use mr_engine::TrackerSpec;
use mr_net::{Downloaded, Downloader};
use tokio::task::spawn_blocking;

use super::{Job, Session, append_tiers};
use crate::LogKind;
use crate::settings::parse_trackers;

const FILE_NAME: &str = "additional_trackers_from_url.txt";
const FILE_LIMIT: u64 = 1024 * 1024;

/// Downloads the list and writes it to `file`. The errors are upstream's words.
pub(crate) async fn fetch_tracker_list(
    downloader: &Downloader,
    url: &str,
    file: Utf8PathBuf,
) -> Result<String, String> {
    let data = match downloader.download(url, 0).await.map_err(|error| error.to_string())? {
        Downloaded::Data(data) => data,
        Downloaded::Magnet(_) => return Err("Redirected to magnet URI".to_owned()),
    };
    let save = move || {
        write_atomic(&file, &data).map_err(|error| format!("I/O Error: {error}"))?;
        Ok(String::from_utf8_lossy(&data).into_owned())
    };
    spawn_blocking(save).await.map_err(|error| error.to_string())?
}

impl Session {
    /// Whether new torrents get the trackers of a list.
    pub(crate) fn has_tracker_list(&self) -> bool {
        self.applied.tracker_list_url.is_some()
    }

    /// The kept file serves until the download answers, and after it fails.
    pub(super) fn start_tracker_list(&mut self) {
        if self.has_tracker_list() {
            self.load_tracker_list();
            self.update_tracker_list();
        }
    }

    pub(super) fn apply_tracker_list_url(&mut self, url: Option<String>) {
        if url == self.applied.tracker_list_url {
            return;
        }
        self.applied.tracker_list_url = url;
        if self.has_tracker_list() {
            self.update_tracker_list();
        } else {
            self.listed_trackers.clear();
            self.jobs.push(Job::DeleteTrackerList(self.tracker_list_file()));
        }
    }

    pub(crate) fn update_tracker_list(&mut self) {
        match &self.applied.tracker_list_url {
            None => {}
            Some(url) if url.is_empty() => self.listed_trackers.clear(),
            Some(url) => {
                let url = url.clone();
                self.jobs.push(Job::FetchTrackerList { url, file: self.tracker_list_file() });
            }
        }
    }

    pub(super) fn tracker_list_fetched(&mut self, answer: Result<String, String>) {
        match answer {
            Ok(list) => {
                self.listed_trackers = parse_trackers(&list);
                self.log.add(LogKind::Info, "Tracker list updated");
            }
            Err(reason) => {
                let text = format!("Failed to update tracker list. Reason: \"{reason}\"");
                self.log.add(LogKind::Warning, text);
            }
        }
    }

    /// The trackers of the settings and of the list, for a torrent that is not private.
    pub(super) fn append_additional_trackers(&self, trackers: &mut Vec<TrackerSpec>) {
        append_tiers(trackers, self.settings.additional_trackers());
        if self.has_tracker_list() {
            append_tiers(trackers, self.listed_trackers.clone());
        }
    }

    fn tracker_list_file(&self) -> Utf8PathBuf {
        self.profile.directories.data.join(FILE_NAME)
    }

    /// Only at the start, where the session may wait.
    fn load_tracker_list(&mut self) {
        let path = self.tracker_list_file();
        // As upstream, a file that does not open counts as missing.
        let Ok(file) = File::open(&path) else { return };
        let mut data = Vec::new();
        let read = file.take(FILE_LIMIT + 1).read_to_end(&mut data);
        let reason = match read {
            Err(error) => format!("File read error. File: \"{path}\". Error: \"{error}\""),
            Ok(_) if data.len() as u64 > FILE_LIMIT => {
                let size = path.metadata().map_or(0, |metadata| metadata.len());
                format!("File size exceeds limit. File: \"{path}\". File size: {size}. Size limit: {FILE_LIMIT}")
            }
            Ok(_) => {
                self.listed_trackers = parse_trackers(&String::from_utf8_lossy(&data));
                return;
            }
        };
        let text = format!("Failed to load additional trackers from file. Reason: {reason}");
        self.log.add(LogKind::Warning, text);
    }
}
