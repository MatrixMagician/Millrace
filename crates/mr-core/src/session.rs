//! The session's state and rules, without any waiting. The actor feeds it alerts, results of file
//! work and commands, and carries out the jobs and events it leaves behind.
//! Ported from upstream's `sessionimpl.cpp` and `torrentimpl.cpp`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::fs;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use mr_config::{Profile, Utf8Path, Utf8PathBuf, write_atomic};
use mr_engine::{
    AddFailure, AddParams, Added, Alert, AlertBody, Engine, InfoHashes, MoveMode, RemoveMode, RenamedFile, ResumeFlags,
    SessionEvent, TorrentEvent, TorrentFlags, TorrentHandle, TorrentInfo, TorrentKey, versions,
};

use crate::categories::{Categories, DefaultPaths};
use crate::content::{self, FileSearch, FoundFiles};
use crate::resume::{ResumeError, ResumeStore};
use crate::settings::SessionSettings;
use crate::torrent::{IGNORED, Maintenance, NORMAL, Torrent, Trigger};
use crate::view::{Event, SessionView, TorrentView};
use crate::{
    CategoryOptions, ContentLayout, Log, LogKind, OperatingMode, ShareLimits, SslParameters, StopCondition, Tag,
    TorrentId, TorrentParams, TorrentState,
};

/// How to add a torrent. `None` follows the settings.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AddOptions {
    pub name: String,
    pub category: String,
    pub tags: BTreeSet<Tag>,
    pub save_path: Utf8PathBuf,
    pub use_download_path: Option<bool>,
    pub download_path: Utf8PathBuf,
    pub sequential: bool,
    pub first_last_piece_priority: bool,
    pub forced: bool,
    pub to_queue_top: Option<bool>,
    pub stopped: Option<bool>,
    pub stop_condition: Option<StopCondition>,
    /// New names and priorities for the files, used if the torrent has metadata.
    pub file_paths: Vec<Utf8PathBuf>,
    pub file_priorities: Vec<u8>,
    pub seed_mode: bool,
    pub content_layout: Option<ContentLayout>,
    pub auto_tmm: Option<bool>,
    /// Bytes per second. 0 means no limit.
    pub upload_limit: Option<i32>,
    pub download_limit: Option<i32>,
    pub share_limits: ShareLimits,
    pub ssl: SslParameters,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AddError {
    #[error("the session is still restoring its torrents")]
    NotRestored,
    #[error("the torrent is already in the session")]
    Duplicate(TorrentId),
    #[error("{0}")]
    Engine(String),
}

/// Work that may block, with the token its result comes back under.
pub(crate) enum Job {
    FindFiles { token: u64, search: FileSearch },
    DeleteContent { name: String, location: Utf8PathBuf, files: Vec<Utf8PathBuf> },
    SetMetadata { handle: Arc<dyn TorrentHandle>, metadata: TorrentInfo },
}

/// A torrent's place in the session. It outlives the engine key, which changes when the torrent is
/// added to the engine again.
type Slot = u64;

/// What an `Added` alert completes.
enum PendingAdd {
    New { params: Box<TorrentParams>, to_queue_top: bool },
    Restored { params: Box<TorrentParams> },
    Reload(Slot),
}

/// What a file search completes.
enum PendingSearch {
    New { params: Box<TorrentParams>, to_queue_top: bool },
    Metadata(Slot),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MoveReason {
    AdjustLocation,
    ChangeSavePath,
    ChangeDownloadPath,
}

struct MoveJob {
    slot: Slot,
    key: TorrentKey,
    handle: Arc<dyn TorrentHandle>,
    path: Utf8PathBuf,
    reason: MoveReason,
}

struct Removing {
    name: String,
    location: Utf8PathBuf,
    /// Files to delete, if the content goes too.
    files: Vec<Utf8PathBuf>,
}

pub struct Session {
    engine: Box<dyn Engine>,
    settings: SessionSettings,
    profile: Arc<Profile>,
    store: Arc<ResumeStore>,
    log: Arc<Log>,

    torrents: BTreeMap<Slot, Torrent>,
    by_key: HashMap<TorrentKey, Slot>,
    /// Includes the v1 ID of hybrid torrents.
    by_id: HashMap<TorrentId, Slot>,
    infos: HashMap<Slot, Arc<TorrentInfo>>,
    categories: Arc<Categories>,
    tags: Arc<BTreeSet<Tag>>,

    next_number: u64,
    pending_adds: HashMap<TorrentKey, PendingAdd>,
    pending_searches: HashMap<u64, PendingSearch>,
    /// One runs at a time, the first.
    moves: VecDeque<MoveJob>,
    removing: HashMap<TorrentId, Removing>,
    saves_outstanding: usize,
    /// Old IDs whose files go once the torrent is saved under its new one.
    changed_ids: HashMap<TorrentId, TorrentId>,
    finished: Vec<Slot>,
    queue_changed: bool,
    queue_save_needed: bool,

    restored: bool,
    skipped_ids: HashSet<TorrentId>,
    recovered_categories: HashSet<String>,

    pub(crate) events: Vec<Event>,
    pub(crate) jobs: Vec<Job>,
    dirty: BTreeSet<Slot>,
    views: BTreeMap<TorrentId, Arc<TorrentView>>,
    view_changed: bool,
}

impl Session {
    pub(crate) fn new(
        engine: Box<dyn Engine>,
        settings: SessionSettings,
        profile: Arc<Profile>,
        store: Arc<ResumeStore>,
        log: Arc<Log>,
    ) -> Self {
        let mut session = Self {
            engine,
            settings,
            profile,
            store,
            log,
            torrents: BTreeMap::new(),
            by_key: HashMap::new(),
            by_id: HashMap::new(),
            infos: HashMap::new(),
            categories: Arc::default(),
            tags: Arc::default(),
            next_number: 1,
            pending_adds: HashMap::new(),
            pending_searches: HashMap::new(),
            moves: VecDeque::new(),
            removing: HashMap::new(),
            saves_outstanding: 0,
            changed_ids: HashMap::new(),
            finished: Vec::new(),
            queue_changed: false,
            queue_save_needed: false,
            restored: false,
            skipped_ids: HashSet::new(),
            recovered_categories: HashSet::new(),
            events: Vec::new(),
            jobs: Vec::new(),
            dirty: BTreeSet::new(),
            views: BTreeMap::new(),
            view_changed: true,
        };
        session.load_categories();
        session.tags = Arc::new(session.settings.tags().iter().filter_map(|tag| Tag::new(tag)).collect());
        if session.settings.is_ip_filter_enabled() {
            let text = "The IP filter is enabled in the settings, but this version does not apply it yet";
            session.log.add(LogKind::Critical, text);
        }
        if session.settings.uses_database() {
            let text = "The settings say that torrents are saved in a database. This version cannot read it, and uses the BT_backup folder";
            session.log.add(LogKind::Critical, text);
        }
        session
    }

    fn number(&mut self) -> u64 {
        self.next_number += 1;
        self.next_number
    }

    fn new_key(&mut self) -> TorrentKey {
        TorrentKey::new(self.number()).expect("numbers start above 0")
    }

    /// Every change goes through here, so that the next view shows it.
    fn torrent_mut(&mut self, slot: Slot) -> Option<&mut Torrent> {
        self.dirty.insert(slot);
        self.torrents.get_mut(&slot)
    }

    fn slot(&self, id: TorrentId) -> Option<Slot> {
        self.by_id.get(&id).copied()
    }

    fn view_of(torrent: &Torrent, session: &Self) -> Arc<TorrentView> {
        Arc::new(TorrentView::new(torrent, session.save_path_of(torrent), session.download_path_of(torrent)))
    }

    fn emit(&mut self, slot: Slot, event: impl FnOnce(Arc<TorrentView>) -> Event) {
        if let Some(torrent) = self.torrents.get(&slot) {
            let view = Self::view_of(torrent, self);
            self.events.push(event(view));
        }
    }

    fn report(&self, result: mr_engine::Result<()>) {
        if let Err(error) = result {
            self.log.add(LogKind::Warning, error.to_string());
        }
    }

    /// The state for readers, or `None` if nothing changed since the last call.
    pub(crate) fn take_view(&mut self) -> Option<SessionView> {
        for slot in std::mem::take(&mut self.dirty) {
            if let Some(torrent) = self.torrents.get(&slot) {
                let view = Self::view_of(torrent, self);
                self.views.insert(view.id, view);
                self.view_changed = true;
            }
        }
        std::mem::take(&mut self.view_changed).then(|| SessionView {
            torrents: self.views.clone(),
            categories: Arc::clone(&self.categories),
            tags: Arc::clone(&self.tags),
            is_restored: self.restored,
        })
    }

    // Paths

    fn save_path_of(&self, torrent: &Torrent) -> Utf8PathBuf {
        if torrent.auto_tmm {
            self.categories.save_path(&torrent.category, &self.settings.default_paths())
        } else {
            torrent.save_path.clone()
        }
    }

    /// Empty when incomplete files stay in the save path.
    fn download_path_of(&self, torrent: &Torrent) -> Utf8PathBuf {
        if torrent.auto_tmm {
            self.categories.download_path(&torrent.category, &self.settings.default_paths()).unwrap_or_default()
        } else {
            torrent.download_path.clone()
        }
    }

