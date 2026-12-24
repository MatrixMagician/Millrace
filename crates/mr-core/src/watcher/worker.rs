//! Looks into the watched folders and adds what they hold.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::os::unix::fs::MetadataExt;
use std::sync::Arc;
use std::time::Duration;
use std::{fs, io};

use mr_config::{Utf8Path, Utf8PathBuf, relative_path};
use mr_engine::AddParams;
use tokio::sync::watch;
use tokio::task::spawn_blocking;
use tokio::time::{Instant, sleep_until};

use super::notify::{Change, Notifier, is_network_file_system};
use super::options::from_latin1;
use super::{Folders, WatchedFolderOptions};
use crate::backup::Original;
use crate::source::{parse_magnet, read_torrent};
use crate::{AddOptions, CoreHandle, Log, LogKind};

const MAX_FAILED_RETRIES: u32 = 5;
const MAX_MAGNET_FILE_SIZE: u64 = 100 * 1024 * 1024;

pub struct Pace {
    /// From a change in a folder until a look into it, so that a program can finish its file.
    pub settle: Duration,
    /// Between two looks into a folder that tells no changes, and between two tries of a broken file.
    pub interval: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Self { settle: Duration::from_secs(2), interval: Duration::from_secs(10) }
    }
}

/// The session has ended.
struct Ended;

pub struct Worker {
    core: CoreHandle,
    log: Arc<Log>,
    pace: Pace,
    /// `None` if the system has none left. Every folder is polled then.
    notifier: Option<Notifier>,
    folders: Folders,
    /// When to look into a folder that changed. The last time is late enough for every change so far.
    due: BTreeMap<Utf8PathBuf, Vec<Instant>>,
    polled: BTreeSet<Utf8PathBuf>,
    next_poll: Option<Instant>,
    /// By watched folder, the files that are no torrents yet and how often they were tried again.
    failed: BTreeMap<Utf8PathBuf, BTreeMap<Utf8PathBuf, u32>>,
    next_retry: Option<Instant>,
}

/// A file in a watched folder.
struct Found {
    path: Utf8PathBuf,
    /// The way from the watched folder to the folder of the file. Empty if they are the same.
    subfolder: Utf8PathBuf,
}

impl Worker {
    pub fn new(core: CoreHandle, log: Arc<Log>, pace: Pace) -> Self {
        Self {
            core,
            log,
            pace,
            notifier: Notifier::new().ok(),
            folders: Folders::new(),
            due: BTreeMap::new(),
            polled: BTreeSet::new(),
            next_poll: None,
            failed: BTreeMap::new(),
            next_retry: None,
        }
    }

    /// Returns when the session has ended.
    pub async fn run(mut self, mut configured: watch::Receiver<Folders>) {
        configured.mark_changed();
        let core = self.core.clone();
        loop {
            let next_due = self.due.values().flatten().min().copied();
            let outcome = tokio::select! {
                () = core.closed() => return,
                Ok(()) = configured.changed() => {
                    let folders = configured.borrow_and_update().clone();
                    self.configure(folders);
                    Ok(())
                }
                changes = changes(&mut self.notifier) => {
                    self.note(changes);
                    Ok(())
                }
                () = at(next_due) => self.look_into_changed().await,
                () = at(self.next_poll) => self.look_into_polled().await,
                () = at(self.next_retry) => self.retry_failed().await,
            };
            if outcome.is_err() {
                return;
            }
        }
    }

    fn configure(&mut self, folders: Folders) {
        let old = std::mem::replace(&mut self.folders, folders.clone());
        for folder in old.keys().filter(|folder| !folders.contains_key(*folder)) {
            self.forget_changes(folder);
            self.failed.remove(folder);
        }
        for (folder, options) in &folders {
            match old.get(folder) {
                Some(old) if old.recursive == options.recursive => {}
                Some(_) => {
                    self.forget_changes(folder);
                    self.await_changes(folder, options.recursive);
                }
                None => {
                    self.await_changes(folder, options.recursive);
                    self.log.add(LogKind::Normal, format!("Watching folder: \"{folder}\""));
                }
            }
        }
        if self.polled.is_empty() {
            self.next_poll = None;
        }
        if self.failed.is_empty() {
            self.next_retry = None;
        }
    }

    fn await_changes(&mut self, folder: &Utf8Path, recursive: bool) {
        let tells = !recursive
            && !is_network_file_system(folder)
            && self.notifier.as_mut().is_some_and(|notifier| notifier.add(folder).is_ok());
        if tells {
            self.look_soon(folder);
        } else {
            self.poll(folder);
        }
    }

