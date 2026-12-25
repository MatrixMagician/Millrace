//! The plugins of the search engine. Ported from upstream's `searchpluginmanager.cpp`,
//! `searchhandler.cpp` and `searchdownloadhandler.cpp`.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::future::pending;
use std::io::{self, Write};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use std::{fs, mem};

use mr_config::{SettingsStore, Utf8Path, Utf8PathBuf, clean_path};
use mr_core::{ExcludedNames, Log, LogKind};
use mr_i18n::tr;
use mr_net::{Downloaded, Downloader};
use percent_encoding::percent_decode_str;
use tempfile::NamedTempFile;
use tokio::process::Command;
use tokio::select;
use tokio::sync::{broadcast, oneshot};
use tokio::task::{JoinSet, spawn_blocking};
use tokio::time::{sleep, timeout};
use url::Url;

use crate::capabilities::{self, Capabilities};
use crate::environment::apply_proxy;
use crate::nova;
use crate::process::Process;
use crate::python::{PATIENCE, Python};
use crate::result::{Lines, SearchResult};
use crate::version::Version;

const INDEX: &str = "https://raw.githubusercontent.com/qbittorrent/search-plugins/refs/heads/master/nova3/engines/";
const DISABLED: &str = "SearchEngines/disabledEngines";
const TIME_LIMIT: Duration = Duration::from_secs(3 * 60);
/// How many events wait for a slow listener.
const EVENTS: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchPlugin {
    /// The name of its file.
    pub name: String,
    pub version: Version,
    pub full_name: String,
    pub url: String,
    pub categories: Vec<String>,
    pub is_enabled: bool,
}

/// What happened to the plugins, for those who show them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PluginEvent {
    Installed(String),
    Updated(String),
    InstallFailed {
        name: String,
        reason: String,
    },
    UpdateFailed {
        name: String,
        reason: String,
    },
    /// One was enabled, disabled or removed.
    Changed,
    /// How many plugins get a new version now.
    Checked(usize),
    CheckFailed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchEnd {
    Finished,
    /// By the user or by the time limit.
    Stopped,
    Failed,
}

/// What to look for.
#[derive(Clone, Debug)]
pub struct Query {
    pub pattern: String,
    pub category: String,
    pub plugins: Vec<String>,
}

/// Looks after the plugins and runs them. Nothing happens on the disk before the first use, as in upstream.
pub struct SearchPlugins {
    settings: Arc<SettingsStore>,
    log: Arc<Log>,
    downloader: Downloader,
    python: Python,
    /// `nova3` in the data folder.
    folder: Utf8PathBuf,
    /// One change to the files at a time. True once they are in place.
    turn: tokio::sync::Mutex<bool>,
    known: Mutex<BTreeMap<String, SearchPlugin>>,
    tasks: Mutex<JoinSet<()>>,
    events: broadcast::Sender<PluginEvent>,
}