    /// The defaults for a new torrent in a category.
    fn suggested_paths(&self, category: &str, auto_tmm: Option<bool>) -> (Utf8PathBuf, Utf8PathBuf) {
        let defaults = self.settings.default_paths();
        let use_category = auto_tmm.unwrap_or_else(|| self.settings.auto_tmm_by_default())
            || self.settings.category_paths_in_manual_mode();
        if !use_category {
            return (defaults.save, defaults.download);
        }
        let download = self.categories.download_path(category, &defaults);
        (self.categories.save_path(category, &defaults), download.unwrap_or(defaults.download))
    }

    // Categories and tags

    fn categories_path(&self) -> Utf8PathBuf {
        self.profile.directories.config.join("categories.json")
    }

    fn load_categories(&mut self) {
        let path = self.categories_path();
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
            Err(error) => return self.log.add(LogKind::Warning, format!("Failed to load Categories. {error}")),
        };
        match serde_json::from_str(&text) {
            Ok(json) => self.categories = Arc::new(Categories::from_json(&json)),
            Err(error) => {
                let text = format!("Failed to parse Categories configuration. File: \"{path}\". Error: \"{error}\"");
                self.log.add(LogKind::Warning, text);
            }
        }
    }

    fn store_categories(&mut self) {
        self.view_changed = true;
        let mut text = Vec::new();
        let formatter = serde_json::ser::PrettyFormatter::with_indent(b"    ");
        let mut serializer = serde_json::Serializer::with_formatter(&mut text, formatter);
        let written =
            serde::Serialize::serialize(&self.categories.to_json(), &mut serializer).map_err(std::io::Error::from);
        text.push(b'\n');
        let path = self.categories_path();
        if let Err(error) = written.and_then(|()| write_atomic(&path, &text)) {
            let text = format!("Failed to save Categories configuration. File: \"{path}\". Error: \"{error}\"");
            self.log.add(LogKind::Warning, text);
        }
    }

    /// Creates missing parents too. Returns false for a bad or known name.
    pub fn add_category(&mut self, name: &str, options: CategoryOptions) -> bool {
        let Some(created) = Arc::make_mut(&mut self.categories).add(name, options) else { return false };
        self.store_categories();
        self.events.extend(created.into_iter().map(Event::CategoryAdded));
        true
    }

    fn slots_where(&self, matches: impl Fn(&Torrent) -> bool) -> Vec<Slot> {
        self.torrents.iter().filter(|(_, torrent)| matches(torrent)).map(|(slot, _)| *slot).collect()
    }

    /// Returns false for an unknown name. Ported from `SessionImpl::setCategoryOptions`.
    pub fn edit_category(&mut self, name: &str, options: CategoryOptions) -> bool {
        let Some(current) = self.categories.get(name) else { return false };
        if *current == options {
            return true;
        }
        let moves = current.save_path != options.save_path || current.download_path != options.download_path;
        let slots = self.slots_where(|torrent| torrent.category == name);
        if moves && self.settings.leave_auto_tmm_on_category_path_change() {
            // Before the change, so that the torrents stay where they are.
            for slot in &slots {
                self.change_auto_tmm(*slot, false);
            }
        }
        Arc::make_mut(&mut self.categories).edit(name, options);
        self.store_categories();
        for slot in slots {
            if self.torrents[&slot].auto_tmm {
                self.adjust_location(slot);
            }
        }
        self.events.push(Event::CategoryOptionsChanged(name.to_owned()));
        true
    }

    /// Removes subcategories too. Their torrents go to the parent category, or to none.
    /// Ported from `SessionImpl::removeCategory`.
    pub fn remove_category(&mut self, name: &str) -> bool {
        if !self.categories.contains(name) {
            return false;
        }
        let parent = name.rsplit_once('/').map_or("", |(parent, _)| parent);
        let parent = if self.categories.contains(parent) { parent } else { "" };
        let below = format!("{name}/");
        // Before the removal, because a torrent that stays in place needs the old paths.
        for slot in self.slots_where(|torrent| torrent.category == name || torrent.category.starts_with(&below)) {
            self.change_category(slot, parent);
        }
        let removed = Arc::make_mut(&mut self.categories).remove(name);
        self.store_categories();
        self.events.extend(removed.into_iter().map(Event::CategoryRemoved));
        true
    }

    fn know_tag(&mut self, tag: &Tag) {
        if !self.tags.contains(tag) {
            Arc::make_mut(&mut self.tags).insert(tag.clone());
            self.settings.set_tags(&self.tags.iter().map(|tag| tag.as_str().to_owned()).collect());
            self.view_changed = true;
            self.events.push(Event::TagAdded(tag.clone()));
        }
    }

    // Restoring

    /// Takes the next saved torrent. Ported from `SessionImpl::processNextResumeData`.
    pub(crate) fn restore(&mut self, mut id: TorrentId, loaded: Result<TorrentParams, ResumeError>) {
        if self.skipped_ids.contains(&id) {
            return;
        }
        let mut params = match loaded {
            Ok(params) => params,
            Err(error) => {
                let text = format!("Failed to resume torrent. Torrent: \"{id}\". Reason: \"{error}\"");
                return self.log.add(LogKind::Critical, text);
            }
        };
        let hashes = params.engine.info().info_hashes;
        let (preferred, v1) = (TorrentId::new(&hashes), TorrentId::from_v1(hashes.v1));
        let is_hybrid = hashes.has_v1 && hashes.has_v2;
        let other = |id| self.store.torrents().contains(&id);
        if id == preferred {
            if is_hybrid && other(v1) {
                // An earlier run saved the torrent before its metadata arrived.
                if !params.engine.info().has_metadata
                    && let Ok(older) = self.store.load(v1)
                {
                    params.engine.copy_metadata(&older.engine);
                }
                self.store.remove(v1);
                self.skipped_ids.insert(v1);
            }
        } else if hashes.has_v1 && id == v1 {
            id = preferred;
            self.store.remove(v1);
            if other(preferred) {
                self.skipped_ids.insert(preferred);
                if let Ok(mut newer) = self.store.load(preferred) {
                    if !newer.engine.info().has_metadata {
                        newer.engine.copy_metadata(&params.engine);
                    }
                    params = newer;
                }
            }
            self.store.store(id, params.clone());
        } else {
            let text = format!("Failed to resume torrent: inconsistent torrent ID is detected. Torrent: \"{id}\"");
            return self.log.add(LogKind::Warning, text);
        }

        self.recover_category(id, &mut params);
        for tag in params.tags.clone() {
            if !self.tags.contains(&tag) {
                self.know_tag(&tag);
                let text = format!(
                    "Detected inconsistent data: tag is missing from the configuration file. Tag will be recovered. Torrent: \"{id}\". Tag: \"{}\"",
                    tag.as_str()
                );
                self.log.add(LogKind::Warning, text);
            }
        }
        let key = self.new_key();
        match self.engine.add_torrent(&params.engine, key) {
            Ok(()) => drop(self.pending_adds.insert(key, PendingAdd::Restored { params: Box::new(params) })),
            Err(error) => self.log.add(LogKind::Warning, format!("Failed to load torrent. Reason: \"{error}\"")),
        }
    }

    fn recover_category(&mut self, id: TorrentId, params: &mut TorrentParams) {
        let category = params.category.clone();
        let recovered = self.recovered_categories.contains(&category);
        if category.is_empty() || (self.categories.contains(&category) && !recovered) {
            return;
        }
        if !recovered {
            if !self.add_category(&category, CategoryOptions::default()) {
                params.category.clear();
                let text = format!(
                    "Detected inconsistent data: invalid category. Torrent: \"{id}\". Category: \"{category}\""
                );
                return self.log.add(LogKind::Warning, text);
            }
            self.recovered_categories.insert(category.clone());
            let text = format!(
                "Detected inconsistent data: category is missing from the configuration file. Category will be recovered but its settings will be reset to default. Torrent: \"{id}\". Category: \"{category}\""
            );
            self.log.add(LogKind::Warning, text);
        }
        if !params.auto_tmm {
            return;
        }
        let defaults: DefaultPaths = self.settings.default_paths();
        let location = Utf8PathBuf::from(params.engine.fields().save_path);
        let download_path = self.categories.download_path(&category, &defaults);
        if location != self.categories.save_path(&category, &defaults) && Some(&location) != download_path.as_ref() {
            params.auto_tmm = false;
            params.save_path = location;
            params.download_path = Utf8PathBuf::new();
            let text = format!(
                "Detected mismatch between the save paths of the recovered category and the current save path of the torrent. Torrent is now switched to Manual mode. Torrent: \"{id}\". Category: \"{category}\""
            );
            self.log.add(LogKind::Warning, text);
        }
    }

    pub(crate) fn has_pending_adds(&self) -> bool {
        !self.pending_adds.is_empty()
    }

    pub(crate) fn finish_restoring(&mut self) {
        if !self.settings.start_paused() {
            self.report(self.engine.resume());
        }
        self.restored = true;
        self.view_changed = true;
        self.events.push(Event::Restored);
    }

