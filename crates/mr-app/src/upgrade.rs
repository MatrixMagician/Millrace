//! Brings settings from an older version up to date. Ported from upstream's `upgrade.cpp`, so that an
//! imported profile may come from any version that 5.3.1 itself can read.

use std::fs::OpenOptions;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;

use mr_config::{SettingsStore, Utf8Path, Utf8PathBuf, Value};
use mr_core::LogKind;

/// The settings version that upstream 5.3.1 writes.
pub const VERSION: i32 = 12;
pub const VERSION_KEY: &str = "Meta/MigrationVersion";

/// What happened, for the log. The log itself needs the finished settings.
type Notes = Vec<(LogKind, String)>;

pub fn upgrade(settings: &SettingsStore, config: &Utf8Path) -> Notes {
    let mut notes = Vec::new();
    // Queueing was on by default once. Existing profiles keep it.
    let queueing = !settings.is_empty();
    let version = if queueing { settings.get(VERSION_KEY, 0) } else { VERSION };
    if version < 1 {
        export_web_ui_files(settings, config, &mut notes);
        content_layout(settings);
        random_port(settings);
        const DAYS: [&str; 10] = [
            "EveryDay",
            "Weekday",
            "Weekend",
            "Monday",
            "Tuesday",
            "Wednesday",
            "Thursday",
            "Friday",
            "Saturday",
            "Sunday",
        ];
        name_number(settings, "Preferences/Scheduler/days", 0, &DAYS, &mut notes);
        name_number(settings, "Preferences/DynDNS/Service", -1, &["None", "DynDNS", "NoIP"], &mut notes);
        let styles = ["Normal", "MonoDark", "MonoLight"];
        name_number(settings, "Preferences/Advanced/TrayIconStyle", 0, &styles, &mut notes);
    }
    if version < 2 {
        for (old, new) in SESSION_KEYS {
            if settings.contains(old) {
                settings.set(new, &settings.get(old, Value::Invalid));
            }
        }
    }
    if version < 3 {
        let types = ["None", "HTTP", "SOCKS5", "HTTP_PW", "SOCKS5_PW", "SOCKS4"];
        name_number(settings, "Network/Proxy/Type", 0, &types, &mut notes);
    }
    if version < 5 {
        window_state(settings);
        const LOCALE: &str = "Preferences/General/Locale";
        if settings.get(LOCALE, String::new()).eq_ignore_ascii_case("zh") {
            settings.set(LOCALE, &"zh_CN".to_owned());
        }
    }
    if version < 6 {
        proxy(settings);
    }
    if version < 7 {
        share_limit_action(settings, &mut notes);
    }
    if version < 8 {
        move_flag(settings, "BitTorrent/Session/AddTorrentPaused", "BitTorrent/Session/AddTorrentStopped");
    }
    if version < 9 {
        for (old, _) in SESSION_KEYS {
            settings.remove(old);
        }
    }
    if version < 10 {
        tray_icon_style(settings);
        smtp_encryption(settings);
        const COUNTRIES: &str = "Preferences/Connection/ResolvePeerCountries";
        if !settings.contains(COUNTRIES) {
            settings.set(COUNTRIES, &true);
        }
    }
    if version < 11 {
        backup_directories(settings);
        for (old, new) in WEBUI_KEYS {
            if settings.contains(old) {
                settings.set(new, &settings.get(old, Value::Invalid));
                settings.remove(old);
            }
        }
    }
    if version < 12 {
        move_flag(settings, "Search/StoreOpenedSearchTabs", "Search/StoreSearchJobs");
        move_flag(settings, "Search/StoreOpenedSearchTabResults", "Search/StoreSearchJobResults");
    }
    settings.set(VERSION_KEY, &VERSION);
    const QUEUEING: &str = "BitTorrent/Session/QueueingSystemEnabled";
    if !settings.contains(QUEUEING) {
        settings.set(QUEUEING, &queueing);
    }
    notes
}

fn set_text(settings: &SettingsStore, key: &str, text: &str) {
    settings.set(key, &text.to_owned());
}

fn move_flag(settings: &SettingsStore, old: &str, new: &str) {
    if settings.contains(old) {
        settings.set(new, &settings.get(old, false));
        settings.remove(old);
    }
}

