//! Makes torrents from the user's files, as tasks that wait in a queue. Ported from upstream's
//! `torrentcreator.cpp`, `torrentcreationtask.cpp` and `torrentcreationmanager.cpp`.

use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use mr_config::{SettingsStore, Utf8Path, Utf8PathBuf, clean_path};
use mr_engine::{CreateRequest, NewFile, TorrentFormat, TrackerSpec, create_torrent};
use mr_http::describe;
use nix::unistd::{AccessFlags, access};
use tokio::task::spawn_blocking;

use crate::tag::natural_cmp;
use crate::{AddOptions, AddOutcome, ContentLayout, CoreHandle, StopCondition};

/// What goes into the torrent.
#[derive(Clone, Debug)]
pub struct CreatorParams {
    pub source: Utf8PathBuf,
    /// Empty for a temporary file.
    pub torrent_file: Utf8PathBuf,
    pub format: TorrentFormat,
    /// 0 selects a size automatically.
    pub piece_size: i32,
    pub is_private: bool,
    pub ignore_dotfiles: bool,
    pub comment: String,
    pub source_tag: String,
    /// An empty one starts the next tier.
    pub trackers: Vec<String>,
    pub url_seeds: Vec<String>,
}

/// The torrent file of a finished task. A temporary one goes with its task.
#[derive(Debug)]
pub struct CreatedFile {
    pub path: Utf8PathBuf,
    pub piece_size: i32,
    is_temporary: bool,
}

