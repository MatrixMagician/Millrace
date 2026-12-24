//! What a plugin sees as `qBittorrent`. Ported from upstream's `luaclasses.cpp` and `luafunctions.cpp`.

use std::cell::RefCell;
use std::sync::Arc;

use mlua::{
    AnyUserData, FromLua, Integer, IntoLua, Lua, MetaMethod, Result, Table, UserData, UserDataMethods, Value, Variadic,
};
use mr_config::Utf8Path;
use mr_core::{
    AnnounceStatus, CoreHandle, Log, LogKind, OperatingMode, Session, ShareLimitAction, ShareLimits, ShareLimitsMode,
    Tag, TorrentId, TorrentState, TorrentView, TrackerEndpoint, TrackerState, TrackerStatus,
};
use mr_engine::{TrackerSpec, clock_now};
use mr_net::{Mailer, friendly_duration, friendly_unit_with};
use tokio::runtime::Handle;

use crate::time;

/// What the functions of a plugin need. Cheap to clone.
#[derive(Clone)]
pub struct Services {
    pub core: CoreHandle,
    pub log: Arc<Log>,
    pub mailer: Mailer,
    /// Runs a command line. Returns false if it did not start.
    pub execute: fn(&str) -> bool,
}

/// As upstream converts: a number becomes text, and anything else becomes empty.
pub struct Text(pub String);

impl FromLua for Text {
    fn from_lua(value: Value, lua: &Lua) -> Result<Self> {
        let text = match value {
            Value::String(_) | Value::Integer(_) | Value::Number(_) => lua.coerce_string(value)?,
            _ => None,
        };
        Ok(Self(text.map(|text| text.to_string_lossy()).unwrap_or_default()))
    }
}

pub fn register(lua: &Lua, services: &Services) -> Result<()> {
    let names = lua.create_table()?;
    names.set(
        "debug",
        lua.create_function(|_, Text(message): Text| {
            // As upstream, only in a debug build.
            if cfg!(debug_assertions) {
                eprintln!("{message}");
            }
            Ok(())
        })?,
    )?;
    let log = Arc::clone(&services.log);
    names.set(
        "log",
        lua.create_function(move |_, Text(message): Text| {
            log.add(LogKind::Normal, message);
            Ok(())
        })?,
    )?;
    let execute = services.execute;
    names.set("exec", lua.create_function(move |_, Text(command): Text| Ok(execute(&command)))?)?;
    let mailer = services.mailer.clone();
    names.set(
        "sendMail",
        lua.create_function(move |_, (Text(subject), Text(body)): (Text, Text)| {
            mailer.send(&subject, &body);
            Ok(())
        })?,
    )?;
    names.set("friendlySizeUnit", lua.create_function(|_, (bytes, decimals)| Ok(size(bytes, decimals, "")))?)?;
    names.set("friendlySpeedUnit", lua.create_function(|_, (bytes, decimals)| Ok(size(bytes, decimals, "/s")))?)?;
    names.set("friendlyDuration", lua.create_function(|_, seconds: Integer| Ok(friendly_duration(seconds)))?)?;
    names.set(
        "formatDateTime",
        lua.create_function(|lua, arguments: Variadic<Value>| {
            let seconds = |value: &Value| Integer::from_lua(value.clone(), lua);
            match &arguments[..] {
                [time] => Ok(time::format(time::SHORT, seconds(time)?)),
                [pattern, time] => Ok(time::format(&Text::from_lua(pattern.clone(), lua)?.0, seconds(time)?)),
                _ => Err(mlua::Error::runtime("formatDateTime takes a time, or a format and a time")),
            }
        })?,
    )?;
    names
        .set("TrackerEntry", lua.create_function(|_, ()| Ok(Tracker(TrackerSpec { url: String::new(), tier: 0 })))?)?;
    names.set("ShareLimits", lua.create_function(|_, ()| Ok(Limits(ShareLimits::default())))?)?;
    names.set(
        "TrackerEndpointState",
        lua.create_table_from([
            ("NotContacted", TrackerState::NotContacted as i32),
            ("Working", TrackerState::Working as i32),
            ("NotWorking", TrackerState::NotWorking as i32),
            ("TrackerError", TrackerState::TrackerError as i32),
            ("Unreachable", TrackerState::Unreachable as i32),
        ])?,
    )?;
    names.set(
        "ShareLimitAction",
        lua.create_table_from([
            ("Default", ShareLimitAction::Default as i32),
            ("Stop", ShareLimitAction::Stop as i32),
            ("Remove", ShareLimitAction::Remove as i32),
            ("RemoveWithContent", ShareLimitAction::RemoveWithContent as i32),
            ("EnableSuperSeeding", ShareLimitAction::EnableSuperSeeding as i32),
        ])?,
    )?;
    names.set(
        "ShareLimitsMode",
        lua.create_table_from([
            ("Default", ShareLimitsMode::Default as i32),
            ("MatchAny", ShareLimitsMode::MatchAny as i32),
            ("MatchAll", ShareLimitsMode::MatchAll as i32),
        ])?,
    )?;
    lua.globals().set("qBittorrent", names)
}

