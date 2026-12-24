//! Copies of the torrent files that were added. Ported from `SessionImpl::backupTorrentFile`,
//! `handleTorrentFinished` and upstream's `keyvaluedatastorage.cpp`, whose database it shares.

use std::fs::{self, OpenOptions};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::{self, JoinHandle};

use mr_config::{Utf8Path, Utf8PathBuf, clean_path, write_atomic};
use mr_engine::AddParams;
use rusqlite::{Connection, OptionalExtension};

use crate::{Log, LogKind, TorrentId};

/// What the user added.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum Original {
    File(Utf8PathBuf),
    Magnet(String),
    #[default]
    Data,
}

pub(crate) enum Job {
    Add {
        params: Box<AddParams>,
        original: Original,
        directory: Utf8PathBuf,
    },
    /// Writes the file of a magnet link into `write`, or moves a file that exists to `move_to`.
    Complete {
        write: Option<(Box<AddParams>, Utf8PathBuf)>,
        move_to: Option<Utf8PathBuf>,
    },
    /// Upstream loses the backup of a torrent whose ID changes with its metadata.
    ChangeId(TorrentId),
    Remove {
        delete_file: bool,
    },
}

struct Request {
    id: TorrentId,
    name: String,
    job: Job,
}

/// Works on a thread of its own, in order. Dropping this finishes the work.
pub(crate) struct Backups {
    requests: Option<Sender<Request>>,
    worker: Option<JoinHandle<()>>,
}

impl Backups {
    /// Relative folders are below `data`.
    pub fn start(data: Utf8PathBuf, log: Arc<Log>) -> Self {
        let (requests, receiver) = channel();
        let worker = thread::spawn(move || Worker { data, log, registry: None }.run(&receiver));
        Self { requests: Some(requests), worker: Some(worker) }
    }

    pub fn send(&self, id: TorrentId, name: String, job: Job) {
        let sent = self.requests.as_ref().map(|requests| requests.send(Request { id, name, job }));
        debug_assert!(matches!(sent, Some(Ok(()))), "the worker outlives its sender");
    }
}