fn invalid(key: &str, value: i32) -> (LogKind, String) {
    let text = format!(
        "Invalid value found in configuration file, reverting it to default. Key: \"{key}\". Invalid value: \"{value}\"."
    );
    (LogKind::Warning, text)
}

/// Replaces a number by the name it stands for. `names` starts at `first`.
fn name_number(settings: &SettingsStore, key: &str, first: i32, names: &[&str], notes: &mut Notes) {
    let Ok(number) = settings.get(key, String::new()).parse::<i32>() else { return };
    let index = number.checked_sub(first).and_then(|index| usize::try_from(index).ok());
    match index.and_then(|index| names.get(index)) {
        Some(name) => set_text(settings, key, name),
        None => {
            notes.push(invalid(key, number));
            settings.remove(key);
        }
    }
}

fn export_web_ui_files(settings: &SettingsStore, config: &Utf8Path, notes: &mut Notes) {
    for (old, new, name) in [
        ("Preferences/WebUI/HTTPS/Certificate", "Preferences/WebUI/HTTPS/CertificatePath", "WebUICertificate.crt"),
        ("Preferences/WebUI/HTTPS/Key", "Preferences/WebUI/HTTPS/KeyPath", "WebUIPrivateKey.pem"),
    ] {
        let data = settings.get(old, Vec::<u8>::new());
        if data.is_empty() || !settings.get(new, String::new()).is_empty() {
            continue;
        }
        let path = config.join(name);
        match write_private(&path, &data) {
            Ok(()) => {
                settings.set(new, &path);
                settings.remove(old);
                let text = format!("Migrated preferences: WebUI https, exported data to file: \"{path}\"");
                notes.push((LogKind::Info, text));
            }
            Err(error) => {
                let text = format!("Migrate preferences failed: WebUI https, file: \"{path}\", error: \"{error}\"");
                notes.push((LogKind::Warning, text));
            }
        }
    }
}

fn write_private(path: &Utf8Path, data: &[u8]) -> io::Result<()> {
    OpenOptions::new().create(true).write(true).truncate(true).mode(0o600).open(path)?.write_all(data)
}

fn content_layout(settings: &SettingsStore) {
    const OLD: &str = "BitTorrent/Session/CreateTorrentSubfolder";
    const NEW: &str = "BitTorrent/Session/TorrentContentLayout";
    if settings.contains(OLD) && settings.get(NEW, String::new()).is_empty() {
        set_text(settings, NEW, if settings.get(OLD, false) { "Original" } else { "NoSubfolder" });
        settings.remove(OLD);
    }
}

fn random_port(settings: &SettingsStore) {
    const OLD: &str = "BitTorrent/Session/UseRandomPort";
    if settings.get(OLD, false) {
        settings.set("Preferences/Connection/PortRangeMin", &0);
    }
    settings.remove(OLD);
}

fn window_state(settings: &SettingsStore) {
    const MINIMIZED: &str = "Preferences/General/StartMinimized";
    if settings.contains(MINIMIZED) {
        let state = match (settings.get(MINIMIZED, false), settings.get("Preferences/General/MinimizeToTray", false)) {
            (false, _) => "Normal",
            (true, false) => "Minimized",
            (true, true) => "Hidden",
        };
        set_text(settings, "GUI/StartUpWindowState", state);
    }
}

fn proxy(settings: &SettingsStore) {
    const TYPE: &str = "Network/Proxy/Type";
    const ONLY_FOR_TORRENTS: &str = "Network/Proxy/OnlyForTorrents";
    const HOST_NAMES: &str = "BitTorrent/Session/ProxyHostnameLookup";
    let kind = settings.get(TYPE, "None".to_owned());
    let only_for_torrents = settings.get(ONLY_FOR_TORRENTS, false) || kind == "SOCKS4";
    settings.set("Network/Proxy/Profiles/BitTorrent", &true);
    settings.set("Network/Proxy/Profiles/RSS", &!only_for_torrents);
    settings.set("Network/Proxy/Profiles/Misc", &!only_for_torrents);
    if let Some(kind) = kind.strip_suffix("_PW") {
        set_text(settings, TYPE, kind);
        settings.set("Network/Proxy/AuthEnabled", &true);
    }
    settings.remove(ONLY_FOR_TORRENTS);
    settings.set("Network/Proxy/HostnameLookupEnabled", &settings.get(HOST_NAMES, false));
    settings.remove(HOST_NAMES);
}

