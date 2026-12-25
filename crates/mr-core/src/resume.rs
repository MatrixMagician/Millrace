//! What the session keeps about its torrents between runs, in files or in a database. The setting
//! says which. When the torrents are in the other one, the session moves them as it restores them.

use std::fs;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};

use mr_config::{Profile, Utf8Path, Utf8PathBuf, clean_path};
use mr_engine::{AddParams, EngineError, LoadLimits, TorrentFlags};
use rusqlite::Connection;

use crate::bencode::{BencodeError, Dictionary};
use crate::{Log, LogKind, OperatingMode, TorrentId, TorrentParams};

mod database;
mod files;

#[derive(Debug, thiserror::Error)]
pub enum ResumeError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Database(#[from] rusqlite::Error),
    #[error("Database is corrupted.")]
    Version,
    #[error("Not found.")]
    NotFound,
    #[error("Cannot parse resume data: {0}")]
    ResumeData(EngineError),
    #[error("Cannot parse resume data: {0}")]
    Format(#[from] BencodeError),
    #[error("Cannot parse torrent info: {0}")]
    Metadata(EngineError),
    #[error("Mismatching info-hash detected in resume data")]
    HashMismatch,
    #[error("Corrupted resume data: save_path is invalid")]
    SavePath,
    #[error("Resume data is invalid: neither metadata nor info-hash was found")]
    NoIdentity,
}

enum Job {
    Store(TorrentId, Box<TorrentParams>),
    Remove(TorrentId),
    StoreQueue(Vec<TorrentId>),
    /// Every torrent is in its new place. `keep_old` if some could not be read in the old one.
    EndMove {
        keep_old: bool,
    },
}

/// Where torrents are read from.
enum Source {
    Files(Utf8PathBuf),
    Database(Connection),
}

/// Writes happen on a thread of their own, in order. Dropping the store finishes them.
pub struct ResumeStore {
    /// `None` once the torrents are restored.
    source: Mutex<Option<Source>>,
    profile: Arc<Profile>,
    limits: LoadLimits,
    /// Known torrents, those in the queue first.
    torrents: Vec<TorrentId>,
    queued: usize,
    is_moving: bool,
    has_unreadable: AtomicBool,
    jobs: Option<Sender<Job>>,
    worker: Option<JoinHandle<()>>,
}

impl ResumeStore {
    /// `use_database` is the setting. The torrents come from the database whenever there is one.
    /// Ported from `SessionImpl::prepareStartup`.
    pub fn open(
        profile: Arc<Profile>,
        use_database: bool,
        limits: LoadLimits,
        log: Arc<Log>,
    ) -> Result<Self, ResumeError> {
        let directory = profile.directories.data.join("BT_backup");
        let database_path = profile.directories.data.join("torrents.db");
        let existing = database::open(&database_path)?;
        let is_moving = existing.is_some() != use_database;
        if !use_database || is_moving {
            fs::create_dir_all(&directory)?;
        }
        let (torrents, queued) = match &existing {
            Some(connection) => database::torrents(connection)?,
            None => files::torrents(&directory, &log)?,
        };
        let target = match (use_database, is_moving) {
            (false, _) => Target::Files { directory: directory.clone(), old: is_moving.then_some(database_path) },
            (true, false) => Target::Database(Connection::open(&database_path)?),
            (true, true) => Target::Database(database::create(&database_path, &log)?),
        };
        let source = existing.map_or(Source::Files(directory), Source::Database);

        let (jobs, receiver) = channel();
        let writer = Writer { target, is_moving, profile: Arc::clone(&profile), log };
        let worker = thread::Builder::new().name("resume-data".to_owned()).spawn(move || writer.run(&receiver))?;
        Ok(Self {
            source: Mutex::new(Some(source)),
            profile,
            limits,
            torrents,
            queued,
            is_moving,
            has_unreadable: AtomicBool::new(false),
            jobs: Some(jobs),
            worker: Some(worker),
        })
    }

    /// The torrents found when the store was opened, in queue order.
    pub fn torrents(&self) -> &[TorrentId] {
        &self.torrents
    }

    /// Whether each torrent that is loaded has to be stored again, because the setting has changed.
    pub fn is_moving(&self) -> bool {
        self.is_moving
    }

    /// Works until `finish_loading`.
    pub fn load(&self, id: TorrentId) -> Result<TorrentParams, ResumeError> {
        let loaded = match &*self.source.lock().unwrap_or_else(PoisonError::into_inner) {
            Some(Source::Files(directory)) => files::load(directory, id, &self.profile, self.limits),
            Some(Source::Database(connection)) => database::load(connection, id, &self.profile, self.limits),
            None => Err(ResumeError::NotFound),
        };
        if loaded.is_err() {
            self.has_unreadable.store(true, Ordering::Relaxed);
        }
        loaded
    }

    /// Every torrent was loaded, and stored again if they are moving. Until then, a program that ends
    /// leaves the old place as it was.
    pub fn finish_loading(&self) {
        // This closes a database that is about to be deleted.
        *self.source.lock().unwrap_or_else(PoisonError::into_inner) = None;
        if self.is_moving {
            self.store_queue(self.torrents[..self.queued].to_vec());
            self.send(Job::EndMove { keep_old: self.has_unreadable.load(Ordering::Relaxed) });
        }
    }

    pub fn store(&self, id: TorrentId, params: TorrentParams) {
        self.send(Job::Store(id, Box::new(params)));
    }

    pub fn remove(&self, id: TorrentId) {
        self.send(Job::Remove(id));
    }

    pub fn store_queue(&self, queue: Vec<TorrentId>) {
        self.send(Job::StoreQueue(queue));
    }

    fn send(&self, job: Job) {
        let sent = self.jobs.as_ref().map(|jobs| jobs.send(job));
        debug_assert!(matches!(sent, Some(Ok(()))), "the writer outlives the store");
    }
}

impl Drop for ResumeStore {
    fn drop(&mut self) {
        // Closing the channel lets the writer finish what is queued and stop.
        self.jobs = None;
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

enum Target {
    /// `old` is the database that the torrents come from.
    Files {
        directory: Utf8PathBuf,
        old: Option<Utf8PathBuf>,
    },
    Database(Connection),
}

struct Writer {
    target: Target,
    is_moving: bool,
    profile: Arc<Profile>,
    log: Arc<Log>,
}

impl Writer {
    /// Jobs that wait together share one transaction. A move to the database is one as a whole, so it
    /// is undone if the program ends before it is complete.
    fn run(mut self, jobs: &Receiver<Job>) {
        let mut in_transaction = self.is_moving;
        loop {
            let job = match jobs.try_recv() {
                Ok(job) => job,
                Err(TryRecvError::Disconnected) if self.is_moving => return,
                Err(_) => {
                    if in_transaction && !self.is_moving {
                        self.control("COMMIT");
                        in_transaction = false;
                    }
                    let Ok(job) = jobs.recv() else { return };
                    job
                }
            };
            if !in_transaction {
                self.control("BEGIN IMMEDIATE");
                in_transaction = true;
            }
            self.perform(job);
        }
    }

    fn control(&self, statement: &str) {
        if let Target::Database(connection) = &self.target
            && let Err(error) = connection.execute_batch(statement)
        {
            let text = format!("Save resume data transaction failed. Error: {error}");
            self.log.add(LogKind::Critical, text);
        }
    }

    fn perform(&mut self, job: Job) {
        let log = &self.log;
        let critical = |text: String| log.add(LogKind::Critical, text);
        match (&mut self.target, job) {
            (Target::Files { directory, old }, Job::Store(id, params)) => {
                if !files::store(directory, id, *params, &self.profile, log) {
                    // The database still has this torrent, so it must not go.
                    old.take_if(|_| self.is_moving);
                }
            }
            (Target::Files { directory, .. }, Job::Remove(id)) => files::remove(directory, id, log),
            (Target::Files { directory, .. }, Job::StoreQueue(queue)) => files::store_queue(directory, &queue, log),
            (Target::Files { old, .. }, Job::EndMove { keep_old }) => {
                self.is_moving = false;
                if let Some(path) = old.take()
                    && let Err(error) = database::retire(&path, keep_old)
                {
                    critical(format!("Couldn't remove '{path}'. Error: {error}"));
                }
            }
            (Target::Database(connection), Job::Store(id, params)) => {
                if let Err(error) = database::store(connection, id, *params, &self.profile) {
                    critical(format!("Couldn't store resume data for torrent '{id}'. Error: {error}"));
                }
            }
            (Target::Database(connection), Job::Remove(id)) => {
                if let Err(error) = database::remove(connection, id) {
                    critical(format!("Couldn't delete resume data of torrent '{id}'. Error: {error}"));
                }
            }
            (Target::Database(connection), Job::StoreQueue(queue)) => {
                if let Err(error) = database::store_queue(connection, &queue) {
                    critical(format!("Couldn't store torrents queue positions. Error: {error}"));
                }
            }
            (Target::Database(_), Job::EndMove { .. }) => self.is_moving = false,
        }
    }
}

/// Makes the paths of an imported profile absolute if they are relative to `old_base`, the folder that
/// `--relative-fastresume` counted from there. Returns the number of torrents.
pub fn adopt_torrents(profile: &Profile, old_base: &Utf8Path, limits: LoadLimits) -> Result<usize, ResumeError> {
    // The torrents stay where they are. The first start moves them if the settings say so.
    let has_database = profile.directories.data.join("torrents.db").exists();
    let profile = Arc::new(profile.with_absolute_paths());
    let store = ResumeStore::open(profile, has_database, limits, Arc::default())?;
    let is_relative = |path: &Utf8Path| !path.as_str().is_empty() && path.is_relative();
    for &id in store.torrents() {
        // The session reports a damaged torrent when it starts.
        let Ok(mut params) = store.load(id) else { continue };
        let mut fields = params.engine.fields();
        let mut location = Utf8PathBuf::from(&fields.save_path);
        let mut paths = [&mut location, &mut params.save_path, &mut params.download_path];
        if !paths.iter().any(|path| is_relative(path)) {
            continue;
        }
        for path in paths.iter_mut().filter(|path| is_relative(path)) {
            **path = clean_path(old_base.join(&**path).as_str());
        }
        fields.save_path = location.into_string();
        params.engine.set_fields(&fields);
        store.store(id, params);
    }
    Ok(store.torrents().len())
}

/// The engine's part of the resume data, and the torrent file of a torrent with metadata.
fn encode_engine(params: &mut TorrentParams, profile: &Profile) -> Result<(Dictionary, Option<Vec<u8>>), ResumeError> {
    let mut fields = params.engine.fields();
    fields.save_path = profile.to_portable(Utf8Path::new(&fields.save_path)).into_string();
    let mut flags = TorrentFlags::from_bits_retain(fields.flags);
    if params.stopped {
        flags.insert(TorrentFlags::PAUSED);
        flags.remove(TorrentFlags::AUTO_MANAGED);
    } else if params.operating_mode == OperatingMode::AutoManaged {
        flags.insert(TorrentFlags::AUTO_MANAGED);
    } else {
        flags.remove(TorrentFlags::PAUSED | TorrentFlags::AUTO_MANAGED);
    }
    fields.flags = flags.bits();
    params.engine.set_fields(&fields);

    let mut data = Dictionary::parse(&params.engine.to_resume_data().map_err(ResumeError::ResumeData)?)?;
    let metadata = params.engine.info().has_metadata.then(|| {
        let mut metadata = Dictionary::default();
        for key in ["info", "creation date", "created by", "comment"] {
            data.move_to(&mut metadata, key);
        }
        metadata.encode()
    });
    Ok((data, metadata))
}

fn decode_engine(
    data: &[u8],
    metadata: Option<&[u8]>,
    profile: &Profile,
    limits: LoadLimits,
) -> Result<AddParams, ResumeError> {
    let mut engine = AddParams::from_resume_data(data, limits).map_err(ResumeError::ResumeData)?;
    if let Some(metadata) = metadata {
        let torrent = AddParams::from_torrent(metadata, limits).map_err(ResumeError::Metadata)?;
        let (stored, actual) = (engine.info().info_hashes, torrent.info().info_hashes);
        if (stored.has_v1 && stored.v1 != actual.v1) || (stored.has_v2 && stored.v2 != actual.v2) {
            return Err(ResumeError::HashMismatch);
        }
        engine.copy_metadata(&torrent);
    }
    let mut fields = engine.fields();
    let save_path = profile.from_portable(&clean_path(&fields.save_path));
    if save_path.as_str().is_empty() {
        return Err(ResumeError::SavePath);
    }
    if !engine.info().has_metadata && !Dictionary::parse(data)?.contains("info-hash") {
        return Err(ResumeError::NoIdentity);
    }
    fields.save_path = save_path.into_string();
    engine.set_fields(&fields);
    Ok(engine)
}

/// Takes the flag off. Upstream has a stop condition of its own for this.
fn has_stop_when_ready(engine: &mut AddParams) -> bool {
    let mut fields = engine.fields();
    let mut flags = TorrentFlags::from_bits_retain(fields.flags);
    let had = flags.contains(TorrentFlags::STOP_WHEN_READY);
    flags.remove(TorrentFlags::STOP_WHEN_READY);
    fields.flags = flags.bits();
    engine.set_fields(&fields);
    had
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Arc;

    use mr_config::{Profile, ProfileOptions, Utf8Path, Utf8PathBuf};
    use mr_engine::{TorrentFlags, versions};
    use tempfile::TempDir;

    use rusqlite::Connection;
    use rusqlite::types::Value;

    use super::{ResumeStore, adopt_torrents, files};
    use crate::bencode::Dictionary;
    use crate::{ContentLayout, Log, OperatingMode, Tag, TorrentId, TorrentParams};

    /// A profile that upstream wrote. `cargo xtask record-profile` records it again.
    const CORPUS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/corpus/upstream-profile");

    /// What upstream made of the same torrents. `cargo xtask record-database` records it again.
    const DATABASE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/corpus/torrents.db");

    fn profile(root: &TempDir, relative_paths: bool) -> Arc<Profile> {
        let root = Utf8PathBuf::from_path_buf(root.path().to_owned()).unwrap();
        let options = ProfileOptions { root: Some(root), relative_paths, ..ProfileOptions::default() };
        Arc::new(Profile::open("test", &options).unwrap())
    }

    fn open(root: &TempDir, relative_paths: bool) -> (ResumeStore, Arc<Log>, Utf8PathBuf) {
        open_as(root, relative_paths, false)
    }

    fn open_as(root: &TempDir, relative_paths: bool, use_database: bool) -> (ResumeStore, Arc<Log>, Utf8PathBuf) {
        let profile = profile(root, relative_paths);
        let backup = profile.directories.data.join("BT_backup");
        let log = Arc::new(Log::default());
        let store = ResumeStore::open(profile, use_database, mr_swarm::LIMITS, Arc::clone(&log));
        (store.unwrap(), log, backup)
    }

    /// Upstream's files in a new profile.
    fn upstream(root: &TempDir) -> (ResumeStore, Arc<Log>, Utf8PathBuf) {
        let (store, _, backup) = open(root, false);
        drop(store);
        for entry in fs::read_dir(format!("{CORPUS}/data/BT_backup")).unwrap() {
            let entry = entry.unwrap();
            fs::copy(entry.path(), backup.join(entry.file_name().to_str().unwrap())).unwrap();
        }
        open(root, false)
    }

    fn load_all(store: &ResumeStore) -> Vec<(TorrentId, TorrentParams)> {
        store
            .torrents()
            .iter()
            .map(|&id| (id, store.load(id).unwrap_or_else(|error| panic!("{id}: {error}"))))
            .collect()
    }

    /// One line per key that differs. Tag order depends on the locale upstream ran in. `trees` is left
    /// out, because libtorrent 2.0 itself changes it: when it reads a torrent that has files without a
    /// hash tree, it gives the masks after them to the wrong files.
    fn differences(id: TorrentId, ours: &[u8], theirs: &[u8]) -> Vec<String> {
        let (ours, theirs) = (Dictionary::parse(ours).unwrap(), Dictionary::parse(theirs).unwrap());
        let sorted = |dictionary: &Dictionary| {
            let mut tags = dictionary.strings("qBt-tags");
            tags.sort();
            tags
        };
        assert_eq!(sorted(&ours), sorted(&theirs), "{id}");
        let expected = ["qBt-tags", "trees", "libtorrent-version"];
        let keys = ours.keys().chain(theirs.keys()).filter(|key| !expected.contains(&key.as_str()));
        let same_library = versions().libtorrent.starts_with("2.0.");
        let compared = keys.filter(|key| same_library || key.starts_with("qBt-") || key == "info");
        let changed = compared.filter(|key| ours.raw(key) != theirs.raw(key));
        let show = |dictionary: &Dictionary, key: &str| {
            dictionary.raw(key).map(|value| String::from_utf8_lossy(value).into_owned())
        };
        let mut lines: Vec<_> = changed
            .map(|key| format!("{id} {key}: ours {:?}, upstream {:?}", show(&ours, &key), show(&theirs, &key)))
            .collect();
        lines.dedup();
        lines
    }

    #[test]
    fn rewrites_upstreams_files_unchanged() {
        let root = TempDir::new().unwrap();
        let (store, _, backup) = upstream(&root);
        let torrents = load_all(&store);
        assert_eq!(torrents.len(), 13);
        for (id, params) in torrents.iter().cloned() {
            assert_eq!(TorrentId::new(&params.engine.info().info_hashes), id);
            store.store(id, params);
        }
        store.store_queue(store.torrents().to_vec());
        drop(store);

        let mut wrong = Vec::new();
        let mut compared = 0;
        for entry in fs::read_dir(format!("{CORPUS}/data/BT_backup")).unwrap() {
            let name = entry.unwrap().file_name().into_string().unwrap();
            let read = |directory: &Utf8Path| fs::read(directory.join(&name)).unwrap();
            let (ours, theirs) = (read(&backup), read(Utf8Path::new(&format!("{CORPUS}/data/BT_backup"))));
            compared += 1;
            if name == "queue" {
                assert_eq!(ours, theirs);
            } else {
                wrong.extend(differences(name.split('.').next().unwrap().parse().unwrap(), &ours, &theirs));
            }
        }
        assert_eq!(compared, 26);
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// What upstream's Web API said about each torrent when it saved them.
    #[test]
    fn reads_what_upstream_meant() {
        let root = TempDir::new().unwrap();
        let (store, ..) = upstream(&root);
        let text = fs::read_to_string(format!("{CORPUS}/torrents.json")).unwrap();
        let infos: Vec<serde_json::Value> = serde_json::from_str(&text).unwrap();
        for info in &infos {
            let id: TorrentId = info["hash"].as_str().unwrap().parse().unwrap();
            let params = store.load(id).unwrap();
            let mut tags: Vec<_> = info["tags"].as_str().unwrap().split(", ").filter_map(Tag::new).collect();
            tags.sort();
            assert_eq!(params.tags.iter().cloned().collect::<Vec<_>>(), tags, "{id}");
            assert_eq!(params.category, info["category"].as_str().unwrap(), "{id}");
            assert_eq!(params.auto_tmm, info["auto_tmm"].as_bool().unwrap(), "{id}");
            assert_eq!(params.first_last_piece_priority, info["f_l_piece_prio"].as_bool().unwrap(), "{id}");
            assert_eq!(params.operating_mode == OperatingMode::Forced, info["force_start"].as_bool().unwrap(), "{id}");
            let sequential = TorrentFlags::from_bits_retain(params.engine.fields().flags)
                .contains(TorrentFlags::SEQUENTIAL_DOWNLOAD);
            assert_eq!(sequential, info["seq_dl"].as_bool().unwrap(), "{id}");
            if !params.auto_tmm {
                assert_eq!(params.save_path, info["save_path"].as_str().unwrap(), "{id}");
                assert_eq!(params.download_path, info["download_path"].as_str().unwrap(), "{id}");
            }
        }
        assert_eq!(infos.len(), 13);
    }

    /// The recorded profile has no finished torrent and none with a certificate.
    #[test]
    fn the_end_of_a_download_and_the_certificate_are_kept_by_both_stores() {
        const SSL: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/parity/fixtures/ssl");
        let [certificate, key, dh] =
            ["certificate", "key", "dh"].map(|name| fs::read(format!("{SSL}/{name}.pem")).unwrap());
        let texts = [("Certificate", &certificate), ("PrivateKey", &key), ("DhParams", &dh)];
        let root = TempDir::new().unwrap();
        let (store, _, backup) = upstream(&root);
        let id = store.torrents()[0];
        drop(store);
        let file = backup.join(format!("{id}.fastresume"));
        let mut data = Dictionary::parse(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(data.integer("qBt-seedStatus"), Some(0));
        data.set_integer("qBt-seedStatus", 1);
        texts.iter().for_each(|(name, text)| data.set_string(&format!("qBt-ssl{name}"), text));
        fs::write(&file, data.encode()).unwrap();

        let check = |store: &ResumeStore| {
            let params = store.load(id).unwrap();
            assert!(params.finished);
            assert_eq!(
                [&params.ssl.certificate, &params.ssl.private_key, &params.ssl.dh_params],
                [&certificate, &key, &dh]
            );
        };
        let (store, ..) = open_as(&root, false, true);
        check(&store);
        restore_all(&store);
        drop(store);
        let columns = "SELECT has_seed_status, ssl_certificate, ssl_private_key, ssl_dh_params FROM torrents \
            WHERE torrent_id = ?1";
        let row: (i64, String, String, String) = Connection::open(database_path(&root))
            .unwrap()
            .query_row(columns, [id.to_string()], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))
            .unwrap();
        let text = |bytes: &[u8]| String::from_utf8(bytes.to_vec()).unwrap();
        assert_eq!(row, (1, text(&certificate), text(&key), text(&dh)));
        let (store, ..) = open_as(&root, false, true);
        assert!(!store.is_moving());
        check(&store);
        drop(store);

        let (store, ..) = open(&root, false);
        restore_all(&store);
        drop(store);
        let data = Dictionary::parse(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(data.integer("qBt-seedStatus"), Some(1));
        for (name, text) in texts {
            assert_eq!(data.string(&format!("qBt-ssl{name}")), Some(&text[..]), "{name}");
        }
    }

    #[test]
    fn fields_of_older_versions_are_understood() {
        let root = TempDir::new().unwrap();
        let (store, _, backup) = upstream(&root);
        let id = store.torrents()[0];
        let file = backup.join(format!("{id}.fastresume"));
        let recorded = Dictionary::parse(&fs::read(&file).unwrap()).unwrap();
        for (has_root, layout) in [
            (Some(1), ContentLayout::Original),
            (Some(0), ContentLayout::NoSubfolder),
            (None, ContentLayout::NoSubfolder),
        ] {
            let mut old = Dictionary::default();
            let mut rest = Dictionary::parse(&recorded.encode()).unwrap();
            for key in recorded.keys().filter(|key| key != "qBt-contentLayout") {
                rest.move_to(&mut old, &key);
            }
            has_root.inspect(|has_root| old.set_integer("qBt-hasRootFolder", *has_root));
            old.set_string("qBt-ratioLimit", "1.25");
            fs::write(&file, old.encode()).unwrap();
            let params = store.load(id).unwrap();
            assert_eq!((params.content_layout, params.share_limits.ratio), (layout, 1.25), "{has_root:?}");
        }
    }

    #[test]
    fn a_portable_profile_can_move() {
        let source = TempDir::new().unwrap();
        let (_, mut params) = load_all(&upstream(&source).0).pop().unwrap();
        let (first, second) = (TempDir::new().unwrap(), TempDir::new().unwrap());
        let (store, _, backup) = open(&first, true);
        let base = |backup: &Utf8Path| backup.parent().unwrap().parent().unwrap().to_owned();
        params.save_path = base(&backup).join("downloads");
        params.auto_tmm = false;
        let id = TorrentId::new(&params.engine.info().info_hashes);
        store.store(id, params);
        drop(store);

        let (store, _, moved) = open(&second, true);
        drop(store);
        for extension in ["fastresume", "torrent"] {
            let name = format!("{id}.{extension}");
            if backup.join(&name).exists() {
                fs::copy(backup.join(&name), moved.join(&name)).unwrap();
            }
        }
        assert_eq!(open(&second, true).0.load(id).unwrap().save_path, base(&moved).join("downloads"));
    }

    #[test]
    fn damaged_files_are_reported_and_removal_deletes_both() {
        let root = TempDir::new().unwrap();
        let (store, log, backup) = upstream(&root);
        let id = store.torrents()[0];
        fs::write(backup.join(format!("{id}.fastresume")), b"d4:qBt-").unwrap();
        assert!(store.load(id).is_err());
        store.remove(id);
        drop(store);
        assert!(!backup.join(format!("{id}.fastresume")).exists() && !backup.join(format!("{id}.torrent")).exists());
        assert!(log.since(None).is_empty());
    }

    /// Upstream ran some of the torrents for a few seconds while it made the database.
    fn differences_but_time(id: TorrentId, ours: &[u8], theirs: &[u8]) -> Vec<String> {
        let mut lines = differences(id, ours, theirs);
        lines.retain(|line| !line.starts_with(&format!("{id} active_time: ")));
        lines
    }

    fn database_path(root: &TempDir) -> Utf8PathBuf {
        profile(root, false).directories.data.join("torrents.db")
    }

    /// The torrents as files, to compare what the two stores read.
    fn as_files(torrents: &[(TorrentId, TorrentParams)]) -> Vec<(TorrentId, Vec<u8>)> {
        let root = TempDir::new().unwrap();
        let profile = profile(&root, false);
        let encode = |params: &TorrentParams| files::encode(params.clone(), &profile).unwrap().0;
        torrents.iter().map(|(id, params)| (*id, encode(params))).collect()
    }

    fn assert_same(ours: &[(TorrentId, TorrentParams)], theirs: &[(TorrentId, TorrentParams)]) {
        let (ours, theirs) = (as_files(ours), as_files(theirs));
        assert_eq!(
            ours.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            theirs.iter().map(|(id, _)| *id).collect::<Vec<_>>()
        );
        let wrong: Vec<_> = ours
            .iter()
            .zip(&theirs)
            .flat_map(|((id, ours), (_, theirs))| differences_but_time(*id, ours, theirs))
            .collect();
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// Does what the session does when it starts.
    fn restore_all(store: &ResumeStore) -> Vec<(TorrentId, TorrentParams)> {
        let torrents = load_all(store);
        if store.is_moving() {
            torrents.iter().cloned().for_each(|(id, params)| store.store(id, params));
        }
        store.finish_loading();
        torrents
    }

    #[test]
    fn reads_upstreams_database_like_its_files() {
        let (root, files) = (TempDir::new().unwrap(), TempDir::new().unwrap());
        fs::copy(DATABASE, database_path(&root)).unwrap();
        let (store, ..) = open_as(&root, false, true);
        assert!(!store.is_moving());
        let torrents = load_all(&store);
        assert_eq!(torrents.len(), 13);
        assert_same(&torrents, &load_all(&upstream(&files).0));
    }

    type Rows = Vec<Vec<(String, Value)>>;

    fn rows(path: &Utf8Path) -> (Vec<String>, Rows) {
        let connection = Connection::open(path).unwrap();
        let mut schema = connection.prepare("SELECT sql FROM sqlite_schema WHERE sql NOT NULL ORDER BY name").unwrap();
        let schema = schema.query_map([], |row| row.get(0)).unwrap().map(Result::unwrap).collect();
        let mut query = connection.prepare("SELECT * FROM torrents ORDER BY queue_position").unwrap();
        let names: Vec<String> = query.column_names().map(str::to_owned).collect();
        let row = |row: &rusqlite::Row| {
            names.iter().enumerate().map(|(index, name)| Ok((name.clone(), row.get(index)?))).collect()
        };
        let rows = query.query_map([], row).unwrap().map(Result::unwrap).collect();
        (schema, rows)
    }

    /// From files to the database, as the setting asks. The result has to be the one of upstream.
    #[test]
    fn writes_the_database_that_upstream_writes() {
        let root = TempDir::new().unwrap();
        drop(upstream(&root));
        let (store, log, backup) = open_as(&root, false, true);
        assert!(store.is_moving());
        restore_all(&store);
        drop(store);
        assert!(log.since(None).is_empty());
        assert!(backup.join("queue").exists());

        let copy = root.path().join("theirs.db");
        fs::copy(DATABASE, &copy).unwrap();
        let ((our_schema, ours), (schema, theirs)) =
            (rows(&database_path(&root)), rows(Utf8Path::from_path(&copy).unwrap()));
        assert_eq!(our_schema, schema);
        let version = |path: &Utf8Path| -> (String, Value) {
            let read = |row: &rusqlite::Row| Ok((row.get(0)?, row.get(1)?));
            Connection::open(path).unwrap().query_row("SELECT name, value FROM meta", [], read).unwrap()
        };
        assert_eq!(version(&database_path(&root)), version(Utf8Path::from_path(&copy).unwrap()));
        assert_eq!((ours.len(), theirs.len()), (13, 13));
        for (ours, theirs) in ours.iter().zip(&theirs) {
            let Value::Text(id) = &theirs[1].1 else { panic!("{:?}", theirs[1]) };
            for ((column, ours), (_, theirs)) in ours.iter().zip(theirs) {
                match (column.as_str(), ours, theirs) {
                    ("id", ..) => {}
                    // Qt tells a text that was never set from an empty one. Both are read as empty.
                    ("comment", Value::Text(ours), Value::Null) => assert_eq!(ours, "", "{id}"),
                    ("libtorrent_resume_data", Value::Blob(ours), Value::Blob(theirs)) => {
                        let wrong = differences_but_time(id.parse().unwrap(), ours, theirs);
                        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
                    }
                    // The order of tags depends on the locale that upstream ran in.
                    ("tags", Value::Text(ours), Value::Text(theirs)) => {
                        let sorted = |tags: &str| {
                            let mut tags: Vec<_> = tags.split(',').map(str::to_owned).collect();
                            tags.sort();
                            tags
                        };
                        assert_eq!(sorted(ours), sorted(theirs), "{id}");
                    }
                    _ => assert_eq!(ours, theirs, "{id} {column}"),
                }
            }
        }
    }

    #[test]
    fn the_database_becomes_files_again() {
        let root = TempDir::new().unwrap();
        fs::copy(DATABASE, database_path(&root)).unwrap();
        let (store, ..) = open_as(&root, false, true);
        let id = store.torrents()[0];
        store.remove(id);
        let mut queue = store.torrents()[1..].to_vec();
        queue.reverse();
        store.store_queue(queue.clone());
        restore_all(&store);
        drop(store);

        let (store, log, _) = open(&root, false);
        assert!(store.is_moving());
        let before = restore_all(&store);
        assert_eq!(before.iter().map(|(id, _)| *id).collect::<Vec<_>>(), queue);
        drop(store);
        assert!(!database_path(&root).exists());
        let (store, ..) = open(&root, false);
        assert!(!store.is_moving());
        assert_same(&load_all(&store), &before);
        assert!(log.since(None).is_empty());
    }

    /// The program may end at any point of a move. The old store then still has everything.
    #[test]
    fn an_interrupted_move_starts_over() {
        let root = TempDir::new().unwrap();
        drop(upstream(&root));
        let (store, ..) = open_as(&root, false, true);
        for (id, params) in load_all(&store).into_iter().take(5) {
            store.store(id, params);
        }
        drop(store);
        let (store, ..) = open_as(&root, false, true);
        assert!(store.is_moving());
        assert_eq!(restore_all(&store).len(), 13);
        drop(store);

        let (store, ..) = open(&root, false);
        let (id, params) = load_all(&store).swap_remove(0);
        store.store(id, params);
        drop(store);
        assert!(database_path(&root).exists());
        assert_eq!(restore_all(&open(&root, false).0).len(), 13);
        assert!(!database_path(&root).exists());
    }

    #[test]
    fn a_database_with_a_damaged_torrent_is_kept() {
        let root = TempDir::new().unwrap();
        let path = database_path(&root);
        fs::copy(DATABASE, &path).unwrap();
        let damage = "UPDATE torrents SET libtorrent_resume_data = 'x' WHERE queue_position = 0";
        Connection::open(&path).unwrap().execute(damage, []).unwrap();
        let (store, ..) = open(&root, false);
        for &id in store.torrents() {
            if let Ok(params) = store.load(id) {
                store.store(id, params);
            }
        }
        store.finish_loading();
        drop(store);
        assert!(!path.exists() && path.with_extension("db.bak").exists());
        assert_eq!(load_all(&open(&root, false).0).len(), 12);
    }

    #[test]
    fn databases_of_older_versions_are_upgraded() {
        const ADDED: [(i64, &str); 9] = [
            (1, "download_path"),
            (2, "stop_condition"),
            (4, "inactive_seeding_time_limit"),
            (5, "ssl_certificate"),
            (5, "ssl_private_key"),
            (5, "ssl_dh_params"),
            (6, "share_limit_action"),
            (8, "comment"),
            (9, "share_limits_mode"),
        ];
        for version in 1..10 {
            let root = TempDir::new().unwrap();
            let path = database_path(&root);
            fs::copy(DATABASE, &path).unwrap();
            let old = Connection::open(&path).unwrap();
            for (_, column) in ADDED.iter().filter(|(last_without, _)| version <= *last_without) {
                old.execute(&format!("ALTER TABLE torrents DROP {column}"), []).unwrap();
            }
            old.execute("UPDATE meta SET value = ?1", [version]).unwrap();
            drop(old);
            let (store, ..) = open_as(&root, false, true);
            assert_eq!(load_all(&store).len(), 13, "{version}");
            let current: i64 =
                Connection::open(&path).unwrap().query_row("SELECT value FROM meta", [], |row| row.get(0)).unwrap();
            assert_eq!(current, 10);
        }
    }

    #[test]
    fn an_import_makes_relative_paths_absolute() {
        for use_database in [false, true] {
            let (old, new) = (TempDir::new().unwrap(), TempDir::new().unwrap());
            let (store, _, backup) = open_as(&old, true, use_database);
            let base = backup.parent().unwrap().parent().unwrap().to_owned();
            let (id, mut params) = load_all(&upstream(&TempDir::new().unwrap()).0).pop().unwrap();
            params.auto_tmm = false;
            params.save_path = base.join("downloads");
            params.download_path = "/elsewhere".into();
            store.store(id, params);
            store.finish_loading();
            drop(store);

            let target = profile(&new, false);
            let data = &target.directories.data;
            fs::create_dir_all(data.join("BT_backup")).unwrap();
            for entry in fs::read_dir(&backup).into_iter().flatten().map(Result::unwrap) {
                fs::copy(entry.path(), data.join("BT_backup").join(entry.file_name().to_str().unwrap())).unwrap();
            }
            if use_database {
                fs::copy(database_path(&old), data.join("torrents.db")).unwrap();
            }
            assert_eq!(adopt_torrents(&target, &base, mr_swarm::LIMITS).unwrap(), 1);
            let adopted = open_as(&new, false, use_database).0.load(id).unwrap();
            assert_eq!((adopted.save_path, adopted.download_path), (base.join("downloads"), "/elsewhere".into()));
        }
    }
}