// Every change is complete before anything can panic.
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl SearchPlugins {
    /// `data` is the data folder of the profile.
    pub fn new(settings: Arc<SettingsStore>, log: Arc<Log>, downloader: Downloader, data: &Utf8Path) -> Arc<Self> {
        Arc::new(Self {
            python: Python::new(Arc::clone(&settings), Arc::clone(&log)),
            settings,
            log,
            downloader,
            folder: data.join("nova3"),
            turn: tokio::sync::Mutex::default(),
            known: Mutex::default(),
            tasks: Mutex::default(),
            events: broadcast::Sender::new(EVENTS),
        })
    }

    pub fn subscribe(&self) -> broadcast::Receiver<PluginEvent> {
        self.events.subscribe()
    }

    fn tell(&self, event: PluginEvent) {
        // Without a window nobody listens.
        let _ = self.events.send(event);
    }

    fn tell_failure(&self, name: &str, is_update: bool, reason: String) {
        let name = name.to_owned();
        self.tell(if is_update {
            PluginEvent::UpdateFailed { name, reason }
        } else {
            PluginEvent::InstallFailed { name, reason }
        });
    }

    /// Ends what `spawn` started.
    pub async fn stop(&self) {
        let mut tasks = mem::take(&mut *lock(&self.tasks));
        tasks.shutdown().await;
    }

    /// Runs `work` until its end or until `stop`, then `after`, even if `work` panics.
    pub fn spawn(
        &self,
        work: impl Future<Output = ()> + Send + 'static,
        after: impl Future<Output = ()> + Send + 'static,
    ) {
        let log = Arc::clone(&self.log);
        let mut tasks = lock(&self.tasks);
        while tasks.try_join_next().is_some() {}
        tasks.spawn(async move {
            // Dropping the set ends the work.
            let mut inner = JoinSet::new();
            inner.spawn(work);
            if let Some(Err(error)) = inner.join_next().await {
                log.add(LogKind::Critical, format!("Search engine error. {error}"));
            }
            after.await;
        });
    }

    /// The interpreter, if there is one that works.
    pub async fn python(&self) -> Option<Utf8PathBuf> {
        self.python.find().await
    }

    /// Waits for changes under way, and prepares the files before the first use.
    async fn turn(&self) -> tokio::sync::MutexGuard<'_, bool> {
        let mut is_ready = self.turn.lock().await;
        if !*is_ready {
            let (folder, log) = (self.folder.clone(), Arc::clone(&self.log));
            let updated = blocking(move || nova::update(&folder, &log)).await;
            if let Err(error) = updated {
                let text = format!("Cannot write the files of the search engine. Error: \"{error}\"");
                self.log.add(LogKind::Warning, text);
            }
            self.refresh().await;
            *is_ready = true;
        }
        is_ready
    }

    /// Sorted by name.
    pub async fn all(&self) -> Vec<SearchPlugin> {
        let _turn = self.turn().await;
        lock(&self.known).values().cloned().collect()
    }

    fn engines(&self) -> Utf8PathBuf {
        self.folder.join("engines")
    }

    async fn script(&self, name: &str) -> Option<Command> {
        let mut command = Command::new(self.python().await?);
        // Isolated from the user's Python packages, and with UTF-8 whatever the locale.
        command.args(["-I", "-Xutf8=1"]).arg(self.folder.join(name));
        apply_proxy(&self.settings, &mut command);
        Some(command)
    }

    /// Asks the plugins what they are. As in upstream, one that no longer works stays in the list.
    async fn refresh(&self) {
        let Some(described) = self.describe().await else { return };
        let (engines, log) = (self.engines(), Arc::clone(&self.log));
        let with_versions = move || {
            let version =
                |plugin: &Capabilities| nova::file_version(&engines.join(format!("{}.py", plugin.name)), &log);
            Ok(described.into_iter().map(|plugin| (version(&plugin), plugin)).collect::<Vec<_>>())
        };
        let disabled: Vec<String> = self.settings.get(DISABLED, Vec::new());
        let described = blocking(with_versions).await.unwrap_or_default();
        let mut known = lock(&self.known);
        for (version, Capabilities { name, full_name, url, categories }) in described {
            let event = match known.get(&name) {
                None => PluginEvent::Installed(name.clone()),
                Some(old) if old.version != version => PluginEvent::Updated(name.clone()),
                Some(_) => continue,
            };
            let is_enabled = !disabled.contains(&name);
            let plugin = SearchPlugin { name: name.clone(), version, full_name, url, categories, is_enabled };
            known.insert(name, plugin);
            self.tell(event);
        }
    }

    async fn describe(&self) -> Option<Vec<Capabilities>> {
        let mut command = self.script("nova2.py").await?;
        let process = Process::start(command.arg("--capabilities")).ok()?;
        let mut output = Vec::new();
        let run = process.run(pending(), |part| output.extend_from_slice(part));
        let ended = timeout(PATIENCE, run).await.ok()?.ok()?;
        if !ended.errors.is_empty() {
            let text = format!("Error occurred when fetching search engine capabilities. Error: \"{}\".", ended.errors);
            self.log.add(LogKind::Warning, text);
        }
        capabilities::parse(&String::from_utf8_lossy(&output))
    }

    pub async fn enable(&self, name: &str, is_enabled: bool) {
        let _turn = self.turn().await;
        let mut known = lock(&self.known);
        let Some(plugin) = known.get_mut(name) else { return };
        plugin.is_enabled = is_enabled;
        let mut disabled: Vec<String> = self.settings.get(DISABLED, Vec::new());
        if is_enabled {
            disabled.retain(|disabled| disabled != name);
        } else if !disabled.iter().any(|disabled| disabled == name) {
            disabled.push(name.to_owned());
        }
        self.settings.set(DISABLED, &disabled);
        self.tell(PluginEvent::Changed);
    }

    /// Installs or updates a plugin from a file, or in the background from a URL.
    pub async fn install(self: &Arc<Self>, source: &str) {
        let is_file_url = source.get(..5).is_some_and(|start| start.eq_ignore_ascii_case("file:"));
        if is_file_url || Downloader::supports(source) {
            let (plugins, url) = (Arc::clone(self), source.to_owned());
            return self.spawn(async move { plugins.install_from_url(&url).await }, async {});
        }
        let path = if source.contains(['/', '\\']) { clean_path(source) } else { source.into() };
        let name = path.file_name().unwrap_or_default();
        let stem = name.len().checked_sub(3).and_then(|end| name.split_at_checked(end));
        if let Some((name, _)) = stem.filter(|(_, extension)| extension.eq_ignore_ascii_case(".py")) {
            self.install_file(name, &path).await;
        } else {
            self.tell_failure(name, false, "Unknown search engine plugin file format.".to_owned());
        }
    }

    async fn install_from_url(&self, source: &str) {
        let (url, file) = match self.fetch(source).await {
            Ok(fetched) => fetched,
            Err(reason) => {
                let file = source.rsplit('/').next().unwrap_or_default();
                let name = file.strip_suffix(".py").unwrap_or(file);
                let is_update = lock(&self.known).contains_key(name);
                return self.tell_failure(name, is_update, format!("Failed to download the plugin file. {reason}"));
            }
        };
        let Some(path) = Utf8Path::from_path(file.path()) else { return };
        let decoded = percent_decode_str(url.path()).decode_utf8_lossy().into_owned();
        let name = clean_path(&decoded).file_name().unwrap_or_default().to_owned();
        let name = name.rsplit_once('.').map_or(name.as_str(), |(name, _)| name);
        self.install_file(name, path).await;
    }

    /// The error is for the user.
    async fn fetch(&self, source: &str) -> Result<(Url, NamedTempFile), String> {
        let url = Url::parse(source).map_err(|error| error.to_string())?;
        let content = if url.scheme() == "file" {
            let path = url.to_file_path().map_err(|()| "Invalid path".to_owned())?;
            blocking(move || fs::read(path)).await.map_err(|error| error.to_string())?
        } else {
            match self.downloader.download(source, 0).await {
                Ok(Downloaded::Data(content)) => content,
                Ok(Downloaded::Magnet(_)) => return Err("Redirected to magnet URI".to_owned()),
                Err(error) => return Err(error.to_string()),
            }
        };
        let saved = blocking(move || {
            let mut file = NamedTempFile::new()?;
            file.write_all(&content)?;
            Ok(file)
        });
        Ok((url, saved.await.map_err(|error| error.to_string())?))
    }

    async fn install_file(&self, name: &str, source: &Utf8Path) {
        let _turn = self.turn().await;
        let (folder, log, path) = (self.folder.clone(), Arc::clone(&self.log), source.to_owned());
        let version = blocking(move || {
            nova::clear_cache(&folder);
            Ok(nova::file_version(&path, &log))
        });
        let version = version.await.unwrap_or_default();
        let installed = lock(&self.known).get(name).map(|plugin| plugin.version);
        if let Some(installed) = installed.filter(|installed| *installed >= version) {
            let text = format!(
                "Same or newer version of search plugin is already installed. Plugin name: \"{name}\". Current version: {installed}. Incoming version: {version}"
            );
            self.log.add(LogKind::Info, text);
            let reason = "A more recent version of this plugin is already installed.";
            return self.tell_failure(name, true, reason.to_owned());
        }
        let target = self.engines().join(format!("{name}.py"));
        let is_update = target.exists();
        let backup = Utf8PathBuf::from(format!("{target}.bak"));
        let (from, to, old) = (source.to_owned(), target.clone(), backup.clone());
        let Ok(has_backup) = blocking(move || replace(&from, &to, &old)).await else {
            return self.tell_failure(name, is_update, "Search plugin installation failed.".to_owned());
        };
        self.refresh().await;
        if lock(&self.known).contains_key(name) {
            let text = format!("Search plugin has been updated. Plugin name: \"{name}\". Version: {version}.");
            self.log.add(LogKind::Info, text);
            if has_backup {
                let _ = blocking(move || fs::remove_file(backup)).await;
            }
        } else {
            self.log.add(LogKind::Info, format!("Search plugin installation failed. Plugin name: \"{name}\""));
            let undo = move || if has_backup { fs::rename(backup, target) } else { fs::remove_file(target) };
            if blocking(undo).await.is_ok() && has_backup {
                self.refresh().await;
            }
            self.tell_failure(name, is_update, "Plugin is not supported.".to_owned());
        }
    }

    /// The name may have wildcards for the files, as in upstream.
    pub async fn uninstall(&self, name: &str) {
        let _turn = self.turn().await;
        let (folder, engines) = (self.folder.clone(), self.engines());
        let files = ExcludedNames::new(&[format!("{name}.*")]);
        let remove = move || {
            nova::clear_cache(&folder);
            for entry in engines.read_dir_utf8()? {
                let entry = entry?;
                let is_file = entry.metadata().is_ok_and(|metadata| metadata.is_file());
                if is_file && !entry.file_name().starts_with('.') && files.matches(entry.file_name().into()) {
                    fs::remove_file(entry.path())?;
                }
            }
            Ok(())
        };
        if let Err(error) = blocking(remove).await {
            let text =
                format!("Cannot remove the files of a search plugin. Plugin name: \"{name}\". Error: \"{error}\"");
            self.log.add(LogKind::Warning, text);
        }
        lock(&self.known).remove(name);
        self.tell(PluginEvent::Changed);
    }

    /// Looks for new versions in upstream's index and installs them, all in the background. This installs
    /// plugins that are missing too.
    pub async fn check_for_updates(self: &Arc<Self>) {
        drop(self.turn().await);
        let plugins = Arc::clone(self);
        self.spawn(async move { plugins.update_from_index().await }, async {});
    }

    async fn update_from_index(self: &Arc<Self>) {
        let info = |text: String| self.log.add(LogKind::Info, text);
        let index = match self.downloader.download(&format!("{INDEX}versions.txt"), 0).await {
            Ok(Downloaded::Data(index)) => Ok(index),
            Ok(Downloaded::Magnet(_)) => Err("Redirected to magnet URI".to_owned()),
            Err(error) => Err(error.to_string()),
        };
        let index = index.map_err(|reason| format!("Update server is temporarily unavailable. {reason}"));
        let outdated = match index.and_then(|index| self.find_outdated(&index)) {
            Ok(outdated) => outdated,
            Err(reason) => {
                info(format!("Failed to check for plugin updates: {reason}"));
                return self.tell(PluginEvent::CheckFailed(reason));
            }
        };
        self.tell(PluginEvent::Checked(outdated.len()));
        if outdated.is_empty() {
            return info("All plugins are already up to date.".to_owned());
        }
        info(format!("Updating {} plugins", outdated.len()));
        for name in outdated {
            info(format!("Updating plugin {name}"));
            self.install(&format!("{INDEX}{name}.py")).await;
        }
    }

    /// Reads lines such as `name: 1.2`.
    fn find_outdated(&self, index: &[u8]) -> Result<Vec<String>, String> {
        let index = String::from_utf8_lossy(index);
        let lines = index.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('#'));
        let (mut outdated, mut total, mut wrong) = (Vec::new(), 0, 0);
        for line in lines {
            total += 1;
            let mut parts = line.split(':').filter(|part| !part.is_empty()).map(str::trim);
            let entry = (parts.next(), parts.next().and_then(Version::parse), parts.next());
            let (Some(name), Some(version), None) = entry else {
                wrong += 1;
                continue;
            };
            let is_outdated = lock(&self.known).get(name).is_none_or(|plugin| plugin.version < version);
            if is_outdated {
                let text = format!("Plugin \"{name}\" is outdated, updating to version {version}");
                self.log.add(LogKind::Info, text);
                if !outdated.iter().any(|known| known == name) {
                    outdated.push(name.to_owned());
                }
            }
        }
        if wrong > 0 {
            return Err(format!("Incorrect update info received for {wrong} out of {total} plugins."));
        }
        Ok(outdated)
    }

    /// Runs a search until its end, the time limit, or a message or the end of the sender of `stop`.
    pub async fn search(
        &self,
        query: &Query,
        stop: oneshot::Receiver<()>,
        mut on_results: impl FnMut(Vec<SearchResult>),
    ) -> SearchEnd {
        let limit = sleep(TIME_LIMIT);
        let stop = async {
            select! {
                _ = stop => {}
                () = limit => {}
            }
        };
        let Query { pattern, category, plugins } = query;
        let describe = |what: &str, error: &str| {
            let engines = plugins.join(", ");
            let text = format!(
                "{what}. Search query: \"{pattern}\". Category: \"{category}\". Engines: \"{engines}\". Error: \"{error}\"."
            );
            self.log.add(LogKind::Warning, text);
        };
        // The names of the plugins are needed for the results.
        drop(self.turn().await);
        let process = match self.script("nova2.py").await {
            Some(mut command) => {
                Process::start(command.arg(plugins.join(",")).arg(category).args(pattern.split(' '))).ok()
            }
            None => None,
        };
        let Some(process) = process else {
            describe("Search process failed", "Process failed to start");
            return SearchEnd::Failed;
        };
        let mut lines = Lines::default();
        let on_output = |output: &[u8]| {
            let engine = |url: &str| self.name_by_url(url);
            let results = lines.push(output).into_iter().filter_map(|line| SearchResult::parse(&line, engine));
            let results: Vec<_> = results.collect();
            if !results.is_empty() {
                on_results(results);
            }
        };
        match process.run(stop, on_output).await {
            Ok(ended) => {
                if !ended.was_stopped && ended.status.code().is_none() {
                    describe("Search process failed", "Process crashed");
                }
                if !ended.errors.is_empty() {
                    describe("Error occurred in search engine", &ended.errors);
                }
                match (ended.was_stopped, ended.status.success()) {
                    (true, _) => SearchEnd::Stopped,
                    (false, true) => SearchEnd::Finished,
                    (false, false) => SearchEnd::Failed,
                }
            }
            Err(_) => {
                describe("Search process failed", "Process unknown error");
                SearchEnd::Failed
            }
        }
    }

    fn name_by_url(&self, url: &str) -> String {
        let known = lock(&self.known);
        known.values().find(|plugin| plugin.url == url).map(|plugin| plugin.name.clone()).unwrap_or_default()
    }

    /// Has a plugin download a torrent. The answer is a magnet link or the path of a file, or empty if
    /// that failed. The log says why.
    pub async fn download(&self, plugin: &str, url: &str) -> String {
        drop(self.turn().await);
        let Some(mut command) = self.script("nova2dl.py").await else { return String::new() };
        let Ok(process) = Process::start(command.args([plugin, url])) else { return String::new() };
        let mut output = Vec::new();
        let Ok(ended) = process.run(pending(), |part| output.extend_from_slice(part)).await else {
            return String::new();
        };
        if !ended.errors.is_empty() {
            let text = format!(
                "Error occurred when downloading torrent via search engine. Engine: \"{plugin}\". URL: \"{url}\". Error: \"{}\".",
                ended.errors
            );
            self.log.add(LogKind::Warning, text);
        }
        // The path and the URL.
        let output = String::from_utf8_lossy(&output);
        match output.trim().split(' ').collect::<Vec<_>>()[..] {
            [path, _] if ended.status.success() => path.to_owned(),
            _ => String::new(),
        }
    }
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> io::Result<T> + Send + 'static) -> io::Result<T> {
    spawn_blocking(work).await.map_err(io::Error::other)?
}

