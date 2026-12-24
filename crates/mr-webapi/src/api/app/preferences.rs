//! Every key of `app/preferences`: where its setting is, and how the value converts in each direction.
//! Ported from upstream's `appcontroller.cpp`, `preferences.cpp`, `sessionimpl.cpp`, `application.cpp`,
//! `rss_session.cpp`, `rss_autodownloader.cpp` and `proxyconfigurationmanager.cpp`.

use std::fs;
use std::sync::LazyLock;

use mr_config::{Profile, Setting, SettingsStore, Utf8PathBuf, Value as Stored, Variant, clean_path};
use mr_core::{Log, WatchedFolders};
use serde_json::{Map, Value};

use super::address::{HostAddress, normal_subnet};
use super::convert::{to_bool, to_double, to_int, to_lines, to_long, to_path, to_port, to_text, try_int, wrapping_int};
use super::{network, watched};
use crate::api::ApiError;
use crate::password::hash_password;
use crate::translation::system_locale;

/// The members of the JSON that a client sent.
type Request = Map<String, Value>;

/// What the preferences are read from and written to.
pub struct Access<'a> {
    pub store: &'a SettingsStore,
    pub profile: &'a Profile,
    pub log: &'a Log,
    pub watched_folders: &'a WatchedFolders,
    /// The path for unfinished torrents that the session uses now.
    pub download_path: Utf8PathBuf,
}

type Read = Box<dyn Fn(&Access) -> Value + Send + Sync>;
type Write = Box<dyn Fn(&Access, &Request, &Value) -> Result<(), ApiError> + Send + Sync>;

pub struct Preference {
    pub name: &'static str,
    /// `None` for a preference that is only written.
    read: Option<Read>,
    /// `None` for a preference that is only read.
    write: Option<Write>,
}

/// The answer to `app/preferences`.
pub fn read(access: &Access) -> Value {
    let read = |preference: &Preference| Some((preference.name.to_owned(), preference.read.as_ref()?(access)));
    PREFERENCES.iter().filter_map(read).collect::<Map<_, _>>().into()
}

/// Changes the settings that `request` names. Those before a refused one stay changed.
pub fn write(access: &Access, request: &Request) -> Result<(), ApiError> {
    for preference in PREFERENCES.iter() {
        if let (Some(write), Some(value)) = (&preference.write, request.get(preference.name)) {
            write(access, request, value)?;
        }
    }
    Ok(())
}

/// Settings that upstream writes even if they keep their value. It leaves any other out of the file
/// until the value is not the default.
const ALWAYS_WRITTEN: [&str; 12] = [
    "Application/FileLogger/Enabled",
    "Application/FileLogger/Path",
    "Application/FileLogger/Backup",
    "Application/FileLogger/MaxSizeBytes",
    "Application/FileLogger/DeleteOld",
    "Application/FileLogger/Age",
    "Application/FileLogger/AgeType",
    "BitTorrent/Session/StartPaused",
    "Core/AutoDeleteAddedTorrentFile",
    "RSS/AutoDownloader/DownloadRepacks",
    "RSS/AutoDownloader/SmartEpisodeFilter",
    "WebUI/AuthSubnetWhitelist",
];

fn change<T: Setting + PartialEq>(store: &SettingsStore, key: &str, old: &T, new: &T) {
    if new != old || ALWAYS_WRITTEN.contains(&key) {
        store.set(key, new);
    }
}

fn preference(
    name: &'static str,
    read: impl Fn(&Access) -> Value + Send + Sync + 'static,
    write: impl Fn(&Access, &Request, &Value) -> Result<(), ApiError> + Send + Sync + 'static,
) -> Preference {
    Preference { name, read: Some(Box::new(read)), write: Some(Box::new(write)) }
}

fn read_only(name: &'static str, read: impl Fn(&Access) -> Value + Send + Sync + 'static) -> Preference {
    Preference { name, read: Some(Box::new(read)), write: None }
}

/// A preference that is one setting. `load` gives its present value.
fn setting<T: Setting + PartialEq + 'static>(
    name: &'static str,
    key: &'static str,
    load: impl Fn(&SettingsStore) -> T + Copy + Send + Sync + 'static,
    show: impl Fn(T) -> Value + Send + Sync + 'static,
    parse: impl Fn(&Value) -> T + Send + Sync + 'static,
) -> Preference {
    preference(
        name,
        move |access| show(load(access.store)),
        move |access, _, value| {
            change(access.store, key, &load(access.store), &parse(value));
            Ok(())
        },
    )
}

/// Ignores values that `accepts` turns down.
fn only_if(accepts: fn(&Value) -> bool, inner: Preference) -> Preference {
    let write = inner.write.map(|write| -> Write {
        Box::new(move |access, request, value| if accepts(value) { write(access, request, value) } else { Ok(()) })
    });
    Preference { write, ..inner }
}

fn flag(name: &'static str, key: &'static str, default: bool) -> Preference {
    setting(name, key, move |store| store.get(key, default), Value::from, to_bool)
}

/// The setting says the opposite of the preference. `default` is that of the setting.
fn inverse(name: &'static str, key: &'static str, default: bool) -> Preference {
    setting(name, key, move |store| store.get(key, default), |stored| Value::from(!stored), |value| !to_bool(value))
}

fn int(name: &'static str, key: &'static str, default: i32) -> Preference {
    corrected(name, key, default, |number| number)
}

/// `correct` brings a value into its range, from the client and from the settings.
fn corrected(name: &'static str, key: &'static str, default: i32, correct: fn(i32) -> i32) -> Preference {
    let load = move |store: &SettingsStore| correct(store.get(key, default));
    setting(name, key, load, Value::from, move |value| correct(to_int(value)))
}