    // Adding

    /// Starts adding a torrent. `Event::TorrentAdded` or `Event::AddTorrentFailed` follows.
    /// Ported from `SessionImpl::addTorrent_impl`.
    pub fn add_torrent(&mut self, source: AddParams, options: &AddOptions) -> Result<(), AddError> {
        if !self.restored {
            return Err(AddError::NotRestored);
        }
        let info = source.info();
        let hashes = info.info_hashes;
        let known = self
            .slot(TorrentId::new(&hashes))
            .or_else(|| hashes.has_v1.then(|| self.slot(TorrentId::from_v1(hashes.v1)))?);
        if let Some(slot) = known {
            return Err(self.merge_duplicate(slot, &source));
        }

        let mut params = self.new_params(source, options);
        let to_queue_top = options.to_queue_top.unwrap_or_else(|| self.settings.add_to_queue_top());
        let metadata = params.engine.metadata().and_then(|metadata| metadata.describe().ok());
        let mut fields = params.engine.fields();
        let mut paths = Vec::new();
        if let Some(metadata) = &metadata {
            if params.stop_condition == StopCondition::MetadataReceived {
                params.stopped = true;
                params.stop_condition = StopCondition::None;
            }
            let files: Vec<_> = metadata.files.iter().zip(0_usize..).filter(|(file, _)| !file.is_pad).collect();
            if options.file_paths.len() == files.len() {
                paths.clone_from(&options.file_paths);
            } else {
                paths = files.iter().map(|(file, _)| Utf8PathBuf::from(&file.path)).collect();
                content::apply_layout(params.content_layout, &mut paths);
            }
            if params.name.is_empty() {
                let only = if let [path] = &paths[..] { path.file_name().map(str::to_owned) } else { None };
                let name = content::root_folder(&paths).or(only);
                params.name = name.filter(|name| *name != metadata.name).unwrap_or_default();
            }
            let mut priorities = options.file_priorities.clone();
            if priorities.is_empty()
                && let Some(excluded) = self.settings.excluded_names()
            {
                priorities = paths.iter().map(|path| if excluded.matches(path) { IGNORED } else { NORMAL }).collect();
            }
            if !priorities.is_empty() || fields.file_priorities.is_empty() {
                fields.file_priorities = vec![NORMAL; metadata.files.len()];
                for ((_, index), priority) in files.iter().zip(priorities) {
                    fields.file_priorities[*index] = priority;
                }
            }
        } else if params.name.is_empty() {
            params.name.clone_from(&fields.name);
        }

        fields.upload_limit = options.upload_limit.unwrap_or(-1);
        fields.download_limit = options.download_limit.unwrap_or(-1);
        fields.preallocate = self.settings.preallocate();
        fields.added_time = unix_time();
        fields.max_connections = self.settings.max_connections_per_torrent();
        fields.max_uploads = self.settings.max_uploads_per_torrent();
        let mut flags = TorrentFlags::from_bits_retain(fields.flags);
        flags.set(TorrentFlags::SEQUENTIAL_DOWNLOAD, options.sequential);
        flags.set(TorrentFlags::SEED_MODE, options.seed_mode);
        let auto_managed = params.operating_mode == OperatingMode::AutoManaged;
        flags.set(TorrentFlags::PAUSED, params.stopped || auto_managed);
        flags.set(TorrentFlags::AUTO_MANAGED, !params.stopped && auto_managed);
        flags.insert(TorrentFlags::DUPLICATE_IS_ERROR);
        fields.flags = flags.bits();
        params.engine.set_fields(&fields);

        let (save_path, download_path) = self.paths_of_params(&params);
        if metadata.is_some() && !params.finished {
            let append_extension = self.settings.append_extension();
            let search = FileSearch { save_path, download_path, paths, append_extension };
            let token = self.number();
            self.pending_searches.insert(token, PendingSearch::New { params: Box::new(params), to_queue_top });
            self.jobs.push(Job::FindFiles { token, search });
            Ok(())
        } else {
            self.add_to_engine(params, to_queue_top, FoundFiles { save_path, paths })
        }
    }

    fn paths_of_params(&self, params: &TorrentParams) -> (Utf8PathBuf, Utf8PathBuf) {
        if !params.auto_tmm {
            return (params.save_path.clone(), params.download_path.clone());
        }
        let defaults = self.settings.default_paths();
        let download = self.categories.download_path(&params.category, &defaults).unwrap_or_default();
        (self.categories.save_path(&params.category, &defaults), download)
    }

    /// Ported from `SessionImpl::initLoadTorrentParams`.
    fn new_params(&mut self, source: AddParams, options: &AddOptions) -> TorrentParams {
        let mut params = TorrentParams::new(source);
        params.name.clone_from(&options.name);
        params.first_last_piece_priority = options.first_last_piece_priority;
        // The engine reports a torrent in seed mode as finished. That is no news.
        params.finished = options.seed_mode;
        params.content_layout = options.content_layout.unwrap_or_else(|| self.settings.content_layout());
        params.operating_mode = if options.forced { OperatingMode::Forced } else { OperatingMode::AutoManaged };
        params.stopped = options.stopped.unwrap_or_else(|| self.settings.add_stopped());
        params.stop_condition = options.stop_condition.unwrap_or_else(|| self.settings.stop_condition());
        params.share_limits = options.share_limits;
        params.ssl = options.ssl.clone();
        let category = &options.category;
        if self.categories.contains(category) || self.add_category(category, CategoryOptions::default()) {
            params.category.clone_from(category);
        }
        let (default_save, default_download) = self.suggested_paths(&params.category, options.auto_tmm);
        let has_path = |path: &Utf8Path| !path.as_str().is_empty();
        params.auto_tmm = options.auto_tmm.unwrap_or_else(|| {
            !has_path(&options.save_path) && !has_path(&options.download_path) && self.settings.auto_tmm_by_default()
        });
        if !params.auto_tmm {
            params.save_path = resolve(&default_save, &options.save_path);
            let enabled = self.settings.default_paths().download_enabled;
            if options.use_download_path.unwrap_or(has_path(&options.download_path) || enabled) {
                params.download_path = resolve(&default_download, &options.download_path);
            }
        }
        for tag in &options.tags {
            self.know_tag(tag);
        }
        params.tags.clone_from(&options.tags);
        params
    }

    fn merge_duplicate(&mut self, slot: Slot, source: &AddParams) -> AddError {
        let Some(torrent) = self.torrents.get(&slot) else { return AddError::NotRestored };
        if torrent.metadata.is_none()
            && let (Some(handle), Some(metadata)) = (&torrent.handle, source.metadata())
        {
            self.jobs.push(Job::SetMetadata { handle: Arc::clone(handle), metadata });
        }
        let private = |params: &AddParams| {
            params.metadata().and_then(|metadata| metadata.describe().ok()).is_some_and(|metadata| metadata.is_private)
        };
        let is_private = torrent.metadata.as_ref().is_some_and(|metadata| metadata.is_private) || private(source);
        let message = if !self.settings.merge_trackers() {
            "Merging of trackers is disabled"
        } else if is_private {
            "Trackers cannot be merged because it is a private torrent"
        } else {
            if let Some(handle) = &torrent.handle {
                let fields = source.fields();
                for tracker in &fields.trackers {
                    self.report(handle.add_tracker(tracker));
                }
                for url in &fields.url_seeds {
                    self.report(handle.add_url_seed(url));
                }
            }
            "Trackers are merged from new source"
        };
        let id = torrent.id();
        let text = format!(
            "Detected an attempt to add a duplicate torrent. Existing torrent: \"{}\". Torrent infohash: {id}. Result: {message}",
            torrent.display_name()
        );
        self.log.add(LogKind::Normal, text);
        self.emit(slot, |torrent| Event::DuplicateTorrent { torrent, message: message.to_owned() });
        AddError::Duplicate(id)
    }

    fn add_to_engine(
        &mut self,
        mut params: TorrentParams,
        to_queue_top: bool,
        found: FoundFiles,
    ) -> Result<(), AddError> {
        place_files(&mut params.engine, &found);
        let key = self.new_key();
        self.engine.add_torrent(&params.engine, key).map_err(|error| AddError::Engine(error.to_string()))?;
        self.pending_adds.insert(key, PendingAdd::New { params: Box::new(params), to_queue_top });
        Ok(())
    }

    pub(crate) fn files_found(&mut self, token: u64, found: FoundFiles) {
        match self.pending_searches.remove(&token) {
            Some(PendingSearch::New { params, to_queue_top }) => {
                let hashes = params.engine.info().info_hashes;
                if let Err(error) = self.add_to_engine(*params, to_queue_top, found) {
                    self.add_failed(hashes, &error.to_string());
                }
            }
            Some(PendingSearch::Metadata(slot)) => self.finish_metadata(slot, &found),
            None => {}
        }
    }

    fn add_failed(&mut self, hashes: InfoHashes, reason: &str) {
        self.log.add(LogKind::Warning, format!("Failed to add torrent. Reason: \"{reason}\""));
        self.events.push(Event::AddTorrentFailed { hashes, reason: reason.to_owned() });
    }