fn size(bytes: Integer, decimals: Option<Integer>, suffix: &str) -> String {
    let decimals = decimals.filter(|decimals| *decimals >= 0).map(|decimals| u8::try_from(decimals).unwrap_or(u8::MAX));
    let text = friendly_unit_with(bytes.try_into().ok(), decimals);
    if bytes < 0 { text } else { text + suffix }
}

/// A property by its name, or `None` if there is no such property.
trait Properties {
    fn property(&self, name: &str, lua: &Lua) -> Result<Option<Value>>;
}

/// Unknown names read as nil and refuse a value.
fn add_properties<T: Properties + 'static>(
    methods: &mut impl UserDataMethods<T>,
    set: impl Fn(&Lua, &T, &str, Value) -> Result<bool> + 'static,
) {
    methods.add_meta_method(MetaMethod::Index, |lua, this, Text(name): Text| {
        Ok(this.property(&name, lua)?.unwrap_or(Value::Nil))
    });
    methods.add_meta_method(MetaMethod::NewIndex, move |lua, this, (Text(name), value): (Text, Value)| {
        if set(lua, this, &name, value)? {
            return Ok(());
        }
        Err(mlua::Error::runtime(match this.property(&name, lua)? {
            Some(_) => format!("'{name}' is read-only"),
            None => format!("no writable member '{name}'"),
        }))
    });
}

/// A torrent as it was when the event happened, or after the last change that this plugin made to it.
pub struct Torrent {
    view: RefCell<Arc<TorrentView>>,
    core: CoreHandle,
}

impl Torrent {
    pub fn new(view: Arc<TorrentView>, core: CoreHandle) -> Self {
        Self { view: RefCell::new(view), core }
    }

    fn view(&self) -> Arc<TorrentView> {
        Arc::clone(&self.view.borrow())
    }

    /// Waits until the change is visible. The session never waits for a plugin, so this always ends.
    ///
    /// As upstream, nothing tells the plugin that the session refused a value.
    fn change(&self, command: impl FnOnce(&mut Session, TorrentId) -> bool + Send + 'static) -> Result<()> {
        let id = self.view.borrow().id;
        let answer = Handle::current().block_on(self.core.call(move |session| command(session, id)));
        let latest = self.core.view().torrents.get(&id).cloned();
        match (answer, latest) {
            (Some(_), Some(view)) => {
                self.view.replace(view);
                Ok(())
            }
            _ => Err(mlua::Error::runtime("the torrent is gone")),
        }
    }

    fn set(&self, name: &str, value: Value, lua: &Lua) -> Result<bool> {
        if name == "shareLimits" {
            let limits = AnyUserData::from_lua(value, lua)?.borrow::<Limits>()?.0;
            self.change(move |session, id| session.set_share_limits(id, limits))?;
            return Ok(true);
        }
        let set: fn(&mut Session, TorrentId, &str) -> bool = match name {
            "name" => Session::rename,
            "comment" => Session::set_comment,
            "category" => Session::set_category,
            "savePath" => |session, id, path| session.set_save_path(id, Utf8Path::new(path)),
            "downloadPath" => |session, id, path| session.set_download_path(id, Utf8Path::new(path)),
            _ => return Ok(false),
        };
        let Text(text) = Text::from_lua(value, lua)?;
        self.change(move |session, id| set(session, id, &text))?;
        Ok(true)
    }
}