    fn forget_changes(&mut self, folder: &Utf8Path) {
        if let Some(notifier) = &mut self.notifier {
            notifier.remove(folder);
        }
        self.due.remove(folder);
        self.polled.remove(folder);
    }

    fn poll(&mut self, folder: &Utf8Path) {
        self.polled.insert(folder.to_owned());
        self.next_poll.get_or_insert_with(|| Instant::now() + self.pace.interval);
    }

    fn look_soon(&mut self, folder: &Utf8Path) {
        let due = self.due.entry(folder.to_owned()).or_default();
        // The first look comes in time even if the changes never end.
        due.truncate(1);
        due.push(Instant::now() + self.pace.settle);
    }

    fn note(&mut self, changes: Option<Vec<Change>>) {
        match changes {
            Some(changes) => {
                for change in changes {
                    match change {
                        Change::Content(folder) => self.look_soon(&folder),
                        // It may come back.
                        Change::Lost(folder) => self.poll(&folder),
                    }
                }
            }
            None => {
                self.notifier = None;
                for folder in self.folders.keys().cloned().collect::<Vec<_>>() {
                    self.poll(&folder);
                }
            }
        }
    }

    async fn look_into_changed(&mut self) -> Result<(), Ended> {
        let now = Instant::now();
        let mut folders = Vec::new();
        for (folder, due) in &mut self.due {
            let before = due.len();
            due.retain(|time| *time > now);
            if due.len() != before {
                folders.push(folder.clone());
            }
        }
        self.due.retain(|_, due| !due.is_empty());
        self.look_into(folders).await
    }

    async fn look_into_polled(&mut self) -> Result<(), Ended> {
        let outcome = self.look_into(self.polled.iter().cloned().collect()).await;
        self.next_poll = Some(Instant::now() + self.pace.interval);
        outcome
    }

    /// Ported from `processWatchedFolder` and `processFolder`.
    async fn look_into(&mut self, folders: Vec<Utf8PathBuf>) -> Result<(), Ended> {
        for folder in folders {
            let Some(options) = self.folders.get(&folder).cloned() else { continue };
            let others: HashSet<Utf8PathBuf> = self.folders.keys().cloned().collect();
            let (root, recursive) = (folder.clone(), options.recursive);
            let found = blocking(move || find(&root, recursive, &others)).await.unwrap_or_default();
            for file in found {
                if file.path.as_str().to_ascii_lowercase().ends_with(".magnet") {
                    self.add_magnets(&file, &options).await?;
                } else if !self.add_torrent(&file, &options).await? {
                    self.failed.entry(folder.clone()).or_default().entry(file.path).or_insert(0);
                }
            }
        }
        if !self.failed.is_empty() {
            self.next_retry.get_or_insert_with(|| Instant::now() + self.pace.interval);
        }
        Ok(())
    }

    /// Ported from `processFailedTorrents`.
    async fn retry_failed(&mut self) -> Result<(), Ended> {
        for (folder, files) in std::mem::take(&mut self.failed) {
            let Some(options) = self.folders.get(&folder).cloned() else { continue };
            for (path, retries) in files {
                let subfolder = path.parent().filter(|parent| *parent != folder);
                let subfolder = subfolder.map(|parent| relative_path(&folder, parent)).unwrap_or_default();
                let file = Found { path, subfolder };
                if !file.path.exists() || self.add_torrent(&file, &options).await? {
                    continue;
                }
                if retries < MAX_FAILED_RETRIES {
                    self.failed.entry(folder.clone()).or_default().insert(file.path, retries + 1);
                    continue;
                }
                self.log.add(LogKind::Normal, format!("Rejecting failed torrent file: {}", file.path));
                blocking(move || reject(&file.path)).await;
            }
        }
        self.next_retry = (!self.failed.is_empty()).then(|| Instant::now() + self.pace.interval);
        Ok(())
    }

    /// Returns false if the file is no torrent, which it may still become.
    async fn add_torrent(&self, file: &Found, options: &WatchedFolderOptions) -> Result<bool, Ended> {
        let (path, limits) = (file.path.clone(), self.core.load_limits());
        let Some(Ok(params)) = blocking(move || read_torrent(&path, limits)).await else { return Ok(false) };
        self.add(params, &self.options_for(file, options), Original::File(file.path.clone())).await?;
        remove(&file.path).await;
        Ok(true)
    }