/// The range holds for reading only.
fn threads(name: &'static str, key: &'static str, default: i32) -> Preference {
    let show = |number: i32| Value::from(number.clamp(1, 1024));
    setting(name, key, move |store| store.get(key, default), show, to_int)
}

fn long(name: &'static str, key: &'static str, default: i64) -> Preference {
    setting(name, key, move |store| store.get(key, default), Value::from, to_long)
}

/// Bytes per second here, KiB per second in the settings.
fn rate(name: &'static str, key: &'static str, default: i32) -> Preference {
    let load = move |store: &SettingsStore| store.get(key, default).max(0).saturating_mul(1024);
    preference(
        name,
        move |access| load(access.store).into(),
        move |access, _, value| {
            let limit = to_int(value);
            if limit != load(access.store) {
                access.store.set(key, &if limit <= 0 { 0 } else { (limit / 1024).max(1) });
            }
            Ok(())
        },
    )
}

fn text(name: &'static str, key: &'static str, default: &'static str) -> Preference {
    setting(name, key, move |store| store.get(key, default.to_owned()), Value::from, to_text)
}

fn trimmed(name: &'static str, key: &'static str) -> Preference {
    setting(
        name,
        key,
        move |store| store.get(key, String::new()),
        Value::from,
        |value| to_text(value).trim().to_owned(),
    )
}

/// An empty text stands for the default.
fn text_or(name: &'static str, key: &'static str, default: &'static str) -> Preference {
    let show = move |stored: String| Value::from(if stored.is_empty() { default.to_owned() } else { stored });
    setting(name, key, move |store| store.get(key, default.to_owned()), show, to_text)
}

fn path(name: &'static str, key: &'static str, default: &'static str) -> Preference {
    let load = move |store: &SettingsStore| store.get(key, Utf8PathBuf::from(default));
    setting(name, key, load, |path| Value::from(path.into_string()), to_path)
}

/// An empty path stands for the default.
fn path_or(name: &'static str, key: &'static str, default: &'static str) -> Preference {
    let load = move |store: &SettingsStore| {
        let stored: Utf8PathBuf = store.get(key, Utf8PathBuf::new());
        if stored.as_str().is_empty() { default.into() } else { stored }
    };
    setting(name, key, load, |path| Value::from(path.into_string()), to_path)
}

fn lines(name: &'static str, key: &'static str, default: &'static [&'static str]) -> Preference {
    let load = move |store: &SettingsStore| store.get(key, default.iter().map(|&line| line.to_owned()).collect());
    setting(name, key, load, |lines: Vec<String>| Value::from(lines.join("\n")), to_lines)
}

/// What is not an address becomes empty.
fn address(name: &'static str, key: &'static str) -> Preference {
    let parse = |value: &Value| HostAddress::parse(to_text(value).trim()).map_or_else(String::new, |a| a.to_string());
    setting(name, key, move |store| store.get(key, String::new()), Value::from, parse)
}

fn stored_name(store: &SettingsStore, key: &str, names: &[&str], default: &str) -> String {
    let stored = store.get(key, String::new());
    if names.contains(&stored.as_str()) { stored } else { default.to_owned() }
}

/// One of `names`. An unknown name from a client becomes `fallback`.
fn named(
    name: &'static str,
    key: &'static str,
    names: &'static [&'static str],
    default: &'static str,
    fallback: &'static str,
) -> Preference {
    let parse = move |value: &Value| {
        let text = to_text(value);
        if names.contains(&text.as_str()) { text } else { fallback.to_owned() }
    };
    setting(name, key, move |store| stored_name(store, key, names, default), Value::from, parse)
}

/// The settings hold a name and clients see its number. The numbers count from `first`. An unknown one
/// is stored as an empty name, so the default comes back.
fn numbered_from(
    first: i32,
    name: &'static str,
    key: &'static str,
    names: &'static [&'static str],
    default: &'static str,
) -> Preference {
    let numbers = move || (first..).zip(names);
    let show =
        move |stored: String| Value::from(numbers().find(|(_, name)| **name == stored).map(|(number, _)| number));
    let parse = move |value: &Value| {
        let wanted = to_int(value);
        numbers().find(|(number, _)| *number == wanted).map_or_else(String::new, |(_, name)| (*name).to_owned())
    };
    setting(name, key, move |store| stored_name(store, key, names, default), show, parse)
}

fn numbered(
    name: &'static str,
    key: &'static str,
    names: &'static [&'static str],
    default: &'static str,
) -> Preference {
    numbered_from(0, name, key, names, default)
}

/// A limit and the switch that can only turn it off. Below zero there is no limit.
fn limit<T>(
    switch: &'static str,
    name: &'static str,
    key: &'static str,
    none: T,
    parse: fn(&Value) -> T,
) -> [Preference; 2]
where
    T: Setting + PartialOrd + Default + Copy + Into<Value> + Send + Sync + 'static,
{
    let correct = move |number: T| if number < T::default() { none } else { number };
    let load = move |access: &Access| correct(access.store.get(key, none));
    let is_off = move |request: &Request| request.get(switch).is_some_and(|value| !to_bool(value));
    [
        preference(
            switch,
            move |access| Value::from(load(access) >= T::default()),
            move |access, request, _| {
                if is_off(request) {
                    change(access.store, key, &load(access), &none);
                }
                Ok(())
            },
        ),
        preference(
            name,
            move |access| load(access).into(),
            move |access, request, value| {
                if !is_off(request) {
                    change(access.store, key, &load(access), &correct(parse(value)));
                }
                Ok(())
            },
        ),
    ]
}