impl Drop for CreatedFile {
    fn drop(&mut self) {
        if self.is_temporary {
            // The session may have deleted it after adding it.
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// A task as it is now. Times are seconds since the Unix epoch.
#[derive(Clone, Debug)]
pub struct CreatorTask {
    pub id: String,
    pub params: Arc<CreatorParams>,
    pub added: i64,
    pub started: Option<i64>,
    pub finished: Option<i64>,
    pub percent: i32,
    /// The error is for the user. `None` until the task has finished.
    pub outcome: Option<Result<Arc<CreatedFile>, String>>,
}

struct Task {
    state: Mutex<CreatorTask>,
    start_seeding: bool,
    is_cancelled: AtomicBool,
}

// Every change to a task or to the list is complete before anything can panic.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn now() -> i64 {
    let elapsed = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
}

impl Task {
    fn is_cancelled(&self) -> bool {
        self.is_cancelled.load(Ordering::Relaxed)
    }

    fn cancel(&self) {
        self.is_cancelled.store(true, Ordering::Relaxed);
    }

    fn is_finished(&self) -> bool {
        lock(&self.state).finished.is_some()
    }

    /// Reads and hashes every file, so it blocks.
    fn create(self: &Arc<Self>) -> Result<CreatedFile, String> {
        let params = Arc::clone(&lock(&self.state).params);
        let request = request_for(&params);
        if params.ignore_dotfiles && request.files.is_empty() {
            return Err("All files have been filtered out by 'Ignore dotfiles' option".to_owned());
        }
        let task = Arc::clone(self);
        let on_piece = move |piece: i32, total: i32| {
            let percent = i64::from(piece) * 100 / i64::from(total.max(1));
            lock(&task.state).percent = i32::try_from(percent).unwrap_or(100);
            !task.is_cancelled()
        };
        let created = create_torrent(&request, on_piece).map_err(|error| error.to_string())?;
        if self.is_cancelled() {
            return Err("Operation aborted".to_owned());
        }
        let is_temporary = !is_valid_path(&params.torrent_file);
        let saved = if is_temporary {
            save_temporary(&created.data)
        } else {
            save(&params.torrent_file, &created.data).map(|()| params.torrent_file.clone())
        };
        let path = saved.map_err(|error| describe(&error))?;
        Ok(CreatedFile { path, piece_size: created.piece_size, is_temporary })
    }

    async fn run(self: Arc<Self>, core: &CoreHandle) {
        lock(&self.state).started = Some(now());
        let task = Arc::clone(&self);
        let created = spawn_blocking(move || task.create()).await.unwrap_or_else(|error| Err(error.to_string()));
        let mut outcome = created.map_err(|reason| format!("Create new torrent file failed. Reason: {reason}."));
        if self.is_cancelled() {
            return;
        }
        if self.start_seeding
            && let Ok(created) = &outcome
        {
            let params = Arc::clone(&lock(&self.state).params);
            if !seed(core, &created.path, &params.source).await {
                outcome = Err("Failed to start seeding.".to_owned());
            }
        }
        let mut state = lock(&self.state);
        state.finished = Some(now());
        state.percent = 100;
        state.outcome = Some(outcome.map(Arc::new));
    }
}

fn request_for(params: &CreatorParams) -> CreateRequest {
    let url_seeds = params.url_seeds.iter().map(|url| url.trim()).filter(|url| !url.is_empty());
    CreateRequest {
        parent_path: parent_of(&params.source).to_string(),
        files: find_files(&params.source, params.ignore_dotfiles),
        piece_size: params.piece_size,
        format: params.format,
        trackers: tiers(&params.trackers),
        url_seeds: url_seeds.map(str::to_owned).collect(),
        creator: format!("Millrace v{}", env!("CARGO_PKG_VERSION")),
        comment: params.comment.clone(),
        source: params.source_tag.clone(),
        is_private: params.is_private,
    }
}

/// How many pieces the torrent would have. Looks at every file, so it blocks. 0 without any file.
pub fn count_pieces(params: &CreatorParams) -> i32 {
    if params.source.as_str().is_empty() {
        return 0;
    }
    mr_engine::count_pieces(&request_for(params)).unwrap_or(0)
}

/// How to seed a torrent that was made from `source`. Nothing here follows the settings, which could keep the torrent
/// from seeding.
pub fn seed_options(source: &Utf8Path) -> AddOptions {
    AddOptions {
        save_path: parent_of(source).to_owned(),
        use_download_path: Some(false),
        stopped: Some(false),
        stop_condition: Some(StopCondition::None),
        seed_mode: true,
        content_layout: Some(ContentLayout::Original),
        auto_tmm: Some(false),
        ..AddOptions::default()
    }
}

async fn seed(core: &CoreHandle, torrent: &Utf8Path, source: &Utf8Path) -> bool {
    let outcome = core.add_source(torrent.as_str(), &seed_options(source)).await;
    !matches!(outcome, AddOutcome::Refused | AddOutcome::Duplicate)
}

#[derive(Default)]
struct Tasks {
    /// Those that were not finished when the next one came stand in front.
    list: Vec<(String, Arc<Task>)>,
    queue: VecDeque<Arc<Task>>,
    workers: usize,
}

/// The tasks since the start of the program. Dropping it cancels them.
pub struct TorrentCreator {
    core: CoreHandle,
    max_tasks: usize,
    max_workers: usize,
    tasks: Arc<Mutex<Tasks>>,
}

impl Drop for TorrentCreator {
    fn drop(&mut self) {
        let mut tasks = lock(&self.tasks);
        tasks.queue.clear();
        tasks.list.drain(..).for_each(|(_, task)| task.cancel());
    }
}

impl TorrentCreator {
    /// The limits hold until the program ends, as in upstream.
    pub fn new(core: CoreHandle, settings: &SettingsStore) -> Self {
        let max_tasks: i32 = settings.get("TorrentCreator/Manager/MaxTasks", 256);
        let max_workers: i32 = settings.get("TorrentCreator/Manager/NumThreads", 1);
        // Qt's own number of threads, one for each processor, stands for anything below 1.
        let processors = || std::thread::available_parallelism().map_or(1, usize::from);
        Self {
            core,
            max_tasks: usize::try_from(max_tasks).unwrap_or(0),
            max_workers: usize::try_from(max_workers).ok().filter(|count| *count > 0).unwrap_or_else(processors),
            tasks: Arc::default(),
        }
    }

    /// Returns the ID of the new task, or `None` if there are too many that have not finished.
    pub fn create(&self, params: CreatorParams, start_seeding: bool) -> Option<String> {
        let mut tasks = lock(&self.tasks);
        while tasks.list.len() >= self.max_tasks {
            let finished = tasks.list.iter().position(|(_, task)| task.is_finished())?;
            tasks.list.remove(finished);
        }
        let id = std::iter::repeat_with(new_id).find(|id| tasks.list.iter().all(|(known, _)| known != id))?;
        let state = CreatorTask {
            id: id.clone(),
            params: Arc::new(params),
            added: now(),
            started: None,
            finished: None,
            percent: 0,
            outcome: None,
        };
        let task = Arc::new(Task { state: Mutex::new(state), start_seeding, is_cancelled: AtomicBool::new(false) });
        // Upstream sorts by a key that changes when a task finishes, but never sorts again. There, the place
        // of a new task among finished and unfinished ones depends on the shape of its tree.
        let place = tasks.list.iter().rposition(|(_, task)| !task.is_finished()).map_or(0, |last| last + 1);
        tasks.list.insert(place, (id.clone(), Arc::clone(&task)));
        tasks.queue.push_back(task);
        if tasks.workers < self.max_workers {
            tasks.workers += 1;
            tokio::spawn(work(self.core.clone(), Arc::clone(&self.tasks)));
        }
        Some(id)
    }

    pub fn tasks(&self) -> Vec<CreatorTask> {
        lock(&self.tasks).list.iter().map(|(_, task)| lock(&task.state).clone()).collect()
    }

    pub fn task(&self, id: &str) -> Option<CreatorTask> {
        let tasks = lock(&self.tasks);
        tasks.list.iter().find(|(known, _)| known == id).map(|(_, task)| lock(&task.state).clone())
    }

    /// Cancels the task if it has not finished. Returns false for an unknown one.
    pub fn delete(&self, id: &str) -> bool {
        let mut tasks = lock(&self.tasks);
        let Some(place) = tasks.list.iter().position(|(known, _)| known == id) else { return false };
        let (_, task) = tasks.list.remove(place);
        task.cancel();
        tasks.queue.retain(|waiting| !Arc::ptr_eq(waiting, &task));
        true
    }
}

/// Runs tasks until none waits.
async fn work(core: CoreHandle, tasks: Arc<Mutex<Tasks>>) {
    let next = || {
        let mut tasks = lock(&tasks);
        let task = tasks.queue.pop_front();
        if task.is_none() {
            tasks.workers -= 1;
        }
        task
    };
    while let Some(task) = next() {
        task.run(&core).await;
    }
}

/// `QUuid::createUuid`
fn new_id() -> String {
    let bits = rand::random::<u128>() & !(0xf << 76) & !(0x3 << 62) | (0x4 << 76) | (0x2 << 62);
    let hex = format!("{bits:032x}");
    [&hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]].join("-")
}

/// `Path::parentPath`
fn parent_of(path: &Utf8Path) -> &Utf8Path {
    path.parent().unwrap_or(Utf8Path::new(""))
}

fn is_dotfile(path: &str) -> bool {
    path.rsplit('/').next().is_some_and(|name| name.starts_with('.'))
}

/// `Path::isValid`
pub fn is_valid_path(path: &Utf8Path) -> bool {
    let is_name = |name: &str| name.len() <= 255 && !name.bytes().any(|byte| byte < 32 || byte == 127);
    !path.as_str().is_empty() && path.as_str().split('/').all(is_name)
}

fn tiers(trackers: &[String]) -> Vec<TrackerSpec> {
    let mut tier = 0_u8;
    let mut specs: Vec<TrackerSpec> = Vec::new();
    for url in trackers {
        if !url.is_empty() {
            specs.push(TrackerSpec { url: url.trim().to_owned(), tier });
        } else if specs.last().is_some_and(|last| last.tier == tier) {
            tier = tier.saturating_add(1);
        }
    }
    specs
}

/// The files in upstream's order, relative to the parent of `source`. Links are followed, but only one level
/// deep if they lead to a folder. What cannot be read is left out.
fn find_files(source: &Utf8Path, ignore_dotfiles: bool) -> Vec<NewFile> {
    let is_wanted = |path: &Utf8Path| !ignore_dotfiles || !is_dotfile(path.as_str());
    let parent = parent_of(source);
    let new_file = |path: &Utf8Path, size: u64, is_executable: bool| {
        let path = clean_path(path.as_str());
        let path = path.strip_prefix(parent).unwrap_or(&path).to_string();
        NewFile { path, size: i64::try_from(size).unwrap_or(i64::MAX), is_executable }
    };
    if let Ok(metadata) = fs::metadata(source)
        && metadata.is_file()
    {
        // Upstream has libtorrent look at a single file, which notes this, and reads folders itself.
        let is_executable = metadata.permissions().mode() & 0o100 != 0;
        let wanted = is_wanted(source).then(|| new_file(source, metadata.len(), is_executable));
        return wanted.into_iter().collect();
    }

    let mut folders = vec![source.to_owned()];
    let mut unread = vec![source.to_owned()];
    while let Some(folder) = unread.pop() {
        for path in entries(&folder) {
            // A hidden folder is left out, but not the folders in it, as in upstream.
            if path.is_dir() && is_wanted(&path) {
                folders.push(path.clone());
            }
            if path.symlink_metadata().is_ok_and(|metadata| metadata.is_dir()) {
                unread.push(path);
            }
        }
    }
    let by_name = |left: &Utf8PathBuf, right: &Utf8PathBuf| {
        natural_cmp(left.as_str(), right.as_str()).then_with(|| left.cmp(right))
    };
    folders.sort_by(by_name);
    let mut files = Vec::new();
    for folder in folders {
        let mut paths = entries(&folder);
        paths.retain(|path| path.is_file() && is_wanted(path));
        paths.sort_by(by_name);
        files.extend(
            paths.iter().map(|path| new_file(path, path.metadata().map_or(0, |metadata| metadata.len()), false)),
        );
    }
    files
}

fn entries(folder: &Utf8Path) -> Vec<Utf8PathBuf> {
    // An empty path is the current folder.
    let place = if folder.as_str().is_empty() { Utf8Path::new(".") } else { folder };
    let names = fs::read_dir(place).into_iter().flatten().flatten();
    names.map(|entry| folder.join(entry.file_name().to_string_lossy().as_ref())).collect()
}

/// Replaces the file in one step, as `QSaveFile` does, which follows links and spares protected files.
fn save(path: &Utf8Path, data: &[u8]) -> io::Result<()> {
    // If this fails, the next step says why.
    let _ = fs::create_dir_all(parent_of(path));
    let path = path.canonicalize_utf8().unwrap_or_else(|_| path.to_owned());
    let existing = path.metadata().ok();
    if existing.as_ref().is_some_and(fs::Metadata::is_dir) {
        return Err(io::Error::other("Filename refers to a directory"));
    }
    if existing.is_some() && access(path.as_std_path(), AccessFlags::W_OK).is_err() {
        return Err(io::Error::other(format!("Existing file {path} is not writable")));
    }
    let temporary = parent_of(&path).join(format!(".{:016x}", rand::random::<u64>()));
    let created = OpenOptions::new().write(true).create_new(true).open(&temporary);
    let written = created.and_then(|mut file| {
        if let Some(existing) = &existing {
            file.set_permissions(Permissions::from_mode(existing.permissions().mode() & 0o777))?;
        }
        write_all(&mut file, data)?;
        fs::rename(&temporary, &path)
    });
    written.inspect_err(|_| {
        let _ = fs::remove_file(&temporary);
    })
}

fn write_all(file: &mut File, data: &[u8]) -> io::Result<()> {
    file.write_all(data)?;
    file.sync_all()
}

/// Only the user can read it.
fn save_temporary(data: &[u8]) -> io::Result<Utf8PathBuf> {
    let folder = Utf8PathBuf::from_path_buf(std::env::temp_dir()).unwrap_or_else(|_| "/tmp".into()).join(".millrace");
    fs::create_dir_all(&folder)?;
    let path = folder.join(format!("file_{:016x}", rand::random::<u64>()));
    let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path)?;
    file.write_all(data).inspect_err(|_| {
        let _ = fs::remove_file(&path);
    })?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    fn tree() -> (tempfile::TempDir, Utf8PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let path = Utf8PathBuf::from_path_buf(root.path().canonicalize().unwrap()).unwrap();
        for file in [
            "d/plain",
            "d/real/x1",
            "d/real/x10",
            "d/real/x2",
            "d/real/X3",
            "d/real/deep/y",
            "d/.h",
            "d/.f/z",
            "d/.f/g/z",
        ] {
            let file = path.join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "content").unwrap();
        }
        (root, path)
    }

    fn names(source: &Utf8Path, ignore_dotfiles: bool) -> Vec<String> {
        find_files(source, ignore_dotfiles).into_iter().map(|file| file.path).collect()
    }

    #[test]
    fn folders_are_read_as_in_upstream() {
        let (_root, path) = tree();
        symlink(path.join("d/plain"), path.join("d/filelink")).unwrap();
        symlink(path.join("d/real"), path.join("d/linked")).unwrap();
        symlink(path.join("nowhere"), path.join("d/broken")).unwrap();
        let shown = [
            "d/filelink",
            "d/plain",
            "d/.f/g/z",
            "d/linked/x1",
            "d/linked/x2",
            "d/linked/X3",
            "d/linked/x10",
            "d/real/x1",
            "d/real/x2",
            "d/real/X3",
            "d/real/x10",
            "d/real/deep/y",
        ];
        assert_eq!(names(&path.join("d"), true), shown);
        let all = names(&path.join("d"), false);
        assert_eq!((all.len(), all[0].as_str(), all[3].as_str()), (shown.len() + 2, "d/.h", "d/.f/z"));
        assert!(names(&path.join("nothing"), false).is_empty() && names(Utf8Path::new(""), true).len() < 100);
    }

    #[test]
    fn pieces_are_counted_as_the_format_needs() {
        let (_root, path) = tree();
        let count = |source: &str, format| {
            count_pieces(&CreatorParams {
                source: if source.is_empty() { Utf8PathBuf::new() } else { path.join(source) },
                torrent_file: Utf8PathBuf::new(),
                format,
                piece_size: 16384,
                is_private: false,
                ignore_dotfiles: true,
                comment: String::new(),
                source_tag: String::new(),
                trackers: Vec::new(),
                url_seeds: Vec::new(),
            })
        };
        // In v2, no two files share a piece.
        let files = names(&path.join("d"), true).len();
        assert_eq!(count("d", TorrentFormat::V1), 1);
        assert_eq!(usize::try_from(count("d", TorrentFormat::V2)), Ok(files));
        fs::write(path.join("large"), vec![0; 40_000]).unwrap();
        assert_eq!(count("large", TorrentFormat::V1), 3);
        for source in ["", "nothing", "d/.h"] {
            assert_eq!(count(source, TorrentFormat::Hybrid), 0, "{source}");
        }
    }

    #[test]
    fn only_a_single_file_is_marked_as_executable() {
        let (_root, path) = tree();
        let file = path.join("d/plain");
        fs::set_permissions(&file, Permissions::from_mode(0o755)).unwrap();
        let single = find_files(&file, true);
        assert_eq!((single.len(), single[0].path.as_str(), single[0].is_executable), (1, "plain", true));
        assert!(find_files(&path.join("d"), true).iter().all(|file| !file.is_executable));
        assert!(names(&path.join("d/.h"), true).is_empty());
        assert_eq!(names(&path.join("d/.h"), false), [".h"]);
    }

    #[test]
    fn an_empty_line_starts_a_tier_only_after_a_tracker() {
        let trackers = ["", "", "a", " b ", "", "", "c"].map(str::to_owned);
        let tiers: Vec<_> = tiers(&trackers).into_iter().map(|tracker| (tracker.url, tracker.tier)).collect();
        assert_eq!(tiers, [("a".to_owned(), 0), ("b".to_owned(), 0), ("c".to_owned(), 1)]);
    }

    #[test]
    fn a_file_is_replaced_and_keeps_its_permissions() {
        let (_root, path) = tree();
        let (file, link) = (path.join("new/a.torrent"), path.join("link"));
        save(&file, b"1").unwrap();
        fs::set_permissions(&file, Permissions::from_mode(0o640)).unwrap();
        symlink(&file, &link).unwrap();
        save(&link, b"2").unwrap();
        assert!(link.is_symlink());
        assert_eq!(fs::read(&file).unwrap(), b"2");
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o640);
        assert_eq!(entries(&path.join("new")), [file]);
        assert_eq!(save(&path.join("d"), b"").unwrap_err().to_string(), "Filename refers to a directory");
    }

    #[test]
    fn ids_are_random_uuids() {
        let id = new_id();
        let lengths: Vec<_> = id.split('-').map(str::len).collect();
        assert_eq!(lengths, [8, 4, 4, 4, 12]);
        assert!(id.as_bytes()[14] == b'4' && b"89ab".contains(&id.as_bytes()[19]), "{id}");
        assert_ne!(id, new_id());
    }

    #[test]
    fn names_that_cannot_be_files() {
        for path in ["a", "/a/../b.torrent", "é"] {
            assert!(is_valid_path(path.into()), "{path}");
        }
        for path in ["", "a\n", &"a".repeat(256), "a/\u{7f}/b"] {
            assert!(!is_valid_path(path.into()), "{path}");
        }
    }
}