    async fn add_magnets(&self, file: &Found, options: &WatchedFolderOptions) -> Result<(), Ended> {
        let path = file.path.clone();
        let lines = match blocking(move || read_lines(&path)).await {
            Some(Ok(Some(lines))) => lines,
            Some(Ok(None)) => {
                self.log.add(LogKind::Warning, format!("Magnet file too big. File: {}", file.path));
                return Ok(());
            }
            Some(Err(error)) => {
                self.log.add(LogKind::Normal, format!("Failed to open magnet file: {error}"));
                return Ok(());
            }
            None => return Ok(()),
        };
        let options = self.options_for(file, options);
        for line in lines {
            match parse_magnet(&line) {
                Ok(params) => self.add(params, &options, Original::from_link(&line)).await?,
                Err(reason) => {
                    let text = format!("Invalid Magnet URI. URI: {line}. Reason: {reason}");
                    self.log.add(LogKind::Warning, text);
                }
            }
        }
        remove(&file.path).await;
        Ok(())
    }

    /// The session logs what goes wrong.
    async fn add(&self, params: AddParams, options: &AddOptions, original: Original) -> Result<(), Ended> {
        let options = options.clone();
        let answer = self.core.call(move |session| session.add_torrent_from(params, &options, None, original)).await;
        answer.map(drop).ok_or(Ended)
    }

    /// A subfolder becomes a part of the category or of the save path.
    fn options_for(&self, file: &Found, options: &WatchedFolderOptions) -> AddOptions {
        let mut options = options.add.clone();
        if file.subfolder.as_str().is_empty() {
            return options;
        }
        if !options.auto_tmm.unwrap_or_else(|| self.core.settings.auto_tmm_by_default()) {
            options.save_path.push(&file.subfolder);
        } else if options.category.is_empty() {
            options.category = file.subfolder.to_string();
        } else {
            options.category = format!("{}/{}", options.category, file.subfolder);
        }
        options
    }
}

/// `None` if `work` panicked.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    spawn_blocking(work).await.ok()
}

async fn at(time: Option<Instant>) {
    match time {
        Some(time) => sleep_until(time).await,
        None => std::future::pending().await,
    }
}

async fn changes(notifier: &mut Option<Notifier>) -> Option<Vec<Change>> {
    match notifier {
        Some(notifier) => notifier.changes().await,
        None => std::future::pending().await,
    }
}

/// As in upstream, a file that cannot be deleted stays and is added again later.
async fn remove(path: &Utf8Path) {
    let path = path.to_owned();
    blocking(move || drop(fs::remove_file(path))).await;
}

/// As `QFile::rename`, this does not replace another file.
fn reject(path: &Utf8Path) {
    let rejected = Utf8PathBuf::from(format!("{path}.qbt_rejected"));
    if rejected.symlink_metadata().is_err() {
        // A file that stays is tried again.
        let _ = fs::rename(path, rejected);
    }
}

/// `None` if the file is too big.
fn read_lines(path: &Utf8Path) -> Result<Option<Vec<String>>, String> {
    let describe = |error: io::Error| {
        let text = error.to_string();
        text.split(" (os error").next().unwrap_or_default().to_owned()
    };
    if fs::metadata(path).map_err(describe)?.len() > MAX_MAGNET_FILE_SIZE {
        return Ok(None);
    }
    let text = from_latin1(&fs::read(path).map_err(describe)?);
    Ok(Some(text.lines().map(|line| line.trim().to_owned()).collect()))
}

/// The torrent and magnet files in `root`, without hidden ones. Subfolders that are in `others` are
/// watched on their own.
fn find(root: &Utf8Path, recursive: bool, others: &HashSet<Utf8PathBuf>) -> Vec<Found> {
    let mut found = Vec::new();
    let mut folders = vec![root.to_owned()];
    // A link may lead back to a folder above it.
    let mut seen = HashSet::new();
    while let Some(folder) = folders.pop() {
        let Ok(metadata) = fs::metadata(&folder) else { continue };
        if !seen.insert((metadata.dev(), metadata.ino())) {
            continue;
        }
        let Ok(entries) = fs::read_dir(&folder) else { continue };
        let names = entries.filter_map(|entry| entry.ok()?.file_name().into_string().ok());
        let mut paths: Vec<_> = names.filter(|name| !name.starts_with('.')).map(|name| folder.join(name)).collect();
        paths.sort();
        let subfolder = if folder == root { Utf8PathBuf::new() } else { relative_path(root, &folder) };
        for path in paths {
            let name = path.as_str().to_ascii_lowercase();
            // This follows links.
            let Ok(metadata) = fs::metadata(&path) else { continue };
            if metadata.is_file() && (name.ends_with(".torrent") || name.ends_with(".magnet")) {
                found.push(Found { path, subfolder: subfolder.clone() });
            } else if metadata.is_dir() && recursive && !others.contains(&path) {
                folders.push(path);
            }
        }
    }
    found
}