    fn added(&mut self, key: TorrentKey, result: Result<Added, AddFailure>, message: &str) {
        let Some(pending) = self.pending_adds.remove(&key) else { return };
        let added = match result {
            Ok(added) => added,
            Err(_) => return self.not_added(pending, message),
        };
        let (params, is_new) = match pending {
            PendingAdd::Reload(slot) => return self.reloaded(slot, key, added),
            PendingAdd::New { params, to_queue_top } => {
                if to_queue_top {
                    self.report(added.handle.queue_position_top());
                }
                (params, true)
            }
            PendingAdd::Restored { params } => (params, false),
        };
        self.queue_changed |= is_new;
        let slot = self.number();
        if let Some(info) = params.engine.metadata() {
            self.infos.insert(slot, Arc::new(info));
        }
        let mut torrent = Torrent::new(key, added.handle, *added.status, *params);
        torrent.update_state(self.settings.queueing());
        let name = torrent.display_name();
        if torrent.has_error() {
            let text = format!("Torrent errored. Torrent: \"{name}\". Error: \"{}\"", torrent.status.error.message);
            self.log.add(LogKind::Warning, text);
        }
        self.by_key.insert(key, slot);
        self.torrents.insert(slot, torrent);
        self.index(slot);
        self.dirty.insert(slot);
        self.apply_piece_priorities(slot);
        if is_new {
            self.save(slot, ResumeFlags::SAVE_INFO_DICT);
            self.log.add(LogKind::Normal, format!("Added new torrent. Torrent: \"{name}\""));
            self.emit(slot, Event::TorrentAdded);
        } else {
            self.log.add(LogKind::Normal, format!("Restored torrent. Torrent: \"{name}\""));
        }
    }

    fn not_added(&mut self, pending: PendingAdd, message: &str) {
        match pending {
            PendingAdd::New { params, .. } => {
                let hashes = params.engine.info().info_hashes;
                match self.slot(TorrentId::new(&hashes)) {
                    Some(slot) => {
                        self.emit(slot, |torrent| Event::DuplicateTorrent { torrent, message: message.to_owned() })
                    }
                    None => self.add_failed(hashes, message),
                }
            }
            PendingAdd::Restored { .. } => {
                self.log.add(LogKind::Warning, format!("Failed to load torrent. Reason: \"{message}\""));
            }
            PendingAdd::Reload(slot) => {
                let id = self.torrents.get(&slot).map(Torrent::id);
                let id = id.map(|id| id.to_string()).unwrap_or_default();
                self.log.add(LogKind::Critical, format!("Failed to reload torrent. Torrent: {id}. Reason: {message}"));
            }
        }
    }

    fn index(&mut self, slot: Slot) {
        if let Some(torrent) = self.torrents.get(&slot) {
            self.by_id.insert(torrent.id(), slot);
            if torrent.hashes.has_v1 {
                self.by_id.insert(TorrentId::from_v1(torrent.hashes.v1), slot);
            }
        }
    }

    /// Adds the torrent to the engine again, from `params`. Ported from `TorrentImpl::reload`.
    fn reload(&mut self, slot: Slot) {
        let new_key = self.new_key();
        let info = self.infos.get(&slot).cloned();
        let Some(torrent) = self.torrent_mut(slot) else { return };
        if let Some(info) = &info {
            torrent.params.set_metadata(info);
        }
        let (stopped, auto_managed) = (torrent.stopped, torrent.operating_mode == OperatingMode::AutoManaged);
        let overrides = if versions().libtorrent.starts_with("2.0.") {
            TorrentFlags::OVERRIDE_TRACKERS | TorrentFlags::OVERRIDE_WEB_SEEDS
        } else {
            TorrentFlags::empty()
        };
        let mut params = torrent.params.clone();
        let mut fields = params.fields();
        let mut flags = TorrentFlags::from_bits_retain(fields.flags) | TorrentFlags::UPDATE_SUBSCRIBE | overrides;
        flags.set(TorrentFlags::PAUSED, stopped || auto_managed);
        flags.set(TorrentFlags::AUTO_MANAGED, !stopped && auto_managed);
        fields.flags = flags.bits();
        params.set_fields(&fields);

        let old_key = std::mem::replace(&mut torrent.key, new_key);
        torrent.handle = None;
        torrent.restore_queue_position = Some(torrent.status.queue_position).filter(|position| *position >= 0);
        self.by_key.remove(&old_key);
        if let Err(error) = self.engine.remove_torrent(old_key, RemoveMode::DeletePartfile) {
            self.log.add(LogKind::Warning, error.to_string());
        }
        self.pending_adds.insert(new_key, PendingAdd::Reload(slot));
        if let Err(error) = self.engine.add_torrent(&params, new_key) {
            self.pending_adds.remove(&new_key);
            self.not_added(PendingAdd::Reload(slot), &error.to_string());
        }
    }

    fn reloaded(&mut self, slot: Slot, key: TorrentKey, added: Added) {
        let queueing = self.settings.queueing();
        let Some(torrent) = self.torrent_mut(slot) else {
            // Removed in the meantime.
            if let Err(error) = self.engine.remove_torrent(key, RemoveMode::DeletePartfile) {
                self.log.add(LogKind::Warning, error.to_string());
            }
            return;
        };
        torrent.status = *added.status;
        for file in &mut torrent.files {
            file.completed = false;
        }
        let position = torrent.restore_queue_position.take();
        torrent.handle = Some(Arc::clone(&added.handle));
        torrent.update_state(queueing);
        self.by_key.insert(key, slot);
        if let Some(position) = position {
            self.report(added.handle.queue_position_set(position));
        }
        // The user may have started or stopped the torrent while it had no handle.
        self.apply_run_state(slot);
        self.apply_piece_priorities(slot);
    }

    // Alerts

    pub(crate) fn handle_alert(&mut self, alert: Alert) {
        match alert.body {
            AlertBody::Added { key, result } => self.added(key, result, &alert.message),
            AlertBody::StatusUpdates(statuses) => {
                for status in statuses {
                    let slot = TorrentKey::new(status.key).and_then(|key| self.by_key.get(&key).copied());
                    if let Some(slot) = slot {
                        self.status_updated(slot, status);
                    }
                }
                self.report_finished();
                if self.queue_save_needed {
                    self.save_queue();
                }
            }
            AlertBody::Torrent { key, event } => self.torrent_event(key, event, &alert.message),
            AlertBody::FilesDeleted { hashes, error } => {
                let error = error.map(|error| error.message);
                self.engine_removed(TorrentId::new(&hashes), error.as_deref());
            }
            AlertBody::Session(event) => self.session_event(event, &alert.message),
            AlertBody::SessionStats(_) => {}
        }
    }

    fn session_event(&mut self, event: SessionEvent, message: &str) {
        let (kind, text) = match event {
            SessionEvent::ListenSucceeded(event) => {
                let text = format!(
                    "Successfully listening on IP. IP: \"{}\". Port: \"{}/{}\"",
                    event.local.address, event.protocol, event.local.port
                );
                (LogKind::Info, text)
            }
            SessionEvent::ListenFailed(event, error) => {
                let text = format!(
                    "Failed to listen on IP. IP: \"{}\". Port: \"{}/{}\". Reason: \"{}\"",
                    event.local.address, event.protocol, event.local.port, error.message
                );
                (LogKind::Critical, text)
            }
            SessionEvent::ExternalIp(address) => (LogKind::Info, format!("Detected external IP. IP: \"{address}\"")),
            SessionEvent::Error(_) => {
                (LogKind::Critical, format!("BitTorrent session encountered a serious error. Reason: \"{message}\""))
            }
            SessionEvent::AlertsDropped => (
                LogKind::Warning,
                format!("Error: Internal alert queue is full and alerts are dropped. Message: \"{message}\""),
            ),
            _ => return,
        };
        self.log.add(kind, text);
    }