impl Drop for Backups {
    fn drop(&mut self) {
        self.requests = None;
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct Worker {
    data: Utf8PathBuf,
    log: Arc<Log>,
    /// Says where the backup of each torrent is, or from which magnet link to make it.
    registry: Option<Connection>,
}

impl Worker {
    fn run(mut self, requests: &Receiver<Request>) {
        for Request { id, name, job } in requests {
            if let Err(error) = self.perform(id, &name, job) {
                let text = format!("Backup of .torrent files: the database failed. Error: {error}");
                self.log.add(LogKind::Warning, text);
            }
        }
    }

    /// Opens the registry. `None` if there is none and `create` is off.
    fn registry(&mut self, create: bool) -> rusqlite::Result<Option<&Connection>> {
        let path = self.data.join("BackupTorrentFiles.db");
        if self.registry.is_none() && (create || path.exists()) {
            // Magnet links can hold passkeys. If this fails, SQLite says why.
            let _ = OpenOptions::new().append(true).create(true).mode(0o600).open(&path);
            let connection = Connection::open(path)?;
            connection.execute_batch(
                "CREATE TABLE IF NOT EXISTS `QBT_KeyValueDataStorage_BackupTorrentFiles` \
                 (id INTEGER PRIMARY KEY, key TEXT NOT NULL UNIQUE, value BLOB)",
            )?;
            self.registry = Some(connection);
        }
        Ok(self.registry.as_ref())
    }

    fn entry(&mut self, id: TorrentId) -> rusqlite::Result<Option<String>> {
        let Some(registry) = self.registry(false)? else { return Ok(None) };
        let query = "SELECT value FROM `QBT_KeyValueDataStorage_BackupTorrentFiles` WHERE key = ?1";
        let value = registry.query_row(query, [id.to_string()], |row| row.get::<_, Option<String>>(0)).optional()?;
        Ok(value.flatten().filter(|value| !value.is_empty()))
    }

    fn set_entry(&mut self, id: TorrentId, value: &str) -> rusqlite::Result<()> {
        if let Some(registry) = self.registry(true)? {
            registry.execute(
                "INSERT INTO `QBT_KeyValueDataStorage_BackupTorrentFiles` (key, value) VALUES (?1, ?2) \
                 ON CONFLICT (key) DO UPDATE SET value = ?2",
                [&id.to_string(), value],
            )?;
        }
        Ok(())
    }

    fn remove_entry(&mut self, id: TorrentId) -> rusqlite::Result<()> {
        if let Some(registry) = self.registry(false)? {
            let statement = "DELETE FROM `QBT_KeyValueDataStorage_BackupTorrentFiles` WHERE key = ?1";
            registry.execute(statement, [id.to_string()])?;
        }
        Ok(())
    }

    fn perform(&mut self, id: TorrentId, name: &str, job: Job) -> rusqlite::Result<()> {
        match job {
            Job::Add { params, original, directory } => {
                let path = self.free_path(&directory, name);
                let is_copied = matches!(&original, Original::File(file) if copy(file, &path).is_ok());
                match (if is_copied { Ok(()) } else { write(&params, &path) }, original) {
                    (Ok(()), _) => self.set_entry(id, entry_of(&directory, &path).as_str()),
                    // The file follows when the metadata is there.
                    (Err(_), Original::Magnet(uri)) => self.set_entry(id, &uri),
                    (Err(error), _) => {
                        self.log_failure(name, &path, &error);
                        Ok(())
                    }
                }
            }
            Job::Complete { write: new, move_to } => match (self.entry(id)?, new, move_to) {
                (Some(entry), Some((params, directory)), _) if is_magnet(&entry) => {
                    self.write_magnet(id, name, &entry, *params, &directory)
                }
                (Some(entry), _, Some(directory)) if !is_magnet(&entry) => self.move_file(id, name, &entry, &directory),
                _ => Ok(()),
            },
            Job::ChangeId(previous) => match self.entry(previous)? {
                Some(entry) => {
                    self.set_entry(id, &entry)?;
                    self.remove_entry(previous)
                }
                None => Ok(()),
            },
            Job::Remove { delete_file } => {
                if delete_file && let Some(entry) = self.entry(id)?.filter(|entry| !is_magnet(entry)) {
                    let path = self.resolve(Utf8Path::new(&entry));
                    if let Err(error) = fs::remove_file(&path)
                        && error.kind() != io::ErrorKind::NotFound
                    {
                        let text = format!(
                            "Could not remove .torrent file backup. Torrent: \"{name}\". File: \"{path}\". Reason: {error}"
                        );
                        self.log.add(LogKind::Normal, text);
                    }
                }
                self.remove_entry(id)
            }
        }
    }

    /// The file gets the trackers of the link, not those that were added since.
    fn write_magnet(
        &mut self,
        id: TorrentId,
        name: &str,
        uri: &str,
        mut params: AddParams,
        directory: &Utf8Path,
    ) -> rusqlite::Result<()> {
        let Ok(link) = crate::parse_magnet(uri) else {
            let text = format!("Could not parse backup Magnet URI. Torrent: \"{name}\". URI: \"{uri}\".");
            self.log.add(LogKind::Normal, text);
            return Ok(());
        };
        let (mut fields, link) = (params.fields(), link.fields());
        (fields.trackers, fields.url_seeds) = (link.trackers, link.url_seeds);
        params.set_fields(&fields);
        let path = self.free_path(directory, name);
        match write(&params, &path) {
            Ok(()) => self.set_entry(id, entry_of(directory, &path).as_str()),
            Err(error) => {
                self.log_failure(name, &path, &error);
                Ok(())
            }
        }
    }

    fn move_file(&mut self, id: TorrentId, name: &str, entry: &str, directory: &Utf8Path) -> rusqlite::Result<()> {
        let old = self.resolve(Utf8Path::new(entry));
        if old.parent() == Some(&*self.resolve(directory)) {
            return Ok(());
        }
        let path = self.free_path(directory, name);
        if rename(&old, &path).is_ok() {
            return self.set_entry(id, entry_of(directory, &path).as_str());
        }
        let text = format!("Could not move .torrent file backup. Torrent: \"{name}\". File: \"{old}\".");
        self.log.add(LogKind::Normal, text);
        Ok(())
    }

    fn log_failure(&self, name: &str, path: &Utf8Path, reason: &str) {
        let text = format!(
            "Failed to backup .torrent file. Torrent: \"{name}\". Destination: \"{path}\". Reason: \"{reason}\""
        );
        self.log.add(LogKind::Warning, text);
    }

    fn resolve(&self, path: &Utf8Path) -> Utf8PathBuf {
        clean_path(self.data.join(path).as_str())
    }

    /// A path in `directory` that no file has yet.
    fn free_path(&self, directory: &Utf8Path, name: &str) -> Utf8PathBuf {
        let (directory, name) = (self.resolve(directory), valid_file_name(name));
        let numbered = (1_u32..).map(|number| format!("{name} ({number}).torrent"));
        let mut paths = std::iter::once(format!("{name}.torrent")).chain(numbered).map(|name| directory.join(name));
        paths.find(|path| !path.exists()).expect("the numbers do not end")
    }
}

/// Relative if the folder in the settings is, so that the profile can move.
fn entry_of(directory: &Utf8Path, path: &Utf8Path) -> Utf8PathBuf {
    if directory.is_absolute() { path.to_owned() } else { directory.join(path.file_name().unwrap_or_default()) }
}

fn is_magnet(entry: &str) -> bool {
    entry.get(..7).is_some_and(|start| start.eq_ignore_ascii_case("magnet:"))
}

fn write(params: &AddParams, path: &Utf8Path) -> Result<(), String> {
    let data = params.to_torrent_file().map_err(|error| error.to_string())?;
    write_atomic(path, &data).map_err(|error| error.to_string())
}

/// Reads all of it first, because the file may be deleted at any moment after it was added.
fn copy(from: &Utf8Path, to: &Utf8Path) -> io::Result<()> {
    write_atomic(to, &fs::read(from)?)
}

fn rename(from: &Utf8Path, to: &Utf8Path) -> io::Result<()> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    match fs::rename(from, to) {
        Err(error) if error.kind() == io::ErrorKind::CrossesDevices => {
            copy(from, to)?;
            fs::remove_file(from)
        }
        result => result,
    }
}

/// Ported from `Utils::Fs::toValidFileName`.
pub fn valid_file_name(name: &str) -> String {
    let name = name.trim();
    if matches!(name, "" | "." | "..") {
        return "_".to_owned();
    }
    let mut valid = String::with_capacity(name.len());
    for c in name.chars() {
        if c != '/' && !c.is_ascii_control() {
            valid.push(c);
        } else if !valid.ends_with('_') {
            valid.push('_');
        }
    }
    valid
}

#[cfg(test)]
mod tests {
    use super::valid_file_name;

    #[test]
    fn file_names() {
        for (name, expected) in [
            (" a b ", "a b"),
            ("a//b\n/c", "a_b_c"),
            ("a_/b", "a_b"),
            ("..", "_"),
            ("", "_"),
            ("...", "..."),
            ("a:b", "a:b"),
        ] {
            assert_eq!(valid_file_name(name), expected);
        }
    }
}