fn share_limit_action(settings: &SettingsStore, notes: &mut Notes) {
    const OLD: &str = "BitTorrent/Session/MaxRatioAction";
    if !settings.contains(OLD) {
        return;
    }
    let number = settings.get(OLD, 0);
    let action = match number {
        0 => Some("Stop"),
        1 => Some("Remove"),
        2 => Some("EnableSuperSeeding"),
        3 => Some("RemoveWithContent"),
        _ => None,
    };
    match action {
        Some(action) => set_text(settings, "BitTorrent/Session/ShareLimitAction", action),
        None => notes.push(invalid(OLD, number)),
    }
    settings.remove(OLD);
}

fn tray_icon_style(settings: &SettingsStore) {
    const OLD: &str = "Preferences/Advanced/TrayIconStyle";
    if settings.contains(OLD) {
        let is_mono = ["MonoDark", "MonoLight"].contains(&settings.get(OLD, String::new()).as_str());
        set_text(settings, "Appearance/TrayIconStyle", if is_mono { "Monochrome" } else { "Normal" });
        settings.remove(OLD);
    }
}

fn smtp_encryption(settings: &SettingsStore) {
    const OLD: &str = "Preferences/MailNotification/req_ssl";
    if settings.contains(OLD) {
        let kind = if settings.get(OLD, false) { "SMTPS" } else { "None" };
        set_text(settings, "Preferences/MailNotification/SMTPEncryptionType", kind);
        settings.remove(OLD);
    }
}

fn backup_directories(settings: &SettingsStore) {
    for (old, new, enabled) in [
        ("TorrentExportDirectory", "TorrentBackupDirectory", "TorrentBackupEnabled"),
        ("FinishedTorrentExportDirectory", "FinishedTorrentBackupDirectory", "FinishedTorrentBackupDirectoryEnabled"),
    ] {
        let old = format!("BitTorrent/Session/{old}");
        if settings.contains(&old) {
            let path = settings.get(&old, Utf8PathBuf::new());
            settings.set(&format!("BitTorrent/Session/{new}"), &path);
            settings.set(&format!("BitTorrent/Session/{enabled}"), &!path.as_str().is_empty());
            settings.remove(&old);
        }
    }
}