    fn torrent_event(&mut self, key: Option<TorrentKey>, event: TorrentEvent, message: &str) {
        let event = match event {
            TorrentEvent::Conflict(metadata) => return self.merge_halves(metadata),
            event => event,
        };
        // These count even if the torrent is gone.
        match &event {
            TorrentEvent::ResumeData(_) | TorrentEvent::ResumeDataFailed(_) | TorrentEvent::ResumeDataUnmodified => {
                self.saves_outstanding = self.saves_outstanding.saturating_sub(1);
            }
            TorrentEvent::StorageMoved { path, .. } => return self.move_ended(Some(Utf8PathBuf::from(path)), message),
            TorrentEvent::StorageMoveFailed { .. } => return self.move_ended(None, message),
            _ => {}
        }
        let Some(slot) = key.and_then(|key| self.by_key.get(&key).copied()) else { return };
        match event {
            TorrentEvent::ResumeData(params) => self.resume_data_ready(slot, params),
            TorrentEvent::ResumeDataFailed(error) => {
                let name = self.torrents[&slot].display_name();
                let text = format!("Generate resume data failed. Torrent: \"{name}\". Reason: \"{}\"", error.message);
                self.log.add(LogKind::Critical, text);
            }
            TorrentEvent::ResumeDataRejected { .. } => {
                let queueing = self.settings.queueing();
                if let Some(torrent) = self.torrent_mut(slot) {
                    torrent.missing_files = true;
                    torrent.update_state(queueing);
                }
                let name = self.torrents[&slot].display_name();
                let text = format!(
                    "Failed to restore torrent. Files were probably moved or storage isn't accessible. Torrent: \"{name}\". Reason: \"{message}\""
                );
                self.log.add(LogKind::Warning, text);
            }
            TorrentEvent::MetadataReceived(hashes) => self.metadata_received(slot, hashes),
            TorrentEvent::Checked => self.checked(slot),
            TorrentEvent::Finished => {
                if let Some(torrent) = self.torrent_mut(slot) {
                    torrent.missing_files = false;
                    if !torrent.finished {
                        torrent.on_status.push_back(Trigger::Finished);
                    }
                }
            }
            TorrentEvent::FileCompleted(index) => self.file_completed(slot, index),
            TorrentEvent::FileRenamed { index, path, .. } => self.file_renamed(slot, index, Some(path.into())),
            TorrentEvent::FileRenameFailed { index, .. } => {
                let name = self.torrents[&slot].display_name();
                self.log
                    .add(LogKind::Warning, format!("File rename failed. Torrent: \"{name}\". Reason: \"{message}\""));
                self.file_renamed(slot, index, None);
            }
            TorrentEvent::FileError { path, .. } => {
                let name = self.torrents[&slot].display_name();
                let text = format!("File error alert. Torrent: \"{name}\". File: \"{path}\". Reason: \"{message}\"");
                self.log.add(LogKind::Warning, text);
                self.emit(slot, |torrent| Event::TorrentIoError { torrent, message: message.to_owned() });
            }
            _ => {}
        }
    }

    /// Ported from `TorrentImpl::updateStatus`.
    fn status_updated(&mut self, slot: Slot, status: mr_engine::TorrentStatus) {
        let queueing = self.settings.queueing();
        let Some(torrent) = self.torrent_mut(slot) else { return };
        torrent.status = status;
        torrent.update_state(queueing);
        if torrent.metadata.is_some() {
            if torrent.is_checking() {
                torrent.unchecked = false;
            } else if matches!(
                torrent.state,
                TorrentState::Downloading | TorrentState::ForcedDownloading | TorrentState::StalledDownloading
            ) {
                torrent.unchecked = true;
            }
        }
        for trigger in std::mem::take(&mut torrent.on_status) {
            match trigger {
                Trigger::Checked => self.after_check(slot),
                Trigger::Finished => self.after_finish(slot),
            }
        }
    }

    fn checked(&mut self, slot: Slot) {
        // Without metadata this event belongs to the torrent before its reload.
        let Some(torrent) = self.torrents.get(&slot).filter(|torrent| torrent.metadata.is_some()) else { return };
        if torrent.stop_condition == StopCondition::FilesChecked {
            self.stop_slot(slot);
        }
        if let Some(torrent) = self.torrent_mut(slot) {
            torrent.on_status.push_back(Trigger::Checked);
        }
    }

    fn after_check(&mut self, slot: Slot) {
        let Some(torrent) = self.torrent_mut(slot) else { return };
        if !torrent.missing_files {
            let progress = torrent.progress();
            if progress < 1.0 && torrent.status.total_wanted > 0 {
                torrent.finished = false;
            } else if progress == 1.0 {
                torrent.finished = true;
            }
            self.adjust_location(slot);
            self.rename_to_targets(slot);
            self.apply_run_state(slot);
        }
        if self.torrents.get(&slot).is_some_and(|torrent| torrent.status.need_save_resume) {
            self.request_save(slot);
        }
        self.emit(slot, Event::TorrentChecked);
    }

    fn after_finish(&mut self, slot: Slot) {
        self.adjust_location(slot);
        self.rename_to_targets(slot);
        self.request_save(slot);
        let recheck = self.settings.recheck_on_completion();
        let Some(torrent) = self.torrent_mut(slot) else { return };
        if recheck && torrent.unchecked {
            return self.recheck_slot(slot);
        }
        torrent.finished = true;
        if torrent.moving || torrent.renaming > 0 {
            torrent.finish_after_move = true;
        } else {
            self.finished.push(slot);
        }
    }

    fn report_finished(&mut self) {
        let finished = std::mem::take(&mut self.finished);
        if finished.is_empty() {
            return;
        }
        for slot in finished {
            if let Some(torrent) = self.torrents.get(&slot) {
                let text = format!("Torrent download finished. Torrent: \"{}\"", torrent.display_name());
                self.log.add(LogKind::Normal, text);
                self.emit(slot, Event::TorrentFinished);
            }
        }
        if self.torrents.values().all(|torrent| torrent.is_complete() || torrent.stopped || torrent.has_error()) {
            self.events.push(Event::AllTorrentsFinished);
        }
    }

    /// A hybrid torrent was added once by each of its hashes. The one with the v2 hash stays.
    /// Ported from `SessionImpl::handleTorrentConflictAlert`.
    fn merge_halves(&mut self, metadata: TorrentInfo) {
        let Ok(hashes) = metadata.describe().map(|metadata| metadata.info_hashes) else { return };
        let v1 = self.slot(TorrentId::from_v1(hashes.v1));
        let v2 = self.slot(TorrentId::new(&hashes));
        if let (Some(v1), Some(v2)) = (v1, v2)
            && v1 != v2
        {
            let id = self.torrents[&v1].id();
            self.remove(id, false);
        }
        let kept = v2.or(v1).and_then(|slot| self.torrents.get(&slot));
        if let Some(handle) = kept.and_then(|torrent| torrent.handle.clone()) {
            self.jobs.push(Job::SetMetadata { handle, metadata });
        }
    }

    /// Ported from `TorrentImpl::handleMetadataReceived`.
    fn metadata_received(&mut self, slot: Slot, hashes: InfoHashes) {
        let Some(torrent) = self.torrent_mut(slot) else { return };
        let previous = torrent.id();
        let changed = std::mem::replace(&mut torrent.hashes, hashes) != hashes;
        torrent.maintenance = Maintenance::HandleMetadata;
        let id = torrent.id();
        if changed {
            self.index(slot);
            if id != previous {
                self.changed_ids.insert(id, previous);
                self.views.remove(&previous);
            }
            self.emit(slot, |torrent| Event::TorrentIdChanged { torrent, previous });
        }
        self.request_save(slot);
    }

    /// Ported from `TorrentImpl::handleSaveResumeData` and `prepareResumeData`.
    fn resume_data_ready(&mut self, slot: Slot, params: AddParams) {
        let Some(torrent) = self.torrent_mut(slot) else { return };
        let old_flags = TorrentFlags::from_bits_retain(torrent.params.fields().flags);
        if torrent.maintenance == Maintenance::HandleMetadata
            && let Some(info) = params.metadata()
        {
            let apply_layout = torrent.params.fields().renamed_files.is_empty();
            torrent.params = params;
            torrent.params.clear_pieces();
            if old_flags.contains(TorrentFlags::SEED_MODE) {
                torrent.update_flags(|flags| flags | TorrentFlags::SEED_MODE);
            }
            let layout = torrent.content_layout;
            let renamed = torrent.params.fields().renamed_files;
            let Ok(metadata) = info.describe() else { return };
            self.infos.insert(slot, Arc::new(info));
            let name_of = |file: &mr_engine::FileEntry, index: i32| {
                renamed.iter().find(|renamed| renamed.index == index).map_or(&file.path, |renamed| &renamed.path).into()
            };
            let files = metadata.files.iter().zip(0..).filter(|(file, _)| !file.is_pad);
            let mut paths: Vec<Utf8PathBuf> = files.map(|(file, index)| name_of(file, index)).collect();
            if apply_layout {
                content::apply_layout(layout, &mut paths);
            }
            let torrent = &self.torrents[&slot];
            let (save_path, download_path) = (self.save_path_of(torrent), self.download_path_of(torrent));
            let append_extension = self.settings.append_extension();
            let token = self.number();
            self.pending_searches.insert(token, PendingSearch::Metadata(slot));
            self.jobs.push(Job::FindFiles {
                token,
                search: FileSearch { save_path, download_path, paths, append_extension },
            });
            return;
        }

        // The engine leaves progress out before it has checked it and after it rejected it.
        let keep_pieces = torrent.missing_files || (torrent.params.has_pieces() && !params.has_pieces());
        let keep_seed_mode =
            !torrent.missing_files && torrent.metadata.is_none() && old_flags.contains(TorrentFlags::SEED_MODE);
        let old = std::mem::replace(&mut torrent.params, params);
        if keep_pieces {
            torrent.params.copy_pieces(&old);
        }
        torrent.update_flags(|flags| {
            let flags = flags - TorrentFlags::UPLOAD_MODE;
            if keep_seed_mode { flags | TorrentFlags::SEED_MODE } else { flags }
        });
        self.store(slot);
    }

    fn store(&mut self, slot: Slot) {
        let Some(torrent) = self.torrents.get(&slot) else { return };
        let id = torrent.id();
        self.store.store(id, torrent.saved_params());
        if let Some(previous) = self.changed_ids.remove(&id) {
            self.store.remove(previous);
        }
    }