/// Copies `source` to `target`. Returns whether there is a backup of the old file.
fn replace(source: &Utf8Path, target: &Utf8Path, backup: &Utf8Path) -> io::Result<bool> {
    if source == target {
        return Ok(false);
    }
    let has_backup = target.exists() && fs::rename(target, backup).is_ok();
    // A copy of a file without write permission could not be replaced later.
    let copied = fs::read(source).and_then(|content| fs::write(target, content));
    copied.map(|()| has_backup).inspect_err(|_| {
        let _ = if has_backup { fs::rename(backup, target) } else { fs::remove_file(target) };
    })
}

/// What users call a category. Empty for one that does not exist.
pub fn category_name(id: &str) -> Cow<'static, str> {
    match id {
        "all" => tr("SearchPluginManager", "All categories"),
        "anime" => tr("SearchPluginManager", "Anime"),
        "books" => tr("SearchPluginManager", "Books"),
        "games" => tr("SearchPluginManager", "Games"),
        "movies" => tr("SearchPluginManager", "Movies"),
        "music" => tr("SearchPluginManager", "Music"),
        "pictures" => tr("SearchPluginManager", "Pictures"),
        "software" => tr("SearchPluginManager", "Software"),
        "tv" => tr("SearchPluginManager", "TV shows"),
        _ => "".into(),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::PluginEvent;
    use crate::testing::{Rig, fixture};

    #[tokio::test]
    async fn a_failed_installation_leaves_nothing_behind() {
        let rig = Rig::new();
        rig.plugins.install(fixture("broken/broken.py").as_str()).await;
        rig.plugins.install(fixture("absent.py").as_str()).await;
        assert!(rig.plugins.all().await.is_empty());
        assert_eq!(rig.engines(), ["__init__.py"]);

        // A file that was there before, but did not work either, comes back.
        let old = rig.root.join("nova3/engines/broken.py");
        fs::write(&old, "old").unwrap();
        rig.plugins.install(fixture("broken/broken.py").as_str()).await;
        assert_eq!(fs::read_to_string(old).unwrap(), "old");
        assert_eq!(rig.engines(), ["__init__.py", "broken.py"]);
    }

    #[tokio::test]
    async fn plugins_outlive_the_program() {
        let rig = Rig::new();
        for name in ["fixture.py", "other.py"] {
            rig.plugins.install(fixture(name).as_str()).await;
        }
        rig.plugins.enable("other", false).await;
        assert_eq!(rig.settings.get("SearchEngines/disabledEngines", String::new()), "other");
        let before = rig.plugins.all().await;
        assert_eq!(before.iter().map(|plugin| plugin.is_enabled).collect::<Vec<_>>(), [true, false]);
        assert_eq!(rig.restarted().all().await, before);
        rig.plugins.uninstall("other").await;
        assert_eq!(rig.restarted().all().await, before[..1]);
    }

    #[tokio::test]
    async fn listeners_hear_how_it_went() {
        let rig = Rig::new();
        assert!(rig.plugins.all().await.is_empty());
        let mut events = rig.plugins.subscribe();
        let failed = |name: &str, reason: &str| (name.to_owned(), reason.to_owned());
        rig.plugins.install(fixture("fixture.py").as_str()).await;
        assert_eq!(events.try_recv(), Ok(PluginEvent::Installed("fixture".to_owned())));
        rig.plugins.install(fixture("fixture.py").as_str()).await;
        let (name, reason) = failed("fixture", "A more recent version of this plugin is already installed.");
        assert_eq!(events.try_recv(), Ok(PluginEvent::UpdateFailed { name, reason }));
        rig.plugins.install(fixture("broken/broken.py").as_str()).await;
        let (name, reason) = failed("broken", "Plugin is not supported.");
        assert_eq!(events.try_recv(), Ok(PluginEvent::InstallFailed { name, reason }));
        rig.plugins.install("/a/plugin.txt").await;
        let (name, reason) = failed("plugin.txt", "Unknown search engine plugin file format.");
        assert_eq!(events.try_recv(), Ok(PluginEvent::InstallFailed { name, reason }));
        rig.plugins.install("file:///absent/new.py").await;
        let event = events.recv().await.unwrap();
        let PluginEvent::InstallFailed { name, reason } = event else { panic!("{event:?}") };
        assert_eq!(name, "new");
        assert!(reason.starts_with("Failed to download the plugin file. "), "{reason}");
        rig.plugins.enable("fixture", false).await;
        rig.plugins.uninstall("fixture").await;
        assert_eq!([events.try_recv(), events.try_recv()], [Ok(PluginEvent::Changed), Ok(PluginEvent::Changed)]);
        assert!(events.try_recv().is_err());
    }

    /// The texts are those of `parseVersionInfo`.
    #[tokio::test]
    async fn the_index_of_versions() {
        let rig = Rig::new();
        rig.plugins.install(fixture("fixture.py").as_str()).await;
        let outdated = |index: &str| rig.plugins.find_outdated(index.as_bytes());
        // It is version 1.2.
        assert_eq!(outdated("# a: 1.0\r\n\r\nfixture: 1.2\r\n"), Ok(Vec::new()));
        assert_eq!(outdated("fixture:1.10\nmissing: 1"), Ok(vec!["fixture".to_owned(), "missing".to_owned()]));
        let wrong = "Incorrect update info received for 3 out of 4 plugins.";
        // Comments and empty lines do not count.
        assert_eq!(outdated("# 1\n\na\nb: x\n\nc: 1: 2\nfixture: 1.1\n"), Err(wrong.to_owned()));
    }

    #[tokio::test]
    async fn a_panic_does_not_keep_the_rest_from_running() {
        let rig = Rig::new();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        rig.plugins.spawn(async { panic!("on purpose") }, async { sender.send(()).unwrap() });
        receiver.await.unwrap();
        assert!(rig.log()[0].starts_with("Search engine error. "), "{:?}", rig.log());
    }
}