impl Properties for Torrent {
    fn property(&self, name: &str, lua: &Lua) -> Result<Option<Value>> {
        let view = self.view();
        let (status, metadata) = (&view.status, view.metadata.as_deref());
        let hash = |is_known: bool, hash: &[u8]| -> String {
            if is_known { hash.iter().map(|byte| format!("{byte:02x}")).collect() } else { String::new() }
        };
        let since = |time: i64| if time == 0 { -1 } else { clock_now() - time };
        let value = match name {
            "id" => view.id.to_string().into_lua(lua),
            "infoHashV1" => hash(view.hashes.has_v1, &view.hashes.v1).into_lua(lua),
            "infoHashV2" => hash(view.hashes.has_v2, &view.hashes.v2).into_lua(lua),
            "hasMetadata" => metadata.is_some().into_lua(lua),
            "name" => view.name.as_str().into_lua(lua),
            "creationTime" => view.creation_date.into_lua(lua),
            "creator" => view.creator.as_str().into_lua(lua),
            "comment" => view.comment.as_str().into_lua(lua),
            "filesCount" => metadata.map_or(-1, |_| view.files.len() as i64).into_lua(lua),
            "pieceSize" => metadata.map_or(-1, |metadata| i64::from(metadata.piece_length)).into_lua(lua),
            "piecesCount" => metadata.map_or(-1, |metadata| metadata.num_pieces).into_lua(lua),
            "totalSize" => metadata.map_or(-1, |metadata| metadata.total_size).into_lua(lua),
            "private" => metadata.is_some_and(|metadata| metadata.is_private).into_lua(lua),
            "savePath" => view.save_path.as_str().into_lua(lua),
            "downloadPath" => view.download_path.as_str().into_lua(lua),
            "category" => view.category.as_str().into_lua(lua),
            "tags" => list(lua, view.tags.iter().map(Tag::as_str)),
            "addedTime" => status.added_time.into_lua(lua),
            "completedTime" => status.completed_time.into_lua(lua),
            "lastSeenComplete" => status.last_seen_complete_time.into_lua(lua),
            "activeTime" => status.active_seconds.into_lua(lua),
            "finishedTime" => status.finished_seconds.into_lua(lua),
            "timeSinceActivity" => view.seconds_since_activity().unwrap_or(-1).into_lua(lua),
            "timeSinceDownload" => since(status.last_download).into_lua(lua),
            "timeSinceUpload" => since(status.last_upload).into_lua(lua),
            "wantedSize" => status.total_wanted.into_lua(lua),
            "completedSize" => status.total_wanted_done.into_lua(lua),
            "wastedSize" => (status.total_failed_bytes + status.total_redundant_bytes).into_lua(lua),
            "piecesHave" => status.num_pieces.into_lua(lua),
            "progress" => view.progress.into_lua(lua),
            "rootPath" => view.root_path().as_str().into_lua(lua),
            "contentPath" => view.content_path().as_str().into_lua(lua),
            "currentTracker" => view.current_tracker().into_lua(lua),
            "trackerStatuses" => list(lua, view.trackers.iter().cloned().map(Status)),
            "urlSeeds" => list(lua, view.url_seeds.iter().map(String::as_str)),
            "shareLimits" => Limits(view.share_limits).into_lua(lua),
            "effectiveShareLimits" => Limits(view.effective_share_limits).into_lua(lua),
            "hasMissingFiles" => (view.state == TorrentState::MissingFiles).into_lua(lua),
            "hasError" => view.error.is_some().into_lua(lua),
            "error" => view.error.as_deref().unwrap_or_default().into_lua(lua),
            "queuePosition" => status.queue_position.into_lua(lua),
            _ => return Ok(None),
        };
        value.map(Some)
    }
}

pub fn list<T: IntoLua>(lua: &Lua, items: impl IntoIterator<Item = T>) -> Result<Value> {
    lua.create_sequence_from(items).map(Value::Table)
}

impl UserData for Torrent {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        add_properties(methods, |lua, this, name, value| this.set(name, value, lua));
        // An index out of range is no error.
        methods.add_method("filePath", |_, this, index: i32| {
            let view = this.view();
            let file = usize::try_from(index).ok().and_then(|index| view.files.get(index));
            Ok(file.map(|file| file.path.to_string()).unwrap_or_default())
        });
        methods.add_method("fileSize", |_, this, index: i32| {
            let view = this.view();
            Ok(usize::try_from(index).ok().and_then(|index| view.files.get(index)).map_or(-1, |file| file.size))
        });
        methods.add_method("hasTag", |_, this, Text(tag): Text| {
            Ok(Tag::new(&tag).is_some_and(|tag| this.view().tags.contains(&tag)))
        });
        // Both say whether the torrent changed.
        methods.add_method("addTag", |_, this, Text(tag): Text| {
            let Some(tag) = Tag::new(&tag).filter(|tag| !this.view().tags.contains(tag)) else { return Ok(false) };
            this.change(move |session, id| session.add_tag(id, tag))?;
            Ok(true)
        });
        methods.add_method("removeTag", |_, this, Text(tag): Text| {
            let Some(tag) = Tag::new(&tag).filter(|tag| this.view().tags.contains(tag)) else { return Ok(false) };
            this.change(move |session, id| session.remove_tag(id, &tag))?;
            Ok(true)
        });
        methods.add_method("clearTags", |_, this, ()| this.change(|session, id| session.set_tags(id, &[])));
        methods.add_method("start", |_, this, ()| {
            this.change(|session, id| session.start(id, OperatingMode::AutoManaged))
        });
        methods.add_method("stop", |_, this, ()| this.change(|session, id| session.stop(id)));
    }
}