    /// Ported from `TorrentImpl::endReceivedMetadataHandling`.
    fn finish_metadata(&mut self, slot: Slot, found: &FoundFiles) {
        let excluded = self.settings.excluded_names();
        let Some(metadata) = self.infos.get(&slot).and_then(|info| info.describe().ok()) else { return };
        // Each save that came back in the meantime has started a search of its own. One is enough.
        let Some(torrent) = self.torrent_mut(slot).filter(|torrent| torrent.maintenance == Maintenance::HandleMetadata)
        else {
            return;
        };
        let mut fields = torrent.params.fields();
        let default = if fields.file_priorities.is_empty() { NORMAL } else { IGNORED };
        fields.file_priorities.resize(metadata.files.len(), default);
        let files = metadata.files.iter().zip(0_usize..).filter(|(file, _)| !file.is_pad);
        for ((_, index), path) in files.zip(&found.paths) {
            if excluded.as_ref().is_some_and(|excluded| excluded.matches(content::strip_incomplete(path))) {
                fields.file_priorities[index] = IGNORED;
            }
        }
        torrent.params.set_fields(&fields);
        place_files_of(&mut torrent.params, &metadata, found);
        torrent.set_metadata(metadata);
        torrent.maintenance = Maintenance::None;
        let stop = torrent.stop_condition == StopCondition::MetadataReceived;
        if stop {
            torrent.stop_condition = StopCondition::None;
            torrent.stopped = true;
            self.log_stopped(slot);
        }
        self.reload(slot);
        self.store(slot);
        self.emit(slot, Event::TorrentMetadataReceived);
    }

    // Files

    fn file_completed(&mut self, slot: Slot, engine_index: i32) {
        let append_extension = self.settings.append_extension();
        let Some(torrent) = self.torrent_mut(slot).filter(|torrent| torrent.maintenance == Maintenance::None) else {
            return;
        };
        let Some(file) = torrent.files.iter_mut().find(|file| file.engine_index == engine_index) else { return };
        file.completed = true;
        if append_extension && file.actual != file.path {
            let path = file.path.clone();
            self.rename_on_disk(slot, engine_index, &path);
        }
    }

    fn rename_on_disk(&mut self, slot: Slot, engine_index: i32, path: &Utf8Path) {
        let Some(torrent) = self.torrent_mut(slot) else { return };
        let Some(handle) = torrent.handle.clone() else { return };
        torrent.renaming += 1;
        self.report(handle.rename_file(engine_index, path.as_str()));
    }

    /// Adds or removes the extension of incomplete files and the folder of unwanted ones.
    fn rename_to_targets(&mut self, slot: Slot) {
        let (append_extension, unwanted_folder) = (self.settings.append_extension(), self.settings.unwanted_folder());
        let Some(torrent) = self.torrents.get(&slot) else { return };
        let targets =
            torrent.files.iter().map(|file| (file, torrent.target_path(file, append_extension, unwanted_folder)));
        let renames: Vec<_> = targets
            .filter(|(file, target)| file.actual != *target)
            .map(|(file, target)| (file.engine_index, target))
            .collect();
        for (index, target) in renames {
            self.rename_on_disk(slot, index, &target);
        }
    }

    /// `actual` is `None` when the rename failed. Ported from `TorrentImpl::handleFileRenamed`.
    fn file_renamed(&mut self, slot: Slot, engine_index: i32, actual: Option<Utf8PathBuf>) {
        let Some(torrent) = self.torrent_mut(slot) else { return };
        torrent.renaming = torrent.renaming.saturating_sub(1);
        let location = torrent.location().to_owned();
        let file = torrent.files.iter_mut().find(|file| file.engine_index == engine_index);
        if let (Some(file), Some(actual)) = (file, actual) {
            let old_actual = std::mem::replace(&mut file.actual, actual);
            let new_path = content::user_path(&file.actual);
            if new_path != file.path {
                let old_path = std::mem::replace(&mut file.path, new_path);
                remove_empty_folders(&location, &old_path, &file.path);
                let index = engine_index;
                self.emit(slot, |torrent| Event::FileRenamed { torrent, index, old_path });
            } else if content::is_in_unwanted_folder(&old_actual)
                && !content::is_in_unwanted_folder(&file.actual)
                && let Some(folder) = old_actual.parent()
            {
                // Fails while other files are in it.
                let _ = fs::remove_dir(location.join(folder));
            }
        }
        self.files_settled(slot);
        self.request_save(slot);
    }

    /// Reports a finished download once its files have stopped moving.
    fn files_settled(&mut self, slot: Slot) {
        if let Some(torrent) = self.torrents.get_mut(&slot)
            && torrent.finish_after_move
            && !torrent.moving
            && torrent.renaming == 0
        {
            torrent.finish_after_move = false;
            self.finished.push(slot);
        }
    }

    fn apply_piece_priorities(&mut self, slot: Slot) {
        if let Some(torrent) = self.torrents.get(&slot)
            && torrent.metadata.is_some()
            && let Some(handle) = &torrent.handle
        {
            self.report(handle.prioritize_pieces(&torrent.piece_priorities(torrent.first_last_piece_priority)));
        }
    }

    /// Moves the torrent to where its settings say it belongs.
    /// Ported from `TorrentImpl::adjustStorageLocation`.
    fn adjust_location(&mut self, slot: Slot) {
        let Some(torrent) = self.torrents.get(&slot) else { return };
        let download_path = self.download_path_of(torrent);
        let done = torrent.is_complete() || torrent.finished || download_path.as_str().is_empty();
        let target = if done { self.save_path_of(torrent) } else { download_path };
        if target != torrent.location() || torrent.moving {
            self.move_storage(slot, target, MoveReason::AdjustLocation);
        }
    }

    /// Ported from `TorrentImpl::moveStorage` and `SessionImpl::addMoveTorrentStorageJob`.
    fn move_storage(&mut self, slot: Slot, path: Utf8PathBuf, reason: MoveReason) {
        let queueing = self.settings.queueing();
        let Some(torrent) = self.torrent_mut(slot) else { return };
        if torrent.metadata.is_none() {
            match reason {
                MoveReason::ChangeSavePath => torrent.save_path = path,
                MoveReason::ChangeDownloadPath => torrent.download_path = path,
                MoveReason::AdjustLocation => return,
            }
            return self.emit(slot, Event::TorrentSavePathChanged);
        }
        let Some(handle) = torrent.handle.clone() else { return };
        let (key, name, location) = (torrent.key, torrent.display_name(), torrent.location().to_owned());
        let active = self.moves.front().filter(|job| job.slot == slot).map(|job| job.path.clone());
        if let Some(waiting) = self.moves.iter().skip(1).position(|job| job.slot == slot) {
            let job = self.moves.remove(waiting + 1).expect("the position was just found");
            self.move_applied(slot, location.clone(), job.reason, active.is_some());
            let text = format!(
                "Torrent move canceled. Torrent: \"{name}\". Source: \"{location}\". Destination: \"{}\"",
                job.path
            );
            self.log.add(LogKind::Normal, text);
        }
        let refusal = match &active {
            Some(active) if *active == path => Some("torrent is currently moving to the destination"),
            None if location == path => Some("both paths point to the same location"),
            _ => None,
        };
        if let Some(refusal) = refusal {
            let text = format!(
                "Failed to enqueue torrent move. Torrent: \"{name}\". Source: \"{location}\". Destination: \"{path}\". Reason: {refusal}"
            );
            return self.log.add(LogKind::Normal, text);
        }
        let text =
            format!("Enqueued torrent move. Torrent: \"{name}\". Source: \"{location}\". Destination: \"{path}\"");
        self.log.add(LogKind::Normal, text);
        self.moves.push_back(MoveJob { slot, key, handle, path, reason });
        if self.moves.len() == 1 {
            self.start_move();
        }
        if let Some(torrent) = self.torrent_mut(slot) {
            torrent.moving = true;
            torrent.update_state(queueing);
        }
    }

    fn start_move(&self) {
        let Some(job) = self.moves.front() else { return };
        let name = self.torrents.get(&job.slot).map(Torrent::display_name).unwrap_or_default();
        self.log
            .add(LogKind::Normal, format!("Start moving torrent. Torrent: \"{name}\". Destination: \"{}\"", job.path));
        let mode =
            if job.reason == MoveReason::AdjustLocation { MoveMode::ReplaceFiles } else { MoveMode::KeepExisting };
        self.report(job.handle.move_storage(job.path.as_str(), mode));
    }