/// A time of day in two preferences. It changes only if both are there.
fn time(names: [&'static str; 2], key: &'static str, default_hour: i32) -> [Preference; 2] {
    const MINUTE: i32 = 60_000;
    const HOUR: i32 = 60 * MINUTE;
    const NONE: i32 = -1;
    let load = move |access: &Access| match access.store.get(key, Stored::Invalid) {
        Stored::Variant(Variant::Time(time)) if (0..24 * HOUR).contains(&time) => time,
        Stored::Variant(Variant::Time(_)) => NONE,
        _ => default_hour * HOUR,
    };
    let write = move |access: &Access, request: &Request, _: &Value| {
        if let (Some(hour), Some(minute)) = (request.get(names[0]), request.get(names[1])) {
            let (hour, minute) = (to_int(hour), to_int(minute));
            let exists = (0..24).contains(&hour) && (0..60).contains(&minute);
            let time = if exists { hour * HOUR + minute * MINUTE } else { NONE };
            if time != load(access) {
                access.store.set(key, &Stored::Variant(Variant::Time(time)));
            }
        }
        Ok(())
    };
    let part = move |unit: i32, size: i32| {
        move |access: &Access| match load(access) {
            NONE => Value::from(NONE),
            time => Value::from(time / unit % size),
        }
    };
    [preference(names[0], part(HOUR, 24), write), preference(names[1], part(MINUTE, 60), write)]
}

/// Upstream writes all of it when a part changes.
#[derive(Clone, PartialEq)]
struct Proxy {
    kind: String,
    ip: String,
    port: u16,
    auth: bool,
    username: String,
    password: String,
    looks_up_names: bool,
}

const PROXY_KINDS: &[&str] = &["None", "HTTP", "SOCKS5", "SOCKS4"];

impl Proxy {
    fn load(store: &SettingsStore) -> Self {
        let text = |key| store.get(key, String::new());
        let kind = stored_name(store, "Network/Proxy/Type", PROXY_KINDS, "None");
        let ip = if kind == "None" { "" } else { "0.0.0.0" };
        Self {
            ip: store.get("Network/Proxy/IP", ip.to_owned()),
            kind,
            port: store.get("Network/Proxy/Port", 8080),
            auth: store.get("Network/Proxy/AuthEnabled", false),
            username: text("Network/Proxy/Username"),
            password: text("Network/Proxy/Password"),
            looks_up_names: store.get("Network/Proxy/HostnameLookupEnabled", true),
        }
    }

    fn save(&self, store: &SettingsStore) {
        store.set("Network/Proxy/Type", &self.kind);
        store.set("Network/Proxy/IP", &self.ip);
        store.set("Network/Proxy/Port", &Stored::Variant(Variant::UShort(self.port)));
        store.set("Network/Proxy/AuthEnabled", &self.auth);
        store.set("Network/Proxy/Username", &self.username);
        store.set("Network/Proxy/Password", &self.password);
        store.set("Network/Proxy/HostnameLookupEnabled", &self.looks_up_names);
    }
}

fn proxy(name: &'static str, show: fn(Proxy) -> Value, set: fn(&mut Proxy, &Value)) -> Preference {
    preference(
        name,
        move |access| show(Proxy::load(access.store)),
        move |access, _, value| {
            let old = Proxy::load(access.store);
            let mut new = old.clone();
            set(&mut new, value);
            if new != old {
                new.save(access.store);
            }
            Ok(())
        },
    )
}

fn proxies() -> [Preference; 7] {
    [
        proxy(
            "proxy_type",
            |proxy| proxy.kind.into(),
            |proxy, value| {
                let kind = to_text(value);
                proxy.kind = if PROXY_KINDS.contains(&kind.as_str()) { kind } else { "None".to_owned() };
            },
        ),
        proxy("proxy_ip", |proxy| proxy.ip.into(), |proxy, value| proxy.ip = to_text(value)),
        proxy("proxy_port", |proxy| proxy.port.into(), |proxy, value| proxy.port = to_port(value)),
        proxy("proxy_auth_enabled", |proxy| proxy.auth.into(), |proxy, value| proxy.auth = to_bool(value)),
        proxy("proxy_username", |proxy| proxy.username.into(), |proxy, value| proxy.username = to_text(value)),
        proxy("proxy_password", |proxy| proxy.password.into(), |proxy, value| proxy.password = to_text(value)),
        proxy(
            "proxy_hostname_lookup",
            |proxy| proxy.looks_up_names.into(),
            |proxy, value| proxy.looks_up_names = to_bool(value),
        ),
    ]
}

fn locale() -> Preference {
    const KEY: &str = "Preferences/General/Locale";
    let load = |store: &SettingsStore| {
        let stored = store.get(KEY, String::new());
        if stored.is_empty() { system_locale() } else { stored }
    };
    setting("locale", KEY, load, Value::from, to_text)
}

/// KiB here, bytes in the settings.
fn log_size() -> Preference {
    const KEY: &str = "Application/FileLogger/MaxSizeBytes";
    let correct = |size: i32| size.clamp(1024, 1000 * 1024 * 1024);
    let load = move |store: &SettingsStore| correct(store.get(KEY, 65 * 1024));
    let parse = move |value: &Value| correct(to_int(value).wrapping_mul(1024));
    setting("file_log_max_size", KEY, load, |size| Value::from(size / 1024), parse)
}

const SAVE_PATH: &str = "BitTorrent/Session/DefaultSavePath";

pub fn save_path(access: &Access) -> Utf8PathBuf {
    access.store.get(SAVE_PATH, access.profile.directories.downloads.clone())
}

/// A relative path is below the default one.
fn save_path_preference() -> Preference {
    preference(
        "save_path",
        |access| save_path(access).into_string().into(),
        |access, _, value| {
            let new = access.profile.directories.downloads.join(to_text(value));
            change(access.store, SAVE_PATH, &save_path(access), &clean_path(new.as_str()));
            Ok(())
        },
    )
}

fn download_path() -> Preference {
    preference(
        "temp_path",
        |access| access.download_path.as_str().into(),
        |access, _, value| {
            let new = clean_path(save_path(access).join("temp").join(to_text(value)).as_str());
            change(access.store, "BitTorrent/Session/TempPath", &access.download_path, &new);
            Ok(())
        },
    )
}

fn ports() -> [Preference; 2] {
    const KEY: &str = "BitTorrent/Session/Port";
    let load = |access: &Access| access.store.get(KEY, -1);
    let is_random = |request: &Request| request.get("random_port").is_some_and(to_bool);
    [
        preference(
            "random_port",
            move |access| Value::from(load(access) == 0),
            move |access, request, _| {
                if is_random(request) {
                    change(access.store, KEY, &load(access), &0);
                }
                Ok(())
            },
        ),
        preference(
            "listen_port",
            move |access| load(access).into(),
            move |access, request, value| {
                if !is_random(request) {
                    change(access.store, KEY, &load(access), &to_int(value));
                }
                Ok(())
            },
        ),
    ]
}

/// The session puts the list in order and drops what is not an address.
fn banned() -> Preference {
    const KEY: &str = "State/BannedIPs";
    let parse = |value: &Value| to_lines(value).into_iter().filter(|line| !line.is_empty()).collect::<Vec<_>>();
    setting("banned_IPs", KEY, |store| store.get(KEY, Vec::new()), |list| Value::from(list.join("\n")), parse)
}

/// An unknown number means "stop".
fn share_limit_action() -> Preference {
    const KEY: &str = "BitTorrent/Session/ShareLimitAction";
    const NAMES: [&str; 4] = ["Stop", "Remove", "EnableSuperSeeding", "RemoveWithContent"];
    let show = |action: String| Value::from(NAMES.iter().position(|name| *name == action));
    let parse = |value: &Value| {
        let index = usize::try_from(to_int(value)).unwrap_or(0);
        NAMES.get(index).unwrap_or(&NAMES[0]).to_string()
    };
    setting("max_ratio_act", KEY, |store| stored_name(store, KEY, &NAMES, NAMES[0]), show, parse)
}

fn disk_io_type() -> Preference {
    const NAMES: &[&str] = &["Default", "MMap", "Posix", "SimplePreadPwrite", "PreadPwrite"];
    let names = if libtorrent() >= [2, 1, 0] { NAMES } else { &NAMES[..4] };
    numbered("disk_io_type", "BitTorrent/Session/DiskIOType", names, "Default")
}

fn trackers_from_url() -> Preference {
    read_only("add_trackers_url_list", |access| {
        let has_url = !access.store.get("BitTorrent/Session/AdditionalTrackersURL", String::new()).is_empty();
        let is_enabled = has_url && access.store.get("BitTorrent/Session/AddTrackersFromURLEnabled", false);
        let file = access.profile.directories.data.join("additional_trackers_from_url.txt");
        let list = is_enabled.then(|| fs::read(file).ok()).flatten().unwrap_or_default();
        String::from_utf8_lossy(&list).into()
    })
}

fn web_username() -> Preference {
    const KEY: &str = "WebUI/Username";
    preference(
        "web_ui_username",
        |access| access.store.get(KEY, "admin".to_owned()).into(),
        |access, _, value| {
            let name = to_text(value);
            if name.encode_utf16().count() < 3 {
                return Err(ApiError::BadParams("WebUI username must be at least 3 characters long".to_owned()));
            }
            if name.contains(':') {
                return Err(ApiError::BadParams("WebUI username cannot contain a colon".to_owned()));
            }
            change(access.store, KEY, &access.store.get(KEY, "admin".to_owned()), &name);
            Ok(())
        },
    )
}

fn web_password() -> Preference {
    let write = |access: &Access, _: &Request, value: &Value| {
        let password = to_text(value);
        if password.encode_utf16().count() < 6 {
            return Err(ApiError::BadParams("WebUI password must be at least 6 characters long".to_owned()));
        }
        access.store.set("WebUI/Password_PBKDF2", &hash_password(&password));
        Ok(())
    };
    Preference { name: "web_ui_password", read: None, write: Some(Box::new(write)) }
}

fn web_address() -> Preference {
    const KEY: &str = "WebUI/Address";
    let load = |store: &SettingsStore| store.get(KEY, "*".to_owned()).trim().to_owned();
    setting("web_ui_address", KEY, load, Value::from, |value| to_text(value).trim().to_owned())
}

/// The settings keep each entry as it was written, and clients see it in its normal form.
fn trusted_subnets() -> Preference {
    const KEY: &str = "WebUI/AuthSubnetWhitelist";
    let show = |subnets: Vec<String>| {
        let normal: Vec<_> = subnets.iter().filter_map(|subnet| normal_subnet(subnet.trim())).collect();
        Value::from(normal.join("\n"))
    };
    let parse = |value: &Value| {
        let text = to_text(value);
        let entries = text.split(['\n', ',']).filter(|entry| normal_subnet(entry.trim()).is_some());
        entries.map(str::to_owned).collect::<Vec<_>>()
    };
    setting("bypass_auth_subnet_whitelist", KEY, |store| store.get(KEY, Vec::new()), show, parse)
}

/// The name follows the interface, unless that does not exist.
fn network_interface() -> Preference {
    const KEY: &str = "BitTorrent/Session/Interface";
    const NAME_KEY: &str = "BitTorrent/Session/InterfaceName";
    preference(
        "current_network_interface",
        |access| access.store.get(KEY, String::new()).into(),
        |access, _, value| {
            let new = to_text(value);
            change(access.store, KEY, &access.store.get(KEY, String::new()), &new);
            if new.is_empty() || network::interfaces().iter().any(|interface| interface.name == new) {
                change(access.store, NAME_KEY, &access.store.get(NAME_KEY, String::new()), &new);
            }
            Ok(())
        },
    )
}

fn scan_folders() -> Preference {
    preference(
        "scan_dirs",
        |access| watched::read(access.watched_folders),
        |access, _, value| {
            watched::write(access.watched_folders, value);
            Ok(())
        },
    )
}

/// The version of libtorrent, for the defaults that upstream raised with it.
fn libtorrent() -> [u32; 3] {
    let mut parts = [0; 3];
    for (part, text) in parts.iter_mut().zip(mr_engine::versions().libtorrent.split('.')) {
        *part = text.parse().unwrap_or(0);
    }
    parts
}

/// "No limit" is -1, and anything below 1 counts as that.
fn connections(number: i32) -> i32 {
    if number > 0 { number } else { -1 }
}

/// The key of a session setting.
macro_rules! session {
    ($name:literal) => {
        concat!("BitTorrent/Session/", $name)
    };
}

/// In the order in which upstream takes over changes.
#[rustfmt::skip]
pub static PREFERENCES: LazyLock<Vec<Preference>> = LazyLock::new(|| {
    let mut all = Vec::new();
    all.extend([
        locale(),
        flag("status_bar_external_ip", "Preferences/General/StatusbarExternalIPDisplayed", false),
        flag("performance_warning", session!("PerformanceWarning"), false),
        flag("confirm_torrent_deletion", "Preferences/Advanced/confirmTorrentDeletion", true),
        flag("store_search_jobs", "Search/StoreSearchJobs", false),
        flag("store_search_job_results", "Search/StoreSearchJobResults", false),
        flag("file_log_enabled", "Application/FileLogger/Enabled", true),
        path("file_log_path", "Application/FileLogger/Path", "logs"),
        flag("file_log_backup_enabled", "Application/FileLogger/Backup", true),
        log_size(),
        flag("file_log_delete_old", "Application/FileLogger/DeleteOld", true),
        corrected("file_log_age", "Application/FileLogger/Age", 1, |age| age.clamp(1, 365)),
        corrected("file_log_age_type", "Application/FileLogger/AgeType", 1, |unit| if (0..3).contains(&unit) { unit } else { 1 }),
        flag("delete_torrent_content_files", "Preferences/General/DeleteTorrentsFilesAsDefault", false),

        named("torrent_content_layout", session!("TorrentContentLayout"), &["Original", "Subfolder", "NoSubfolder"], "Original", "Original"),
        flag("add_to_top_of_queue", session!("AddTorrentToTopOfQueue"), false),
        flag("add_stopped_enabled", session!("AddTorrentStopped"), false),
        named("torrent_stop_condition", session!("TorrentStopCondition"), &["None", "MetadataReceived", "FilesChecked"], "None", "None"),
        flag("merge_trackers", "BitTorrent/MergeTrackersEnabled", false),
        numbered("auto_delete_mode", "Core/AutoDeleteAddedTorrentFile", &["Never", "IfAdded", "Always"], "Never"),
        flag("preallocate_all", session!("Preallocation"), false),
        flag("incomplete_files_ext", session!("AddExtensionToIncompleteFiles"), false),
        flag("use_unwanted_folder", session!("UseUnwantedFolder"), false),
        inverse("auto_tmm_enabled", session!("DisableAutoTMMByDefault"), true),
        inverse("torrent_changed_tmm_enabled", session!("DisableAutoTMMTriggers/CategoryChanged"), false),
        inverse("save_path_changed_tmm_enabled", session!("DisableAutoTMMTriggers/DefaultSavePathChanged"), true),
        inverse("category_changed_tmm_enabled", session!("DisableAutoTMMTriggers/CategorySavePathChanged"), true),
        save_path_preference(),
        flag("temp_path_enabled", session!("TempPathEnabled"), false),
        download_path(),
        flag("use_category_paths_in_manual_mode", session!("UseCategoryPathsInManualMode"), false),
        flag("torrent_files_backup_enabled", session!("TorrentBackupEnabled"), false),
        path_or("torrent_files_backup_dir", session!("TorrentBackupDirectory"), "backup"),
        flag("torrent_files_finished_backup_dir_enabled", session!("FinishedTorrentBackupDirectoryEnabled"), false),
        path_or("torrent_files_finished_backup_dir", session!("FinishedTorrentBackupDirectory"), "backup"),
        flag("remove_torrent_file_backup", session!("RemoveTorrentFileBackup"), false),
        scan_folders(),
        flag("excluded_file_names_enabled", "BitTorrent/ExcludedFileNamesEnabled", false),
        lines("excluded_file_names", session!("ExcludedFileNames"), &[]),

        flag("mail_notification_enabled", "Preferences/MailNotification/enabled", false),
        text("mail_notification_sender", "Preferences/MailNotification/sender", ""),
        text("mail_notification_email", "Preferences/MailNotification/email", ""),
        text("mail_notification_smtp", "Preferences/MailNotification/smtp_server", ""),
        named("mail_notification_encryption_type", "Preferences/MailNotification/SMTPEncryptionType", &["None", "STARTTLS", "SMTPS"], "SMTPS", "SMTPS"),
        flag("mail_notification_auth_enabled", "Preferences/MailNotification/req_auth", false),
        text("mail_notification_username", "Preferences/MailNotification/username", ""),
        text("mail_notification_password", "Preferences/MailNotification/password", ""),
        flag("autorun_on_torrent_added_enabled", "AutoRun/OnTorrentAdded/Enabled", false),
        trimmed("autorun_on_torrent_added_program", "AutoRun/OnTorrentAdded/Program"),
        flag("autorun_enabled", "AutoRun/enabled", false),
        trimmed("autorun_program", "AutoRun/program"),
    ]);
    all.extend(ports());
    all.extend([
        flag("ssl_enabled", session!("SSL/Enabled"), false),
        int("ssl_listen_port", session!("SSL/Port"), -1),
        flag("upnp", "Network/PortForwardingEnabled", true),
        corrected("max_connec", session!("MaxConnections"), 500, connections),
        corrected("max_connec_per_torrent", session!("MaxConnectionsPerTorrent"), 100, connections),
        corrected("max_uploads", session!("MaxUploads"), 20, connections),
        corrected("max_uploads_per_torrent", session!("MaxUploadsPerTorrent"), 4, connections),

        flag("i2p_enabled", session!("I2P/Enabled"), false),
        text("i2p_address", session!("I2P/Address"), "127.0.0.1"),
        int("i2p_port", session!("I2P/Port"), 7656),
        flag("i2p_mixed_mode", session!("I2P/MixedMode"), false),
        flag("i2p_pex_enabled", session!("I2P/PeXEnabled"), true),
        corrected("i2p_inbound_quantity", session!("I2P/InboundQuantity"), 3, |number| number.clamp(1, 16)),
        corrected("i2p_outbound_quantity", session!("I2P/OutboundQuantity"), 3, |number| number.clamp(1, 16)),
        corrected("i2p_inbound_length", session!("I2P/InboundLength"), 3, |number| number.clamp(0, 7)),
        corrected("i2p_outbound_length", session!("I2P/OutboundLength"), 3, |number| number.clamp(0, 7)),
        corrected("i2p_inbound_length_variance", session!("I2P/InboundLengthVariance"), 0, |number| number.clamp(-7, 7)),
        corrected("i2p_outbound_length_variance", session!("I2P/OutboundLengthVariance"), 0, |number| number.clamp(-7, 7)),
    ]);
    all.extend(proxies());
    all.extend([
        flag("proxy_bittorrent", "Network/Proxy/Profiles/BitTorrent", false),
        flag("proxy_peer_connections", session!("ProxyPeerConnections"), false),
        flag("proxy_rss", "Network/Proxy/Profiles/RSS", false),
        flag("proxy_misc", "Network/Proxy/Profiles/Misc", false),

        flag("ip_filter_enabled", session!("IPFilteringEnabled"), false),
        path("ip_filter_path", session!("IPFilter"), ""),
        flag("ip_filter_trackers", session!("TrackerFilteringEnabled"), false),
        banned(),

        rate("dl_limit", session!("GlobalDLSpeedLimit"), 0),
        rate("up_limit", session!("GlobalUPSpeedLimit"), 0),
        rate("alt_dl_limit", session!("AlternativeGlobalDLSpeedLimit"), 10),
        rate("alt_up_limit", session!("AlternativeGlobalUPSpeedLimit"), 10),
        only_if(|value| (0..3).contains(&to_int(value)), numbered("bittorrent_protocol", session!("BTProtocol"), &["Both", "TCP", "UTP"], "Both")),
        flag("limit_utp_rate", session!("uTPRateLimited"), true),
        flag("limit_tcp_overhead", session!("IncludeOverheadInLimits"), false),
        inverse("limit_lan_peers", session!("IgnoreLimitsOnLAN"), false),
        flag("scheduler_enabled", session!("BandwidthSchedulerEnabled"), false),
    ]);
    all.extend(time(["schedule_from_hour", "schedule_from_min"], "Preferences/Scheduler/start_time", 8));
    all.extend(time(["schedule_to_hour", "schedule_to_min"], "Preferences/Scheduler/end_time", 20));
    all.extend([
        numbered("scheduler_days", "Preferences/Scheduler/days", &["EveryDay", "Weekday", "Weekend", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"], "EveryDay"),

        flag("dht", session!("DHTEnabled"), true),
        flag("pex", session!("PeXEnabled"), true),
        flag("lsd", session!("LSDEnabled"), true),
        int("encryption", session!("Encryption"), 0),
        flag("anonymous_mode", session!("AnonymousModeEnabled"), false),
        int("max_active_checking_torrents", session!("MaxActiveCheckingTorrents"), 1),
        flag("queueing_enabled", session!("QueueingSystemEnabled"), false),
        corrected("max_active_downloads", session!("MaxActiveDownloads"), 3, |number| number.max(-1)),
        corrected("max_active_torrents", session!("MaxActiveTorrents"), 5, |number| number.max(-1)),
        corrected("max_active_uploads", session!("MaxActiveUploads"), 3, |number| number.max(-1)),
        flag("dont_count_slow_torrents", session!("IgnoreSlowTorrentsForQueueing"), false),
        int("slow_torrent_dl_rate_threshold", session!("SlowTorrentsDownloadRate"), 2),
        int("slow_torrent_ul_rate_threshold", session!("SlowTorrentsUploadRate"), 2),
        int("slow_torrent_inactive_timer", session!("SlowTorrentsInactivityTimer"), 60),
    ]);
    all.extend(limit("max_ratio_enabled", "max_ratio", session!("GlobalMaxRatio"), -1.0, to_double));
    all.extend(limit("max_seeding_time_enabled", "max_seeding_time", session!("GlobalMaxSeedingMinutes"), -1, to_int));
    all.extend(limit("max_inactive_seeding_time_enabled", "max_inactive_seeding_time", session!("GlobalMaxInactiveSeedingMinutes"), -1, to_int));
    all.extend([
        named("share_limits_mode", session!("ShareLimitsMode"), &["MatchAny", "MatchAll"], "MatchAny", "MatchAny"),
        share_limit_action(),
        flag("add_trackers_enabled", session!("AddTrackersEnabled"), false),
        text("add_trackers", session!("AdditionalTrackers"), ""),
        flag("add_trackers_from_url_enabled", session!("AddTrackersFromURLEnabled"), false),
        trimmed("add_trackers_url", session!("AdditionalTrackersURL")),
        trackers_from_url(),

        text("web_ui_domain_list", "WebUI/ServerDomains", "*"),
        web_address(),
        setting("web_ui_port", "WebUI/Port", |store| store.get("WebUI/Port", 8080), |port: u16| Value::from(port), to_port),
        flag("web_ui_upnp", "WebUI/UseUPnP", false),
        flag("use_https", "WebUI/HTTPS/Enabled", false),
        path("web_ui_https_cert_path", "WebUI/HTTPS/CertificatePath", ""),
        path("web_ui_https_key_path", "WebUI/HTTPS/KeyPath", ""),
        web_username(),
        web_password(),
        inverse("bypass_local_auth", "WebUI/LocalHostAuth", true),
        flag("bypass_auth_subnet_whitelist_enabled", "WebUI/AuthSubnetWhitelistEnabled", false),
        trusted_subnets(),
        int("web_ui_max_auth_fail_count", "WebUI/MaxAuthenticationFailCount", 5),
        int("web_ui_ban_duration", "WebUI/BanDuration", 3600),
        int("web_ui_session_timeout", "WebUI/SessionTimeout", 3600),
        int("web_ui_sessions_count_limit", "WebUI/SessionsCountLimit", 15),
        read_only("web_ui_api_key", |access| access.store.get(API_KEY, String::new()).into()),
        flag("alternative_webui_enabled", "WebUI/AlternativeUIEnabled", false),
        path("alternative_webui_path", "WebUI/RootFolder", ""),
        flag("web_ui_clickjacking_protection_enabled", "WebUI/ClickjackingProtection", true),
        flag("web_ui_csrf_protection_enabled", "WebUI/CSRFProtection", true),
        flag("web_ui_secure_cookie_enabled", "WebUI/SecureCookie", true),
        flag("web_ui_host_header_validation_enabled", "WebUI/HostHeaderValidation", true),
        flag("web_ui_use_custom_http_headers_enabled", "WebUI/CustomHTTPHeadersEnabled", false),
        text("web_ui_custom_http_headers", "WebUI/CustomHTTPHeaders", ""),
        flag("web_ui_reverse_proxy_enabled", "WebUI/ReverseProxySupportEnabled", false),
        text("web_ui_reverse_proxies_list", "WebUI/TrustedReverseProxiesList", ""),
        flag("dyndns_enabled", "Preferences/DynDNS/Enabled", false),
        numbered_from(-1, "dyndns_service", "Preferences/DynDNS/Service", &["None", "DynDNS", "NoIP"], "DynDNS"),
        text("dyndns_username", "Preferences/DynDNS/Username", ""),
        text("dyndns_password", "Preferences/DynDNS/Password", ""),
        text("dyndns_domain", "Preferences/DynDNS/DomainName", "changeme.dyndns.org"),

        int("rss_refresh_interval", "RSS/Session/RefreshInterval", 30),
        long("rss_fetch_delay", "RSS/Session/FetchDelay", 2),
        corrected("rss_max_articles_per_feed", "RSS/Session/MaxArticlesPerFeed", 50, |number| number.max(0)),
        flag("rss_processing_enabled", "RSS/Session/EnableProcessing", false),
        flag("rss_auto_downloading_enabled", "RSS/AutoDownloader/EnableProcessing", false),
        flag("rss_download_repack_proper_episodes", "RSS/AutoDownloader/DownloadRepacks", true),
        lines("rss_smart_episode_filters", "RSS/AutoDownloader/SmartEpisodeFilter", &[
            r"s(\d+)e(\d+)", r"(\d+)x(\d+)", r"(\d{4}[.\-]\d{1,2}[.\-]\d{1,2})", r"(\d{1,2}[.\-]\d{1,2}[.\-]\d{4})",
        ]),

        named("resume_data_storage_type", session!("ResumeDataStorageType"), &["Legacy", "SQLite"], "Legacy", "Legacy"),
        named("torrent_content_remove_option", session!("TorrentContentRemoveOption"), &["Delete", "MoveToTrash"], "Delete", "MoveToTrash"),
        int("memory_working_set_limit", "Application/MemoryWorkingSetLimit", 512),
        network_interface(),
        read_only("current_interface_name", |access| access.store.get(session!("InterfaceName"), String::new()).into()),
        address("current_interface_address", session!("InterfaceAddress")),
        int("save_resume_data_interval", session!("SaveResumeDataInterval"), 60),
        int("save_statistics_interval", session!("SaveStatisticsInterval"), 15),
        // Upstream stores a wide number and reads a narrow one.
        setting("torrent_file_size_limit", "BitTorrent/TorrentFileSizeLimit", |store| store.get("BitTorrent/TorrentFileSizeLimit", 100 * 1024 * 1024), |size| Value::from(wrapping_int(size)), to_long),
        flag("confirm_torrent_recheck", "Preferences/Advanced/confirmTorrentRecheck", true),
        flag("recheck_completed_torrents", "Preferences/Advanced/RecheckOnCompletion", false),
        text("app_instance_name", "Application/InstanceName", ""),
        int("refresh_interval", session!("RefreshInterval"), 1500),
        flag("resolve_peer_host_names", "Preferences/Connection/ResolvePeerHostNames", false),
        flag("resolve_peer_countries", "Preferences/Connection/ResolvePeerCountries", false),
        flag("confirm_remove_all_tags", "Preferences/Advanced/confirmRemoveAllTags", true),
        flag("confirm_remove_tracker_from_all_torrents", "GUI/ConfirmActions/RemoveTrackerFromAllTorrents", true),
        flag("reannounce_when_address_changed", session!("ReannounceWhenAddressChanged"), false),
        int("embedded_tracker_port", "Preferences/Advanced/trackerPort", 9000),
        flag("embedded_tracker_port_forwarding", "Preferences/Advanced/trackerPortForwarding", false),
        flag("enable_embedded_tracker", "BitTorrent/TrackerEnabled", false),
        flag("mark_of_the_web", "Preferences/Advanced/markOfTheWeb", true),
        flag("ignore_ssl_errors", "Preferences/Advanced/IgnoreSSLErrors", false),
        path("python_executable_path", "Preferences/Search/pythonExecutablePath", ""),
        flag("start_paused", session!("StartPaused"), false),
        only_if(|value| try_int(value).is_some_and(|seconds| seconds >= -1), int("shutdown_timeout", session!("ShutdownTimeout"), -1)),

        int("bdecode_depth_limit", "BitTorrent/BdecodeDepthLimit", 100),
        int("bdecode_token_limit", "BitTorrent/BdecodeTokenLimit", 10_000_000),
        threads("async_io_threads", session!("AsyncIOThreadsCount"), 10),
        threads("hashing_threads", session!("HashingThreadsCount"), 1),
        int("file_pool_size", session!("FilePoolSize"), 100),
        corrected("checking_memory_use", session!("CheckingMemUsageSize"), 32, |size| size.max(1)),
        corrected("disk_cache", session!("DiskCacheSize"), -1, |size| size.min(33_554_431)),
        int("disk_cache_ttl", session!("DiskCacheTTL"), 60),
        long("disk_queue_size", session!("DiskQueueSize"), if libtorrent() >= [2, 1, 0] { 100 * 1024 * 1024 } else { 1024 * 1024 }),
        disk_io_type(),
        numbered("disk_io_read_mode", session!("DiskIOReadMode"), &["DisableOSCache", "EnableOSCache"], "EnableOSCache"),
        numbered("disk_io_write_mode", session!("DiskIOWriteMode"), &["DisableOSCache", "EnableOSCache", "WriteThrough"], "EnableOSCache"),
        flag("enable_coalesce_read_write", session!("CoalesceReadWrite"), false),
        flag("enable_piece_extent_affinity", session!("PieceExtentAffinity"), false),
        flag("enable_upload_suggestions", session!("SuggestMode"), false),
        int("send_buffer_watermark", session!("SendBufferWatermark"), 500),
        int("send_buffer_low_watermark", session!("SendBufferLowWatermark"), 10),
        int("send_buffer_watermark_factor", session!("SendBufferWatermarkFactor"), 50),
        int("connection_speed", session!("ConnectionSpeed"), 30),
        flag("seeding_outgoing_connections", session!("SeedingOutgoingConnectionsEnabled"), true),
        int("socket_send_buffer_size", session!("SocketSendBufferSize"), 0),
        int("socket_receive_buffer_size", session!("SocketReceiveBufferSize"), 0),
        int("socket_backlog_size", session!("SocketBacklogSize"), 30),
        int("outgoing_ports_min", session!("OutgoingPortsMin"), 0),
        int("outgoing_ports_max", session!("OutgoingPortsMax"), 0),
        int("upnp_lease_duration", session!("UPnPLeaseDuration"), 0),
        int("peer_tos", session!("PeerToS"), 1),
        numbered("utp_tcp_mixed_mode", session!("uTPMixedMode"), &["TCP", "Proportional"], "TCP"),
        int("hostname_cache_ttl", session!("HostnameCacheTTL"), 1200),
        flag("idn_support_enabled", session!("IDNSupportEnabled"), false),
        flag("enable_multi_connections_from_same_ip", session!("MultiConnectionsPerIp"), false),
        flag("enable_multi_connections_from_same_peer_id", session!("MultiConnectionsPerPeerID"), false),
        flag("validate_https_tracker_certificate", session!("ValidateHTTPSTrackerCertificate"), true),
        flag("ssrf_mitigation", session!("SSRFMitigation"), true),
        flag("block_peers_on_privileged_ports", session!("BlockPeersOnPrivilegedPorts"), false),
        numbered("upload_slots_behavior", session!("ChokingAlgorithm"), &["FixedSlots", "RateBased"], "FixedSlots"),
        numbered("upload_choking_algorithm", session!("SeedChokingAlgorithm"), &["RoundRobin", "FastestUpload", "AntiLeech"], "FastestUpload"),
        flag("announce_to_all_trackers", session!("AnnounceToAllTrackers"), false),
        flag("announce_to_all_tiers", session!("AnnounceToAllTiers"), true),
        address("announce_ip", session!("AnnounceIP")),
        int("announce_port", session!("AnnouncePort"), 0),
        int("max_concurrent_http_announces", session!("MaxConcurrentHTTPAnnounces"), 50),
        int("stop_tracker_timeout", session!("StopTrackerTimeout"), 2),
        int("peer_turnover", session!("PeerTurnover"), 4),
        int("peer_turnover_cutoff", session!("PeerTurnoverCutOff"), 90),
        int("peer_turnover_interval", session!("PeerTurnoverInterval"), 300),
        int("request_queue_size", session!("RequestQueueSize"), if libtorrent() >= [2, 1, 3] { 1500 } else { 500 }),
        int("max_outstanding_block_requests", session!("MaxOutstandingBlockRequests"), 2000),
        text_or("dht_bootstrap_nodes", session!("DHTBootstrapNodes"), "dht.libtorrent.org:25401, dht.transmissionbt.com:6881, router.bt.ouinet.work:6881"),
        text("webtorrent_stun_server", session!("WebTorrentSTUNServer"), "stun.l.google.com:19302"),
    ]);
    all
});

pub const API_KEY: &str = "WebUI/APIKey";
