//! `BT_backup`: one `.fastresume` and one `.torrent` file per torrent, and their queue order.
//! Ported from upstream's `bencoderesumedatastorage.cpp`.

use std::collections::{BTreeSet, HashMap};
use std::str::FromStr;
use std::sync::Arc;
use std::sync::mpsc::{Sender, channel};
use std::thread::{self, JoinHandle};
use std::{fs, io};

use mr_config::{Profile, Utf8Path, Utf8PathBuf, clean_path, write_atomic};
use mr_engine::{AddParams, EngineError, LoadLimits, TorrentFlags};

use crate::bencode::{BencodeError, Dictionary};
use crate::{
    ContentLayout, Log, LogKind, OperatingMode, ShareLimitAction, ShareLimits, ShareLimitsMode, SslParameters,
    StopCondition, Tag, TorrentId, TorrentParams,
};

#[derive(Debug, thiserror::Error)]
pub enum ResumeError {
    #[error(transparent)]
    Io(#[from] io::Error),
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
}

/// Writes happen on a thread of their own, in order. Dropping the store finishes them.
pub struct ResumeStore {
    directory: Utf8PathBuf,
    profile: Arc<Profile>,
    limits: LoadLimits,
    /// Known torrents, those in the queue first.
    torrents: Vec<TorrentId>,
    jobs: Option<Sender<Job>>,
    worker: Option<JoinHandle<()>>,
}

impl ResumeStore {
    pub fn open(profile: Arc<Profile>, limits: LoadLimits, log: Arc<Log>) -> io::Result<Self> {
        let directory = profile.directories.data.join("BT_backup");
        fs::create_dir_all(&directory)?;
        let mut torrents = Vec::new();
        for entry in fs::read_dir(&directory)? {
            let name = entry?.file_name();
            let id = name.to_str().and_then(|name| name.strip_suffix(".fastresume")).map(TorrentId::from_str);
            torrents.extend(id.and_then(Result::ok));
        }
        torrents.sort_unstable();
        let queue = match fs::read_to_string(directory.join("queue")) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
            Err(error) => {
                log.add(LogKind::Warning, format!("Couldn't load torrents queue: {error}"));
                String::new()
            }
        };
        let positions: HashMap<TorrentId, usize> =
            queue.lines().map_while(|line| TorrentId::from_str(line.trim()).ok()).zip(0..).collect();
        torrents.sort_by_key(|id| positions.get(id).copied().unwrap_or(usize::MAX));

        let (jobs, receiver) = channel();
        let writer = Writer { directory: directory.clone(), profile: Arc::clone(&profile), log };
        let worker = thread::Builder::new()
            .name("resume-data".to_owned())
            .spawn(move || receiver.into_iter().for_each(|job| writer.perform(job)))?;
        Ok(Self { directory, profile, limits, torrents, jobs: Some(jobs), worker: Some(worker) })
    }

    /// The torrents found when the store was opened, in queue order.
    pub fn torrents(&self) -> &[TorrentId] {
        &self.torrents
    }