    /// The first job of the queue ended. `path` is `None` when it failed.
    fn move_ended(&mut self, path: Option<Utf8PathBuf>, message: &str) {
        let Some(job) = self.moves.pop_front() else { return };
        self.start_move();
        let outstanding = self.moves.iter().any(|other| other.slot == job.slot);
        let Some(torrent) = self.torrents.get(&job.slot) else {
            // The torrent was removed while its files moved, so the engine still has it.
            if !outstanding && let Err(error) = self.engine.remove_torrent(job.key, RemoveMode::DeletePartfile) {
                self.log.add(LogKind::Warning, error.to_string());
            }
            return;
        };
        let (name, location) = (torrent.display_name(), torrent.location().to_owned());
        let path = match path {
            Some(path) => {
                let text = format!("Moved torrent successfully. Torrent: \"{name}\". Destination: \"{path}\"");
                self.log.add(LogKind::Normal, text);
                path
            }
            None => {
                let text = format!(
                    "Failed to move torrent. Torrent: \"{name}\". Source: \"{location}\". Destination: \"{}\". Reason: \"{message}\"",
                    job.path
                );
                self.log.add(LogKind::Warning, text);
                location
            }
        };
        self.move_applied(job.slot, path, job.reason, outstanding);
    }

    /// Ported from `TorrentImpl::handleMoveStorageJobFinished`.
    fn move_applied(&mut self, slot: Slot, path: Utf8PathBuf, reason: MoveReason, outstanding: bool) {
        let queueing = self.settings.queueing();
        let Some(torrent) = self.torrent_mut(slot) else { return };
        match reason {
            MoveReason::ChangeSavePath => torrent.save_path.clone_from(&path),
            MoveReason::ChangeDownloadPath => torrent.download_path.clone_from(&path),
            MoveReason::AdjustLocation => {}
        }
        torrent.moving = outstanding;
        torrent.status.save_path = path.into_string();
        torrent.update_state(queueing);
        let found_again = !outstanding && std::mem::take(&mut torrent.missing_files);
        if found_again {
            let mut fields = torrent.params.fields();
            fields.save_path.clone_from(&torrent.status.save_path);
            torrent.params.set_fields(&fields);
        }
        self.emit(slot, Event::TorrentSavePathChanged);
        self.request_save(slot);
        if found_again {
            self.reload(slot);
        }
        self.files_settled(slot);
    }

    // Commands on torrents. Each returns false for an unknown ID.

    fn log_stopped(&mut self, slot: Slot) {
        if let Some(torrent) = self.torrents.get(&slot) {
            self.log.add(LogKind::Normal, format!("Torrent stopped. Torrent: \"{}\"", torrent.display_name()));
            self.emit(slot, Event::TorrentStopped);
        }
    }

    pub fn stop(&mut self, id: TorrentId) -> bool {
        self.slot(id).map(|slot| self.stop_slot(slot)).is_some()
    }

    fn stop_slot(&mut self, slot: Slot) {
        let queueing = self.settings.queueing();
        let Some(torrent) = self.torrent_mut(slot) else { return };
        if !torrent.stopped {
            torrent.stop_condition = StopCondition::None;
            torrent.stopped = true;
            torrent.update_state(queueing);
            self.request_save(slot);
            self.log_stopped(slot);
        }
        self.apply_run_state(slot);
    }

    pub fn start(&mut self, id: TorrentId, mode: OperatingMode) -> bool {
        self.slot(id).map(|slot| self.start_slot(slot, mode)).is_some()
    }

    fn start_slot(&mut self, slot: Slot, mode: OperatingMode) {
        let queueing = self.settings.queueing();
        let Some(torrent) = self.torrent_mut(slot) else { return };
        torrent.operating_mode = mode;
        let recover = if torrent.has_error() { torrent.handle.clone() } else { None };
        if std::mem::take(&mut torrent.missing_files) {
            torrent.stopped = false;
            return self.reload(slot);
        }
        let was_stopped = std::mem::take(&mut torrent.stopped);
        torrent.update_state(queueing);
        if let Some(handle) = recover {
            self.report(handle.clear_error());
            self.report(handle.set_flags(TorrentFlags::empty(), TorrentFlags::UPLOAD_MODE));
        }
        if was_stopped {
            self.request_save(slot);
            let name = self.torrents[&slot].display_name();
            self.log.add(LogKind::Normal, format!("Torrent resumed. Torrent: \"{name}\""));
            self.emit(slot, Event::TorrentStarted);
        }
        self.apply_run_state(slot);
    }

    /// Tells the engine whether the torrent should run.
    fn apply_run_state(&self, slot: Slot) {
        let Some(torrent) = self.torrents.get(&slot) else { return };
        let Some(handle) = torrent.handle.as_ref().filter(|_| torrent.maintenance == Maintenance::None) else { return };
        let auto_managed = !torrent.stopped && torrent.operating_mode == OperatingMode::AutoManaged;
        let flags = if auto_managed { TorrentFlags::AUTO_MANAGED } else { TorrentFlags::empty() };
        self.report(handle.set_flags(flags, TorrentFlags::AUTO_MANAGED));
        if torrent.stopped {
            self.report(handle.pause());
        } else if !auto_managed {
            self.report(handle.resume());
        }
    }

    pub fn recheck(&mut self, id: TorrentId) -> bool {
        self.slot(id).map(|slot| self.recheck_slot(slot)).is_some()
    }

    /// Ported from `TorrentImpl::forceRecheck`.
    fn recheck_slot(&mut self, slot: Slot) {
        let queueing = self.settings.queueing();
        let Some(torrent) = self.torrent_mut(slot).filter(|torrent| torrent.metadata.is_some()) else { return };
        let Some(handle) = torrent.handle.clone() else { return };
        // Shown until the engine reports the check itself.
        torrent.status.state = 7;
        torrent.status.num_pieces = 0;
        torrent.status.pieces.fill(0);
        torrent.params.clear_pieces();
        torrent.unchecked = false;
        for file in &mut torrent.files {
            file.completed = false;
        }
        let found_again = std::mem::take(&mut torrent.missing_files) && !torrent.stopped;
        let (was_stopped, mode) = (torrent.stopped, torrent.operating_mode);
        torrent.update_state(queueing);
        self.report(handle.force_recheck());
        if found_again {
            self.apply_run_state(slot);
        }
        if was_stopped {
            // A stopped torrent has to run to be checked.
            self.start_slot(slot, mode);
            if let Some(torrent) = self.torrent_mut(slot) {
                torrent.stop_condition = StopCondition::FilesChecked;
            }
        }
    }

    /// Ported from `SessionImpl::removeTorrent`.
    pub fn remove(&mut self, id: TorrentId, delete_content: bool) -> bool {
        let Some(slot) = self.slot(id) else { return false };
        self.emit(slot, Event::TorrentAboutToBeRemoved);
        let Some(torrent) = self.torrents.remove(&slot) else { return false };
        let (id, name) = (torrent.id(), torrent.display_name());
        self.by_key.remove(&torrent.key);
        self.by_id.retain(|_, known| *known != slot);
        self.infos.remove(&slot);
        self.views.remove(&id);
        self.view_changed = true;
        let files =
            if delete_content { torrent.files.iter().map(|file| file.actual.clone()).collect() } else { Vec::new() };
        self.removing.insert(id, Removing { name: name.clone(), location: torrent.location().to_owned(), files });

        // A running move has to end first. Waiting ones are dropped.
        let active = self.moves.front().is_some_and(|job| job.slot == slot);
        let mut first = true;
        self.moves.retain(|job| std::mem::take(&mut first) || job.slot != slot);
        if active && !delete_content {
            if let Some(handle) = &torrent.handle {
                self.report(handle.queue_position_bottom());
                self.report(handle.set_flags(TorrentFlags::empty(), TorrentFlags::AUTO_MANAGED));
                self.report(handle.pause());
            }
        } else if let Err(error) = self.engine.remove_torrent(torrent.key, RemoveMode::DeletePartfile) {
            self.log.add(LogKind::Warning, error.to_string());
        }
        self.store.remove(id);
        if let Some(previous) = self.changed_ids.remove(&id) {
            self.store.remove(previous);
        }
        self.log.add(LogKind::Normal, format!("Torrent removed. Torrent: \"{name}\""));
        true
    }

    /// The engine let go of the files, so they can be deleted.
    fn engine_removed(&mut self, id: TorrentId, error: Option<&str>) {
        let Some(removing) = self.removing.remove(&id) else { return };
        if let Some(error) = error {
            let text = format!("Failed to remove partfile. Torrent: \"{}\". Reason: \"{error}\".", removing.name);
            self.log.add(LogKind::Warning, text);
        }
        if !removing.files.is_empty() && !removing.location.as_str().is_empty() {
            self.jobs.push(Job::DeleteContent {
                name: removing.name,
                location: removing.location,
                files: removing.files,
            });
        }
    }

    /// Returns false for an unknown torrent or category. An empty name removes the category.
    pub fn set_category(&mut self, id: TorrentId, category: &str) -> bool {
        let Some(slot) = self.slot(id) else { return false };
        if !category.is_empty() && !self.categories.contains(category) {
            return false;
        }
        self.change_category(slot, category);
        true
    }

    fn change_category(&mut self, slot: Slot, category: &str) {
        if self.torrents.get(&slot).is_none_or(|torrent| torrent.category == category) {
            return;
        }
        if self.settings.leave_auto_tmm_on_category_change() {
            // Before the change, so that the torrent stays where it is.
            self.change_auto_tmm(slot, false);
        }
        let Some(torrent) = self.torrent_mut(slot) else { return };
        let previous = std::mem::replace(&mut torrent.category, category.to_owned());
        let auto_tmm = torrent.auto_tmm;
        self.request_save(slot);
        self.emit(slot, |torrent| Event::TorrentCategoryChanged { torrent, previous });
        if auto_tmm {
            self.adjust_location(slot);
        }
    }

