//! The installed plugins and the calls of their handlers. Ported from upstream's `pluginsengine.cpp`.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::sync::Arc;

use mlua::{IntoLua, IntoLuaMulti, Lua, Result as LuaResult, Value as LuaValue};
use mr_config::{Profile, Utf8Path, Utf8PathBuf, write_atomic};
use mr_core::{Event, FolderRename, LogKind, TorrentId, TorrentView, TrackerAnswer, pretty_json};
use serde_json::{Map, Value, json};

use crate::api::{Services, Status, Torrent, Tracker, list};
use crate::plugin::{Plugin, Version, read};

const MAX_CONFIG_SIZE: u64 = 10 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginInfo {
    /// The name of the file without its extension.
    pub id: String,
    pub name: String,
    pub version: Version,
    /// The user can run it from the menu.
    pub is_invocable: bool,
    pub is_enabled: bool,
}

struct Entry {
    plugin: Plugin,
    is_enabled: bool,
}

impl Entry {
    fn info(&self, id: &str) -> PluginInfo {
        PluginInfo {
            id: id.to_owned(),
            name: self.plugin.name.clone(),
            version: self.plugin.version,
            is_invocable: self.plugin.is_invocable,
            is_enabled: self.is_enabled,
        }
    }
}

pub struct Engine {
    services: Services,
    folder: Utf8PathBuf,
    config: Utf8PathBuf,
    plugins: BTreeMap<String, Entry>,
}

impl Engine {
    pub fn new(services: Services, profile: &Profile) -> Self {
        let (folder, config) =
            (profile.directories.data.join("plugins"), profile.directories.config.join("plugins.json"));
        Self { services, folder, config, plugins: BTreeMap::new() }
    }

    fn warn(&self, text: String) {
        self.services.log.add(LogKind::Warning, text);
    }

    pub fn load(&mut self) {
        let files = fs::read_dir(&self.folder).into_iter().flatten().flatten();
        let paths = files.filter_map(|file| Utf8PathBuf::from_path_buf(file.path()).ok());
        let is_plugin = |path: &Utf8PathBuf| {
            path.extension().is_some_and(|extension| extension.eq_ignore_ascii_case("lua")) && path.is_file()
        };
        let mut paths: Vec<_> = paths.filter(is_plugin).collect();
        paths.sort_unstable();
        for path in paths {
            match Plugin::load(&path, &self.services) {
                Ok(plugin) => {
                    let id = id_of(&path);
                    self.services.log.add(LogKind::Normal, format!("Loaded plugin. ID: {id}."));
                    self.plugins.insert(id, Entry { plugin, is_enabled: false });
                }
                Err(reason) => {
                    let file = path.file_name().unwrap_or_default();
                    self.warn(format!("Couldn't load plugin. File: {file}. Reason: {reason}"));
                }
            }
        }
        if !self.plugins.is_empty()
            && let Err(text) = self.read_config()
        {
            self.warn(text);
        }
    }

    fn read_config(&mut self) -> Result<(), String> {
        let path = &self.config;
        if fs::metadata(path).is_err_and(|error| error.kind() == ErrorKind::NotFound) {
            return Ok(());
        }
        let text =
            read(path, MAX_CONFIG_SIZE).map_err(|error| format!("Failed to load plugins configuration. {error}"))?;
        let config: Value = serde_json::from_slice(&text)
            .map_err(|error| format!("Failed to parse plugins configuration from {path}. Error: \"{error}\""))?;
        let config = config.as_object().ok_or_else(|| {
            format!("Failed to load plugins configuration from {path}. Error: \"Invalid data format.\"")
        })?;
        for (id, options) in config {
            if let Some(entry) = self.plugins.get_mut(id) {
                entry.is_enabled = options["enabled"].as_bool().unwrap_or_default();
            }
        }
        Ok(())
    }

    fn write_config(&self) {
        let options = |(id, entry): (&String, &Entry)| (id.clone(), json!({"enabled": entry.is_enabled}));
        let config: Map<String, Value> = self.plugins.iter().map(options).collect();
        let path = &self.config;
        if let Err(error) = write_atomic(path, &pretty_json(&Value::Object(config))) {
            self.warn(format!("Couldn't store plugins configuration to {path}. Error: {error}"));
        }
    }

    pub fn plugins(&self) -> Vec<PluginInfo> {
        self.plugins.iter().map(|(id, entry)| entry.info(id)).collect()
    }

    pub fn set_enabled(&mut self, id: &str, is_enabled: bool) {
        if let Some(entry) = self.plugins.get_mut(id)
            && entry.is_enabled != is_enabled
        {
            entry.is_enabled = is_enabled;
            self.write_config();
        }
    }