/// Old and new names of the keys that moved in version 2. The old ones went in version 9.
const SESSION_KEYS: [(&str, &str); 74] = [
    ("Preferences/Downloads/NewAdditionDialog", "AddNewTorrentDialog/Enabled"),
    ("AddNewTorrentDialog/expanded", "AddNewTorrentDialog/Expanded"),
    ("AddNewTorrentDialog/y", "AddNewTorrentDialog/Position"),
    ("TorrentAdditionDlg/save_path_history", "AddNewTorrentDialog/SavePathHistory"),
    ("Preferences/Downloads/NewAdditionDialogFront", "AddNewTorrentDialog/TopLevel"),
    ("AddNewTorrentDialog/qt5/treeHeaderState", "AddNewTorrentDialog/TreeHeaderState"),
    ("AddNewTorrentDialog/width", "AddNewTorrentDialog/Width"),
    ("Preferences/Downloads/UseIncompleteExtension", "BitTorrent/Session/AddExtensionToIncompleteFiles"),
    ("Preferences/Bittorrent/TrackersList", "BitTorrent/Session/AdditionalTrackers"),
    ("Preferences/Downloads/StartInPause", "BitTorrent/Session/AddTorrentPaused"),
    ("Preferences/Bittorrent/AddTrackers", "BitTorrent/Session/AddTrackersEnabled"),
    ("Preferences/Connection/GlobalDLLimitAlt", "BitTorrent/Session/AlternativeGlobalDLSpeedLimit"),
    ("Preferences/Connection/GlobalUPLimitAlt", "BitTorrent/Session/AlternativeGlobalUPSpeedLimit"),
    ("Preferences/Connection/InetAddress", "BitTorrent/Session/AnnounceIP"),
    ("Preferences/Advanced/AnnounceToAllTrackers", "BitTorrent/Session/AnnounceToAllTrackers"),
    ("Preferences/Advanced/AnonymousMode", "BitTorrent/Session/AnonymousModeEnabled"),
    ("Preferences/Scheduler/Enabled", "BitTorrent/Session/BandwidthSchedulerEnabled"),
    ("Preferences/Downloads/SavePath", "BitTorrent/Session/DefaultSavePath"),
    ("Preferences/Bittorrent/DHT", "BitTorrent/Session/DHTEnabled"),
    ("Preferences/Downloads/DiskWriteCacheSize", "BitTorrent/Session/DiskCacheSize"),
    ("Preferences/Downloads/DiskWriteCacheTTL", "BitTorrent/Session/DiskCacheTTL"),
    ("Preferences/Bittorrent/Encryption", "BitTorrent/Session/Encryption"),
    ("Preferences/Downloads/FinishedTorrentExportDir", "BitTorrent/Session/FinishedTorrentExportDirectory"),
    ("Preferences/Connection/ProxyForce", "BitTorrent/Session/ForceProxy"),
    ("Preferences/Connection/GlobalDLLimit", "BitTorrent/Session/GlobalDLSpeedLimit"),
    ("Preferences/Bittorrent/MaxRatio", "BitTorrent/Session/GlobalMaxRatio"),
    ("Preferences/Connection/GlobalUPLimit", "BitTorrent/Session/GlobalUPSpeedLimit"),
    ("Preferences/Advanced/IgnoreLimitsLAN", "BitTorrent/Session/IgnoreLimitsOnLAN"),
    ("Preferences/Queueing/IgnoreSlowTorrents", "BitTorrent/Session/IgnoreSlowTorrentsForQueueing"),
    ("Preferences/Advanced/IncludeOverhead", "BitTorrent/Session/IncludeOverheadInLimits"),
    ("Preferences/Connection/Interface", "BitTorrent/Session/Interface"),
    ("Preferences/Connection/InterfaceAddress", "BitTorrent/Session/InterfaceAddress"),
    ("Preferences/Connection/InterfaceName", "BitTorrent/Session/InterfaceName"),
    ("Preferences/IPFilter/File", "BitTorrent/Session/IPFilter"),
    ("Preferences/IPFilter/Enabled", "BitTorrent/Session/IPFilteringEnabled"),
    ("Preferences/Bittorrent/LSD", "BitTorrent/Session/LSDEnabled"),
    ("Preferences/Queueing/MaxActiveDownloads", "BitTorrent/Session/MaxActiveDownloads"),
    ("Preferences/Queueing/MaxActiveTorrents", "BitTorrent/Session/MaxActiveTorrents"),
    ("Preferences/Queueing/MaxActiveUploads", "BitTorrent/Session/MaxActiveUploads"),
    ("Preferences/Bittorrent/MaxConnecs", "BitTorrent/Session/MaxConnections"),
    ("Preferences/Bittorrent/MaxConnecsPerTorrent", "BitTorrent/Session/MaxConnectionsPerTorrent"),
    ("Preferences/Connection/MaxHalfOpenConnec", "BitTorrent/Session/MaxHalfOpenConnections"),
    ("Preferences/Bittorrent/MaxRatioAction", "BitTorrent/Session/MaxRatioAction"),
    ("Preferences/Bittorrent/MaxUploads", "BitTorrent/Session/MaxUploads"),
    ("Preferences/Bittorrent/MaxUploadsPerTorrent", "BitTorrent/Session/MaxUploadsPerTorrent"),
    ("Preferences/Advanced/OutgoingPortsMax", "BitTorrent/Session/OutgoingPortsMax"),
    ("Preferences/Advanced/OutgoingPortsMin", "BitTorrent/Session/OutgoingPortsMin"),
    ("Preferences/Bittorrent/PeX", "BitTorrent/Session/PeXEnabled"),
    ("Preferences/Connection/PortRangeMin", "BitTorrent/Session/Port"),
    ("Preferences/Downloads/PreAllocation", "BitTorrent/Session/Preallocation"),
    ("Preferences/Connection/ProxyPeerConnections", "BitTorrent/Session/ProxyPeerConnections"),
    ("Preferences/Queueing/QueueingEnabled", "BitTorrent/Session/QueueingSystemEnabled"),
    ("Preferences/General/RefreshInterval", "BitTorrent/Session/RefreshInterval"),
    ("Preferences/Downloads/SaveResumeDataInterval", "BitTorrent/Session/SaveResumeDataInterval"),
    ("Preferences/Advanced/SuperSeeding", "BitTorrent/Session/SuperSeedingEnabled"),
    ("Preferences/Downloads/TempPath", "BitTorrent/Session/TempPath"),
    ("Preferences/Downloads/TempPathEnabled", "BitTorrent/Session/TempPathEnabled"),
    ("Preferences/Downloads/TorrentExportDir", "BitTorrent/Session/TorrentExportDirectory"),
    ("Preferences/IPFilter/FilterTracker", "BitTorrent/Session/TrackerFilteringEnabled"),
    ("Preferences/Connection/alt_speeds_on", "BitTorrent/Session/UseAlternativeGlobalSpeedLimit"),
    ("Preferences/Advanced/osCache", "BitTorrent/Session/UseOSCache"),
    ("Preferences/General/UseRandomPort", "BitTorrent/Session/UseRandomPort"),
    ("Preferences/Bittorrent/uTP", "BitTorrent/Session/uTPEnabled"),
    ("Preferences/Bittorrent/uTP_rate_limited", "BitTorrent/Session/uTPRateLimited"),
    ("Preferences/Advanced/trackerEnabled", "BitTorrent/TrackerEnabled"),
    ("Preferences/Connection/UPnP", "Network/PortForwardingEnabled"),
    ("Preferences/Connection/Proxy/Authentication", "Network/Proxy/Authentication"),
    ("Preferences/Connection/Proxy/IP", "Network/Proxy/IP"),
    ("Preferences/Connection/ProxyOnlyForTorrents", "Network/Proxy/OnlyForTorrents"),
    ("Preferences/Connection/Proxy/Password", "Network/Proxy/Password"),
    ("Preferences/Connection/Proxy/Port", "Network/Proxy/Port"),
    ("Preferences/Connection/ProxyType", "Network/Proxy/Type"),
    ("Preferences/Connection/Proxy/Username", "Network/Proxy/Username"),
    ("Preferences/IPFilter/BannedIPs", "State/BannedIPs"),
];