    pub fn set_auto_tmm(&mut self, id: TorrentId, enabled: bool) -> bool {
        self.slot(id).map(|slot| self.change_auto_tmm(slot, enabled)).is_some()
    }

    fn change_auto_tmm(&mut self, slot: Slot, enabled: bool) {
        let Some(torrent) = self.torrents.get(&slot).filter(|torrent| torrent.auto_tmm != enabled) else { return };
        let paths = (self.save_path_of(torrent), self.download_path_of(torrent));
        let Some(torrent) = self.torrent_mut(slot) else { return };
        torrent.auto_tmm = enabled;
        if !enabled {
            (torrent.save_path, torrent.download_path) = paths;
        }
        self.request_save(slot);
        self.emit(slot, Event::TorrentSavingModeChanged);
        self.adjust_location(slot);
    }

    /// Returns false for an unknown torrent and for one whose paths follow its category.
    pub fn set_save_path(&mut self, id: TorrentId, path: &Utf8Path) -> bool {
        let Some(slot) = self.slot(id) else { return false };
        let torrent = &self.torrents[&slot];
        if torrent.auto_tmm {
            return false;
        }
        let path = resolve(&self.manual_base(torrent).0, path);
        if path == torrent.save_path {
            return true;
        }
        if torrent.is_complete() || torrent.finished || torrent.download_path.as_str().is_empty() {
            self.move_storage(slot, path, MoveReason::ChangeSavePath);
        } else if let Some(torrent) = self.torrent_mut(slot) {
            torrent.save_path = path;
            self.emit(slot, Event::TorrentSavePathChanged);
            self.request_save(slot);
        }
        true
    }

    /// An empty path keeps incomplete files in the save path. Returns false as `set_save_path` does.
    pub fn set_download_path(&mut self, id: TorrentId, path: &Utf8Path) -> bool {
        let Some(slot) = self.slot(id) else { return false };
        let torrent = &self.torrents[&slot];
        if torrent.auto_tmm {
            return false;
        }
        let none = path.as_str().is_empty();
        let path = if none { Utf8PathBuf::new() } else { resolve(&self.manual_base(torrent).1, path) };
        if path == torrent.download_path {
            return true;
        }
        if !torrent.is_complete() && !torrent.finished {
            let target = if none { torrent.save_path.clone() } else { path };
            self.move_storage(slot, target, MoveReason::ChangeDownloadPath);
        } else if let Some(torrent) = self.torrent_mut(slot) {
            torrent.download_path = path;
            self.emit(slot, Event::TorrentSavePathChanged);
            self.request_save(slot);
        }
        true
    }

    /// What a relative path of a torrent in manual mode is relative to.
    fn manual_base(&self, torrent: &Torrent) -> (Utf8PathBuf, Utf8PathBuf) {
        let defaults = self.settings.default_paths();
        if !self.settings.category_paths_in_manual_mode() {
            return (defaults.save, defaults.download);
        }
        let download = self.categories.download_path(&torrent.category, &defaults).unwrap_or_default();
        (self.categories.save_path(&torrent.category, &defaults), download)
    }

    pub fn add_tag(&mut self, id: TorrentId, tag: Tag) -> bool {
        let Some(slot) = self.slot(id) else { return false };
        self.know_tag(&tag);
        if self.torrent_mut(slot).is_some_and(|torrent| torrent.tags.insert(tag.clone())) {
            self.request_save(slot);
            self.emit(slot, |torrent| Event::TorrentTagAdded { torrent, tag });
        }
        true
    }

    pub fn remove_tag(&mut self, id: TorrentId, tag: &Tag) -> bool {
        let Some(slot) = self.slot(id) else { return false };
        if self.torrent_mut(slot).is_some_and(|torrent| torrent.tags.remove(tag)) {
            self.request_save(slot);
            self.emit(slot, |torrent| Event::TorrentTagRemoved { torrent, tag: tag.clone() });
        }
        true
    }

    // Saving

    fn request_save(&mut self, slot: Slot) {
        if let Some(torrent) = self.torrents.get_mut(&slot) {
            torrent.save_requested = true;
        }
    }

    fn save(&mut self, slot: Slot, flags: ResumeFlags) {
        let Some(torrent) = self.torrents.get_mut(&slot) else { return };
        torrent.save_requested = false;
        let Some(handle) = &torrent.handle else { return };
        match handle.save_resume_data(flags) {
            Ok(()) => self.saves_outstanding += 1,
            Err(error) => self.log.add(LogKind::Warning, error.to_string()),
        }
    }

    /// Ends a turn: several changes to a torrent cause one save.
    pub(crate) fn flush(&mut self) {
        let requested = self.torrents.iter().filter(|(_, torrent)| torrent.save_requested && torrent.handle.is_some());
        let slots: Vec<(Slot, Maintenance)> = requested.map(|(slot, torrent)| (*slot, torrent.maintenance)).collect();
        for (slot, maintenance) in slots {
            let with_metadata = maintenance == Maintenance::HandleMetadata;
            self.save(slot, if with_metadata { ResumeFlags::SAVE_INFO_DICT } else { ResumeFlags::empty() });
        }
    }

    /// The regular save of every torrent that changed.
    pub(crate) fn save_changed(&mut self) {
        for torrent in self.torrents.values_mut() {
            torrent.save_requested |= torrent.status.need_save_resume;
        }
    }

    pub(crate) fn refresh(&mut self) {
        // Until every torrent is back, the queue would be saved without the missing ones.
        if !self.restored {
            return;
        }
        self.queue_save_needed |= std::mem::take(&mut self.queue_changed);
        self.report(self.engine.post_torrent_updates());
        self.report(self.engine.post_session_stats());
    }

    fn save_queue(&mut self) {
        self.queue_save_needed = false;
        let mut queue: Vec<(i32, TorrentId)> = self
            .torrents
            .values()
            .filter(|torrent| torrent.status.queue_position >= 0)
            .map(|torrent| (torrent.status.queue_position, torrent.id()))
            .collect();
        queue.sort_unstable();
        self.store.store_queue(queue.into_iter().map(|(_, id)| id).collect());
    }

    pub(crate) fn begin_shutdown(&mut self) {
        self.report(self.engine.pause());
        if self.restored && std::mem::take(&mut self.queue_changed) {
            self.queue_save_needed = true;
            self.report(self.engine.post_torrent_updates());
        }
        for slot in self.torrents.keys().copied().collect::<Vec<_>>() {
            self.save(slot, ResumeFlags::ONLY_IF_MODIFIED);
        }
        self.moves.truncate(1);
    }

    /// Whether everything that a shutdown waits for is done.
    pub(crate) fn is_settled(&self) -> bool {
        self.saves_outstanding == 0 && self.moves.is_empty() && !self.queue_save_needed
    }

    pub(crate) fn is_moving(&self) -> bool {
        !self.moves.is_empty()
    }

    pub(crate) fn outstanding_saves(&self) -> usize {
        self.saves_outstanding
    }

    pub(crate) fn drain_alerts(&mut self) -> usize {
        let mut alerts = Vec::new();
        if let Err(error) = self.engine.drain_alerts(&mut alerts) {
            self.log.add(LogKind::Critical, error.to_string());
        }
        let count = alerts.len();
        for alert in alerts {
            self.handle_alert(alert);
        }
        count
    }

    pub(crate) fn into_engine(self) -> Box<dyn Engine> {
        self.engine
    }
}

fn unix_time() -> i64 {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
}

fn resolve(base: &Utf8Path, path: &Utf8Path) -> Utf8PathBuf {
    if path.as_str().is_empty() { base.to_owned() } else { mr_config::clean_path(base.join(path).as_str()) }
}

/// Tells the engine where the files are and what they are called there.
fn place_files(params: &mut AddParams, found: &FoundFiles) {
    match params.metadata().and_then(|metadata| metadata.describe().ok()) {
        Some(metadata) => place_files_of(params, &metadata, found),
        None => {
            let mut fields = params.fields();
            fields.save_path = found.save_path.to_string();
            params.set_fields(&fields);
        }
    }
}

fn place_files_of(params: &mut AddParams, metadata: &mr_engine::Metadata, found: &FoundFiles) {
    let mut fields = params.fields();
    fields.save_path = found.save_path.to_string();
    let files = metadata.files.iter().zip(0_i32..).filter(|(file, _)| !file.is_pad);
    let renamed = files.zip(&found.paths).map(|((_, index), path)| RenamedFile { index, path: path.to_string() });
    fields.renamed_files = renamed.collect();
    params.set_fields(&fields);
}

/// Removes the folders that a renamed file left empty, up to the first one it still shares.
fn remove_empty_folders(location: &Utf8Path, old: &Utf8Path, new: &Utf8Path) {
    let mut folder = old.parent();
    while let Some(path) = folder.filter(|path| !path.as_str().is_empty() && !new.starts_with(path)) {
        if fs::remove_dir(location.join(path)).is_err() {
            break;
        }
        folder = path.parent();
    }
}