    /// Runs the `invoke` function of an enabled plugin.
    pub fn invoke(&self, id: &str) {
        self.call_one(id, "invoke", |_| Ok(()));
    }

    /// Copies the file into the profile. A plugin that is new starts disabled.
    pub fn install(&mut self, path: &Utf8Path) -> Result<PluginInfo, String> {
        let id = id_of(path);
        let old = self.plugins.get(&id).map(|entry| (entry.plugin.version, entry.is_enabled));
        let result = self.try_install(path, &id, old);
        match &result {
            Ok(plugin) => {
                let what = if old.is_some() { "Updated" } else { "Installed" };
                let text = format!("{what} plugin. ID: {id}. Version: {}.", plugin.version);
                self.services.log.add(LogKind::Normal, text);
            }
            Err(reason) => {
                let what = if old.is_some() { "update" } else { "install" };
                self.warn(format!("Couldn't {what} plugin. File: {path}. Reason: {reason}"));
            }
        }
        result
    }

    fn try_install(&mut self, path: &Utf8Path, id: &str, old: Option<(Version, bool)>) -> Result<PluginInfo, String> {
        if !path.is_absolute() {
            return Err(format!("'{path}' is invalid plugin path. An absolute path is expected."));
        }
        let plugin = Plugin::load(path, &self.services)?;
        let version = plugin.version;
        if let Some((installed, _)) = old
            && version <= installed
        {
            let which = if version == installed { "same" } else { "newest" };
            return Err(format!("The {which} version of plugin '{id}' is already installed."));
        }
        let copy = |_| fs::copy(path, self.folder.join(format!("{id}.lua")));
        fs::create_dir_all(&self.folder)
            .and_then(copy)
            .map_err(|_| format!("Couldn't copy file '{path}' to plugins directory."))?;
        let entry = Entry { plugin, is_enabled: old.is_some_and(|(_, enabled)| enabled) };
        let info = entry.info(id);
        self.plugins.insert(id.to_owned(), entry);
        self.write_config();
        Ok(info)
    }

    pub fn uninstall(&mut self, id: &str) -> Result<(), String> {
        let result = if self.plugins.contains_key(id) {
            match fs::remove_file(self.folder.join(format!("{id}.lua"))) {
                Err(error) if error.kind() != ErrorKind::NotFound => Err(error.to_string()),
                _ => Ok(()),
            }
        } else {
            Err(format!("Plugin '{id}' is not installed."))
        };
        match &result {
            Ok(()) => {
                self.plugins.remove(id);
                self.services.log.add(LogKind::Normal, format!("Uninstalled plugin. ID: {id}."));
                self.write_config();
            }
            Err(reason) => self.warn(format!("Couldn't uninstall plugin. ID: {id}. Reason: {reason}")),
        }
        result
    }