/// Old and new names of the keys that moved in version 11.
const WEBUI_KEYS: [(&str, &str); 27] = [
    ("Preferences/WebUI/Enabled", "WebUI/Enabled"),
    ("Preferences/WebUI/LocalHostAuth", "WebUI/LocalHostAuth"),
    ("Preferences/WebUI/AuthSubnetWhitelistEnabled", "WebUI/AuthSubnetWhitelistEnabled"),
    ("Preferences/WebUI/AuthSubnetWhitelist", "WebUI/AuthSubnetWhitelist"),
    ("Preferences/WebUI/ServerDomains", "WebUI/ServerDomains"),
    ("Preferences/WebUI/Address", "WebUI/Address"),
    ("Preferences/WebUI/Port", "WebUI/Port"),
    ("Preferences/WebUI/UseUPnP", "WebUI/UseUPnP"),
    ("Preferences/WebUI/Username", "WebUI/Username"),
    ("Preferences/WebUI/Password_PBKDF2", "WebUI/Password_PBKDF2"),
    ("Preferences/WebUI/APIKey", "WebUI/APIKey"),
    ("Preferences/WebUI/MaxAuthenticationFailCount", "WebUI/MaxAuthenticationFailCount"),
    ("Preferences/WebUI/BanDuration", "WebUI/BanDuration"),
    ("Preferences/WebUI/SessionTimeout", "WebUI/SessionTimeout"),
    ("Preferences/WebUI/ClickjackingProtection", "WebUI/ClickjackingProtection"),
    ("Preferences/WebUI/CSRFProtection", "WebUI/CSRFProtection"),
    ("Preferences/WebUI/SecureCookie", "WebUI/SecureCookie"),
    ("Preferences/WebUI/HostHeaderValidation", "WebUI/HostHeaderValidation"),
    ("Preferences/WebUI/HTTPS/Enabled", "WebUI/HTTPS/Enabled"),
    ("Preferences/WebUI/HTTPS/CertificatePath", "WebUI/HTTPS/CertificatePath"),
    ("Preferences/WebUI/HTTPS/KeyPath", "WebUI/HTTPS/KeyPath"),
    ("Preferences/WebUI/AlternativeUIEnabled", "WebUI/AlternativeUIEnabled"),
    ("Preferences/WebUI/RootFolder", "WebUI/RootFolder"),
    ("Preferences/WebUI/CustomHTTPHeadersEnabled", "WebUI/CustomHTTPHeadersEnabled"),
    ("Preferences/WebUI/CustomHTTPHeaders", "WebUI/CustomHTTPHeaders"),
    ("Preferences/WebUI/ReverseProxySupportEnabled", "WebUI/ReverseProxySupportEnabled"),
    ("Preferences/WebUI/TrustedReverseProxiesList", "WebUI/TrustedReverseProxiesList"),
];

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::fs;

    use mr_config::{Settings, SettingsStore, Utf8Path, Utf8PathBuf, Value};

    use super::upgrade;

    /// `cargo xtask record-upgrades` had upstream upgrade the same files.
    #[test]
    fn old_settings_become_what_upstream_makes_of_them() {
        // What upstream stores for reasons other than the upgrade.
        const UNRELATED: [&str; 4] =
            ["BitTorrent/Session/Port", "BitTorrent/Session/SSL/Port", "LegalNotice/Accepted", "Network/Cookies"];
        let parity = Utf8Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/parity"));
        let mut count = 0;
        for old in parity.join("fixtures/old-settings").read_dir_utf8().unwrap() {
            let old = old.unwrap();
            let temporary = tempfile::tempdir().unwrap();
            let directory = Utf8PathBuf::from_path_buf(temporary.path().to_owned()).unwrap();
            let path = directory.join("a.conf");
            fs::copy(old.path(), &path).unwrap();
            let store = SettingsStore::open(path.clone()).unwrap();
            upgrade(&store, &directory);
            store.save().unwrap();

            let read = |path: &Utf8Path| Settings::parse(&fs::read(path).unwrap()).0;
            let recorded = parity.join("recorded/upgraded-settings").join(old.file_name());
            let (mut ours, mut theirs) = (read(&path), read(&recorded));
            for key in UNRELATED {
                // The port is related only where the old file has one.
                if !(key.ends_with("Session/Port") && old.file_name() == "v0.conf") {
                    ours.remove(key);
                    theirs.remove(key);
                }
            }
            // Upstream ran below another directory.
            for value in ours.values_mut().chain(theirs.values_mut()) {
                if let Value::String(text) = value
                    && text.ends_with(".crt") | text.ends_with(".pem")
                {
                    *text = text.rsplit('/').next().unwrap().to_owned();
                }
            }
            let keys: BTreeSet<_> = ours.keys().chain(theirs.keys()).collect();
            let differences: Vec<_> = keys
                .into_iter()
                .filter(|key| ours.get(*key) != theirs.get(*key))
                .map(|key| (key, ours.get(key), theirs.get(key)))
                .collect();
            assert!(differences.is_empty(), "{}: {differences:#?}", old.file_name());
            count += 1;
        }
        assert_eq!(count, 5);
    }

    #[test]
    fn a_new_profile_gets_the_new_defaults() {
        let directory = tempfile::tempdir().unwrap();
        let path = Utf8PathBuf::from_path_buf(directory.path().join("a.conf")).unwrap();
        let store = SettingsStore::open(path).unwrap();
        assert!(upgrade(&store, Utf8Path::new("/nowhere")).is_empty());
        assert!(!store.get("BitTorrent/Session/QueueingSystemEnabled", true));
        assert_eq!(store.get("Meta/MigrationVersion", 0), 12);
        assert!(!store.contains("Network/Proxy/Profiles/BitTorrent"));
    }
}