/// Upstream's `TrackerEntry`.
pub struct Tracker(pub TrackerSpec);

impl Properties for Tracker {
    fn property(&self, name: &str, lua: &Lua) -> Result<Option<Value>> {
        let value = match name {
            "url" => self.0.url.as_str().into_lua(lua),
            "tier" => self.0.tier.into_lua(lua),
            _ => return Ok(None),
        };
        value.map(Some)
    }
}

/// Upstream's `TrackerEntryStatus`.
pub struct Status(pub TrackerStatus);

impl Properties for Status {
    fn property(&self, name: &str, lua: &Lua) -> Result<Option<Value>> {
        let value = match name {
            "url" => self.0.url.as_str().into_lua(lua),
            "tier" => self.0.tier.into_lua(lua),
            "endpoints" => endpoints(lua, &self.0.endpoints).map(Value::Table),
            _ => return announce_property(&self.0.status, name, lua),
        };
        value.map(Some)
    }
}

/// Upstream's keys are pairs of the address and the version of the protocol.
fn endpoints(lua: &Lua, endpoints: &[TrackerEndpoint]) -> Result<Table> {
    let table = lua.create_table()?;
    for endpoint in endpoints {
        let key = lua.create_table()?;
        key.push(endpoint.name.as_str())?;
        key.push(endpoint.bt_version)?;
        table.set(key, Endpoint(endpoint.clone()))?;
    }
    Ok(table)
}

/// Upstream's `TrackerEndpointStatus`.
struct Endpoint(TrackerEndpoint);

impl Properties for Endpoint {
    fn property(&self, name: &str, lua: &Lua) -> Result<Option<Value>> {
        let value = match name {
            "name" => self.0.name.as_str().into_lua(lua),
            "btVersion" => self.0.bt_version.into_lua(lua),
            "nextAnnounceTime" => self.0.status.next_announce.into_lua(lua),
            "minAnnounceTime" => self.0.status.min_announce.into_lua(lua),
            _ => return announce_property(&self.0.status, name, lua),
        };
        value.map(Some)
    }
}

fn announce_property(status: &AnnounceStatus, name: &str, lua: &Lua) -> Result<Option<Value>> {
    let value = match name {
        "updating" => status.is_updating.into_lua(lua),
        "state" => (status.state as i32).into_lua(lua),
        "message" => status.message.as_str().into_lua(lua),
        "numSeeds" => status.num_seeds.into_lua(lua),
        "numPeers" => status.num_peers.into_lua(lua),
        "numLeeches" => status.num_leeches.into_lua(lua),
        "numDownloaded" => status.num_downloaded.into_lua(lua),
        _ => return Ok(None),
    };
    value.map(Some)
}

/// Upstream's `ShareLimits`.
struct Limits(ShareLimits);

impl Properties for Limits {
    fn property(&self, name: &str, lua: &Lua) -> Result<Option<Value>> {
        let value = match name {
            "ratioLimit" => self.0.ratio.into_lua(lua),
            "seedingTimeLimit" => self.0.seeding_minutes.into_lua(lua),
            "inactiveSeedingTimeLimit" => self.0.inactive_seeding_minutes.into_lua(lua),
            "mode" => (self.0.mode as i32).into_lua(lua),
            "action" => (self.0.action as i32).into_lua(lua),
            _ => return Ok(None),
        };
        value.map(Some)
    }
}

macro_rules! read_only {
    ($($name:ident),+) => {
        $(impl UserData for $name {
            fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
                add_properties(methods, |_, _, _, _| Ok(false));
            }
        })+
    };
}

read_only!(Tracker, Status, Endpoint, Limits);