    /// Calls the handlers of `event`.
    ///
    /// Upstream 5.3.1 fails to call every handler that takes more than one torrent, and never announces what
    /// trackers answer. These calls follow the names and arguments that it declares.
    pub fn handle(&self, event: &Event) {
        let torrent = |view: &Arc<TorrentView>| Torrent::new(Arc::clone(view), self.services.core.clone());
        match event {
            Event::AddTorrentFailed { hashes, reason } => {
                self.call("onAddTorrentFailed", |_| Ok((TorrentId::new(hashes).to_string(), reason.as_str())));
            }
            Event::DuplicateTorrent { torrent: view, message } => {
                self.call("onDuplicateTorrentDetected", |_| Ok((view.id.to_string(), torrent(view), message.as_str())));
            }
            Event::TorrentsUpdated(views) => {
                self.call("onTorrentsUpdated", |lua| list(lua, views.iter().map(torrent)));
            }
            Event::TorrentAdded(view) => {
                self.call("onTorrentAdded", |_| Ok(torrent(view)));
                if view.metadata.is_some() {
                    self.call("onTorrentMetadataReady", |_| Ok(torrent(view)));
                }
            }
            Event::TorrentMetadataReceived(view) => self.call("onTorrentMetadataReady", |_| Ok(torrent(view))),
            Event::TorrentFinished(view) => self.call("onTorrentFinished", |_| Ok(torrent(view))),
            Event::TorrentStarted(view) => self.call("onTorrentStarted", |_| Ok(torrent(view))),
            Event::TorrentStopped(view) => self.call("onTorrentStopped", |_| Ok(torrent(view))),
            Event::TorrentSavePathChanged(view) => self.call("onTorrentSavePathChanged", |_| Ok(torrent(view))),
            Event::TorrentSavingModeChanged(view) => self.call("onTorrentSavingModeChanged", |_| Ok(torrent(view))),
            Event::TorrentCategoryChanged { torrent: view, previous } => {
                self.call("onTorrentCategoryChanged", |_| Ok((torrent(view), previous.as_str())));
            }
            Event::TorrentTagAdded { torrent: view, tag } => {
                self.call("onTorrentTagAdded", |_| Ok((torrent(view), tag.as_str())));
            }
            Event::TorrentTagRemoved { torrent: view, tag } => {
                self.call("onTorrentTagRemoved", |_| Ok((torrent(view), tag.as_str())));
            }
            Event::FileRenamed { torrent: view, index, old_path } => {
                self.call("onTorrentContentFileRenamed", |_| Ok((torrent(view), *index, old_path.as_str())));
            }
            Event::FolderRenamed { torrent: view, rename } => {
                self.call("onTorrentContentFolderRenamed", |lua| {
                    Ok((torrent(view), rename.new_path.as_str(), rename.old_path.as_str(), renamed(lua, rename)?))
                });
            }
            Event::FolderRenameFailed { torrent: view, rename } => {
                self.call("onTorrentContentFolderRenamingFailed", |lua| {
                    let failed = list(lua, rename.failed.iter().copied())?;
                    let (new, old) = (rename.new_path.as_str(), rename.old_path.as_str());
                    Ok((torrent(view), new, old, renamed(lua, rename)?, failed))
                });
            }
            Event::TorrentIoError { torrent: view, message } => {
                self.call("onTorrentIOError", |_| Ok((torrent(view), message.as_str())));
            }
            Event::TorrentAboutToBeRemoved(view) => self.call("onTorrentAboutToBeRemoved", |_| Ok(torrent(view))),
            Event::TrackerAnswered { torrent: view, url, answer } => {
                let name = match answer {
                    TrackerAnswer::Success => "onTorrentAnnounceSuccess",
                    TrackerAnswer::Warning => "onTorrentAnnounceWarning",
                    TrackerAnswer::Error => "onTorrentAnnounceError",
                };
                self.call(name, |_| Ok((torrent(view), url.as_str())));
            }
            Event::TrackersAdded { torrent: view, added } => {
                self.call("onTorrentTrackersAdded", |lua| {
                    Ok((torrent(view), list(lua, added.iter().cloned().map(Tracker))?))
                });
            }
            Event::TrackersRemoved { torrent: view, urls } => {
                self.call("onTorrentTrackersRemoved", |lua| {
                    Ok((torrent(view), list(lua, urls.iter().map(String::as_str))?))
                });
            }
            Event::TrackerStatusesUpdated { torrent: view, updated } => {
                self.call("onTorrentTrackerStatusesUpdated", |lua| {
                    let statuses = updated.iter().map(|status| (status.url.as_str(), Status(status.clone())));
                    Ok((torrent(view), lua.create_table_from(statuses)?))
                });
            }
            Event::Restored
            | Event::AllTorrentsFinished
            | Event::CategoryAdded(_)
            | Event::CategoryRemoved(_)
            | Event::CategoryOptionsChanged(_)
            | Event::TagAdded(_)
            | Event::TagRemoved(_)
            | Event::IpFilterParsed(_)
            | Event::SourceAdded { .. }
            | Event::SourceRefused { .. }
            | Event::TorrentChecked(_)
            | Event::TorrentIdChanged { .. }
            | Event::TrackersReset(_) => {}
        }
    }

    fn call<A: IntoLuaMulti>(&self, name: &str, arguments: impl Fn(&Lua) -> LuaResult<A>) {
        for id in self.plugins.keys() {
            self.call_one(id, name, &arguments);
        }
    }

    fn call_one<A: IntoLuaMulti>(&self, id: &str, name: &str, arguments: impl FnOnce(&Lua) -> LuaResult<A>) {
        if let Some(entry) = self.plugins.get(id).filter(|entry| entry.is_enabled)
            && let Err(reason) = entry.plugin.call(name, arguments)
        {
            self.warn(format!("Failed to call the plugin. Plugin: {id}. Reason: {reason}"));
        }
    }
}

/// The old paths of the files by their index.
fn renamed(lua: &Lua, rename: &FolderRename) -> LuaResult<LuaValue> {
    lua.create_table_from(rename.renamed.iter().map(|(index, path)| (*index, path.as_str())))?.into_lua(lua)
}

fn id_of(path: &Utf8Path) -> String {
    path.file_stem().unwrap_or_default().to_owned()
}