    pub fn load(&self, id: TorrentId) -> Result<TorrentParams, ResumeError> {
        let data = fs::read(self.directory.join(format!("{id}.fastresume")))?;
        let metadata = match fs::read(self.directory.join(format!("{id}.torrent"))) {
            Ok(metadata) => Some(metadata),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        decode(&data, metadata.as_deref(), &self.profile, self.limits)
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

struct Writer {
    directory: Utf8PathBuf,
    profile: Arc<Profile>,
    log: Arc<Log>,
}

impl Writer {
    fn perform(&self, job: Job) {
        match job {
            Job::Store(id, params) => self.store(id, *params),
            Job::Remove(id) => {
                for extension in ["fastresume", "torrent"] {
                    let path = self.directory.join(format!("{id}.{extension}"));
                    if let Err(error) = fs::remove_file(&path)
                        && error.kind() != io::ErrorKind::NotFound
                    {
                        self.log.add(LogKind::Critical, format!("Couldn't remove '{path}'. Error: {error}"));
                    }
                }
            }
            Job::StoreQueue(queue) => {
                let text: String = queue.iter().map(|id| format!("{id}\n")).collect();
                let path = self.directory.join("queue");
                if let Err(error) = write_atomic(&path, text.as_bytes()) {
                    self.log.add(LogKind::Critical, format!("Couldn't save data to '{path}'. Error: {error}"));
                }
            }
        }
    }

    fn store(&self, id: TorrentId, params: TorrentParams) {
        let path = self.directory.join(format!("{id}.fastresume"));
        let (data, metadata) = match encode(params, &self.profile) {
            Ok(encoded) => encoded,
            Err(error) => {
                let text = format!("Couldn't save torrent resume data to '{path}'. Error: {error}.");
                return self.log.add(LogKind::Critical, text);
            }
        };
        if let Some(metadata) = metadata {
            let path = self.directory.join(format!("{id}.torrent"));
            if let Err(error) = write_atomic(&path, &metadata) {
                let text = format!("Couldn't save torrent metadata to '{path}'. Error: {error}.");
                return self.log.add(LogKind::Critical, text);
            }
        }
        if let Err(error) = write_atomic(&path, &data) {
            self.log.add(LogKind::Critical, format!("Couldn't save torrent resume data to '{path}'. Error: {error}."));
        }
    }
}

/// Returns the resume data and, for a torrent with metadata, its `.torrent` file.
fn encode(mut params: TorrentParams, profile: &Profile) -> Result<(Vec<u8>, Option<Vec<u8>>), ResumeError> {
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

    let limits = &params.share_limits;
    data.set_integer("qBt-ratioLimit", (limits.ratio * 1000.0) as i64);
    data.set_integer("qBt-seedingTimeLimit", limits.seeding_minutes.into());
    data.set_integer("qBt-inactiveSeedingTimeLimit", limits.inactive_seeding_minutes.into());
    data.set_string("qBt-shareLimitsMode", limits.mode.as_str());
    data.set_string("qBt-shareLimitAction", limits.action.as_str());
    data.set_string("qBt-category", &params.category);
    data.set_strings("qBt-tags", params.tags.iter().map(Tag::as_str));
    data.set_string("qBt-name", &params.name);
    data.set_string("qBt-comment", &params.comment);
    data.set_integer("qBt-seedStatus", params.finished.into());
    data.set_string("qBt-contentLayout", params.content_layout.as_str());
    data.set_integer("qBt-firstLastPiecePriority", params.first_last_piece_priority.into());
    data.set_string("qBt-stopCondition", params.stop_condition.as_str());
    let ssl = &params.ssl;
    for (key, value) in [
        ("qBt-sslCertificate", &ssl.certificate),
        ("qBt-sslPrivateKey", &ssl.private_key),
        ("qBt-sslDhParams", &ssl.dh_params),
    ] {
        if !value.is_empty() {
            data.set_string(key, value);
        }
    }
    if !params.auto_tmm {
        data.set_string("qBt-savePath", profile.to_portable(&params.save_path).as_str());
        data.set_string("qBt-downloadPath", profile.to_portable(&params.download_path).as_str());
    }
    Ok((data.encode(), metadata))
}

fn decode(
    data: &[u8],
    metadata: Option<&[u8]>,
    profile: &Profile,
    limits: LoadLimits,
) -> Result<TorrentParams, ResumeError> {
    let resume = Dictionary::parse(data)?;
    let mut engine = AddParams::from_resume_data(data, limits).map_err(ResumeError::ResumeData)?;
    if let Some(metadata) = metadata {
        let torrent = AddParams::from_torrent(metadata, limits).map_err(ResumeError::Metadata)?;
        let (stored, actual) = (engine.info().info_hashes, torrent.info().info_hashes);
        if (stored.has_v1 && stored.v1 != actual.v1) || (stored.has_v2 && stored.v2 != actual.v2) {
            return Err(ResumeError::HashMismatch);
        }
        engine.copy_metadata(&torrent);
    }

    let path = |key| profile.from_portable(&clean_path(&resume.text(key)));
    let mut fields = engine.fields();
    let save_path = profile.from_portable(&clean_path(&fields.save_path));
    if save_path.as_str().is_empty() {
        return Err(ResumeError::SavePath);
    }
    if !engine.info().has_metadata && !resume.contains("info-hash") {
        return Err(ResumeError::NoIdentity);
    }

    let mut flags = TorrentFlags::from_bits_retain(fields.flags);
    let (paused, auto_managed) = (flags.contains(TorrentFlags::PAUSED), flags.contains(TorrentFlags::AUTO_MANAGED));
    let mut stop_condition = StopCondition::parse(&resume.text("qBt-stopCondition")).unwrap_or_default();
    if flags.contains(TorrentFlags::STOP_WHEN_READY) {
        flags.remove(TorrentFlags::STOP_WHEN_READY);
        stop_condition = StopCondition::FilesChecked;
    }
    fields.save_path = save_path.into_string();
    fields.flags = flags.bits();
    engine.set_fields(&fields);

    let minutes = |key| resume.integer(key).and_then(|value| i32::try_from(value).ok()).unwrap_or(ShareLimits::INHERIT);
    // Older versions wrote the ratio as text.
    let ratio = match resume.string("qBt-ratioLimit") {
        Some(text) => std::str::from_utf8(text).ok().and_then(|text| text.parse().ok()).unwrap_or(0.0),
        None => resume.integer("qBt-ratioLimit").map_or(f64::from(ShareLimits::INHERIT), |value| value as f64 / 1000.0),
    };
    let content_layout = if resume.string("qBt-contentLayout").is_some() {
        ContentLayout::parse(&resume.text("qBt-contentLayout")).unwrap_or_default()
    } else if resume.integer("qBt-hasRootFolder").unwrap_or(0) != 0 {
        ContentLayout::Original
    } else {
        ContentLayout::NoSubfolder
    };
    let save_path = path("qBt-savePath");
    let auto_tmm = save_path.as_str().is_empty();
    Ok(TorrentParams {
        engine,
        name: resume.text("qBt-name"),
        category: resume.text("qBt-category"),
        tags: resume.strings("qBt-tags").iter().filter_map(|tag| Tag::new(tag)).collect::<BTreeSet<_>>(),
        download_path: if auto_tmm { Utf8PathBuf::new() } else { path("qBt-downloadPath") },
        save_path,
        comment: resume.text("qBt-comment"),
        content_layout,
        operating_mode: if paused || auto_managed { OperatingMode::AutoManaged } else { OperatingMode::Forced },
        auto_tmm,
        first_last_piece_priority: resume.integer("qBt-firstLastPiecePriority").unwrap_or(0) != 0,
        finished: resume.integer("qBt-seedStatus").unwrap_or(0) != 0,
        stopped: paused && !auto_managed,
        stop_condition,
        share_limits: ShareLimits {
            ratio,
            seeding_minutes: minutes("qBt-seedingTimeLimit"),
            inactive_seeding_minutes: minutes("qBt-inactiveSeedingTimeLimit"),
            mode: ShareLimitsMode::parse(&resume.text("qBt-shareLimitsMode")).unwrap_or_default(),
            action: ShareLimitAction::parse(&resume.text("qBt-shareLimitAction")).unwrap_or_default(),
        },
        ssl: SslParameters {
            certificate: resume.string("qBt-sslCertificate").unwrap_or_default().to_vec(),
            private_key: resume.string("qBt-sslPrivateKey").unwrap_or_default().to_vec(),
            dh_params: resume.string("qBt-sslDhParams").unwrap_or_default().to_vec(),
        },
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Arc;

    use mr_config::{Profile, ProfileOptions, Utf8Path, Utf8PathBuf};
    use mr_engine::{TorrentFlags, versions};
    use tempfile::TempDir;

    use super::ResumeStore;
    use crate::bencode::Dictionary;
    use crate::{Log, OperatingMode, Tag, TorrentId, TorrentParams};

    /// A profile that upstream wrote. `cargo xtask record-profile` records it again.
    const CORPUS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/corpus/upstream-profile");

    fn open(root: &TempDir, relative_paths: bool) -> (ResumeStore, Arc<Log>, Utf8PathBuf) {
        let root = Utf8PathBuf::from_path_buf(root.path().to_owned()).unwrap();
        let options = ProfileOptions { root: Some(root), relative_paths, ..ProfileOptions::default() };
        let profile = Arc::new(Profile::open("test", &options).unwrap());
        let backup = profile.directories.data.join("BT_backup");
        let log = Arc::new(Log::default());
        (ResumeStore::open(profile, mr_swarm::LIMITS, Arc::clone(&log)).unwrap(), log, backup)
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
}
