use std::fs::{self, File};
use std::io::Write;
use std::sync::Arc;
use std::time::{Duration, Instant};

use mr_config::{HashItem, Profile, ProfileOptions, SettingsStore, Utf8Path, Utf8PathBuf, Value as Stored, Variant};
use mr_net::Downloader;
use mr_swarm::fixtures;
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::task::JoinHandle;

use super::worker::Pace;
use super::{LEGACY_KEY, WatchedFolderOptions, WatchedFolders};
use crate::{AddOptions, Core, CoreConfig, Identity, Log, StopCondition, Tag, TorrentView};

const SETTINGS: &str = "[Network]
PortForwardingEnabled=false

[BitTorrent]
Session\\InterfaceAddress=127.0.0.1
Session\\Port=0
Session\\DHTEnabled=false
Session\\LSDEnabled=false
Session\\AddTorrentStopped=true
";
const PATIENCE: Duration = Duration::from_secs(20);
/// Fast, but slow enough to act between two looks.
const PACE: Pace = Pace { settle: Duration::from_millis(100), interval: Duration::from_millis(200) };

struct Rig {
    directory: TempDir,
    profile: Arc<Profile>,
    settings: Arc<SettingsStore>,
    log: Arc<Log>,
}

struct Running {
    core: Core,
    watched: WatchedFolders,
    watcher: JoinHandle<()>,
}

impl Rig {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(directory.path().to_owned()).unwrap();
        let options = ProfileOptions { root: Some(root), ..ProfileOptions::default() };
        let profile = Arc::new(Profile::open("test", &options).unwrap());
        fs::write(profile.settings_path(), SETTINGS).unwrap();
        let settings = Arc::new(SettingsStore::open(profile.settings_path()).unwrap());
        Self { directory, profile, settings, log: Arc::default() }
    }

    fn path(&self, name: &str) -> Utf8PathBuf {
        Utf8PathBuf::from_path_buf(self.directory.path().join(name)).unwrap()
    }

    fn folder(&self, name: &str) -> Utf8PathBuf {
        fs::create_dir_all(self.path(name)).unwrap();
        self.path(name)
    }

    fn file(&self) -> Utf8PathBuf {
        self.profile.directories.config.join("watched_folders.json")
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&fs::read(self.file()).unwrap()).unwrap()
    }

    fn load(&self) -> WatchedFolders {
        WatchedFolders::load(&self.profile, &self.settings, Arc::clone(&self.log))
    }

    fn torrent(&self, name: &str) -> Vec<u8> {
        let fixture = fixtures().find(|fixture| fixture.name == name).unwrap();
        fixture.create(self.path("source").as_std_path(), "http://127.0.0.1:9/announce", None).unwrap()
    }

    async fn start(&self) -> Running {
        let core = Core::start(CoreConfig {
            profile: Arc::clone(&self.profile),
            settings: Arc::clone(&self.settings),
            log: Arc::clone(&self.log),
            identity: Identity { fingerprint: "-MR0100-".to_owned(), user_agent: "test".to_owned() },
            downloader: Downloader::new(Arc::clone(&self.settings)),
            torrenting_port: None,
        })
        .await
        .unwrap();
        let watched = self.load();
        let watcher = tokio::spawn(watched.clone().watch_at(core.handle.clone(), PACE));
        Running { core, watched, watcher }
    }

    fn log_text(&self) -> String {
        self.log.since(None).into_iter().map(|message| message.text + "\n").collect()
    }

    async fn wait(&self, what: &str, mut check: impl FnMut() -> bool) {
        let deadline = Instant::now() + PATIENCE;
        while !check() {
            assert!(Instant::now() < deadline, "no {what}. Log:\n{}", self.log_text());
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

impl Running {
    fn set(&self, folder: &Utf8Path, options: WatchedFolderOptions) {
        self.watched.update(|folders| drop(folders.insert(folder.to_owned(), options)));
    }

    fn torrents(&self) -> Vec<Arc<TorrentView>> {
        self.core.handle.view().torrents.values().cloned().collect()
    }

    async fn added(&self, rig: &Rig, count: usize) -> Vec<Arc<TorrentView>> {
        rig.wait("torrent", || self.torrents().len() == count).await;
        self.torrents()
    }

    /// The watcher ends with the session.
    async fn stop(self) {
        self.core.shut_down().await;
        tokio::time::timeout(PATIENCE, self.watcher).await.expect("the watcher ends").unwrap();
    }
}

fn recursive(add: AddOptions) -> WatchedFolderOptions {
    WatchedFolderOptions { add, recursive: true }
}

/// The folder is set while the program runs, and holds a file already.
#[tokio::test(flavor = "multi_thread")]
async fn torrent_files_are_added_with_the_options_and_deleted() {
    let rig = Rig::new();
    let running = rig.start().await;
    let folder = rig.folder("in");
    fs::write(folder.join("Old.TORRENT"), rig.torrent("v1")).unwrap();
    fs::write(folder.join("other.txt"), "keep").unwrap();
    fs::write(folder.join(".hidden.torrent"), "keep").unwrap();
    let mut options = WatchedFolderOptions::default();
    options.save_to(rig.path("out"));
    options.add.category = "films".to_owned();
    options.add.tags = [Tag::new("x").unwrap()].into();
    running.set(&folder, options);
    let torrent = running.added(&rig, 1).await.remove(0);
    assert_eq!((torrent.category.as_str(), &torrent.save_path), ("films", &rig.path("out")));
    assert_eq!(torrent.tags.len(), 1);
    rig.wait("deletion", || !folder.join("Old.TORRENT").exists()).await;

    fs::write(folder.join("new.torrent"), rig.torrent("v1-multi")).unwrap();
    running.added(&rig, 2).await;
    rig.wait("deletion", || !folder.join("new.torrent").exists()).await;
    assert!(folder.join("other.txt").exists() && folder.join(".hidden.torrent").exists());
    assert!(rig.log_text().contains(&format!("Watching folder: \"{folder}\"")));
    running.stop().await;
}

/// The writer needs longer than the watcher waits.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_is_still_written_is_tried_again() {
    let rig = Rig::new();
    let running = rig.start().await;
    let folder = rig.folder("in");
    running.set(&folder, WatchedFolderOptions::default());
    let torrent = rig.torrent("v1");
    let (start, end) = torrent.split_at(torrent.len() / 2);
    let mut file = File::create(folder.join("a.torrent")).unwrap();
    file.write_all(start).unwrap();
    tokio::time::sleep(PACE.settle + PACE.interval * 2).await;
    assert!(running.torrents().is_empty() && folder.join("a.torrent").exists());
    file.write_all(end).unwrap();
    drop(file);
    running.added(&rig, 1).await;
    rig.wait("deletion", || !folder.join("a.torrent").exists()).await;
    assert!(!rig.log_text().contains("Rejecting"), "{}", rig.log_text());
    running.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_is_no_torrent_is_set_aside() {
    let rig = Rig::new();
    let running = rig.start().await;
    let folder = rig.folder("in");
    let file = folder.join("bad.torrent");
    fs::write(&file, "no torrent").unwrap();
    let start = Instant::now();
    running.set(&folder, WatchedFolderOptions::default());
    rig.wait("rejection", || folder.join("bad.torrent.qbt_rejected").exists()).await;
    // The first look and then six tries, as in upstream.
    assert!(start.elapsed() >= PACE.settle + PACE.interval * 6, "{:?}", start.elapsed());
    assert!(!file.exists() && running.torrents().is_empty());
    assert!(rig.log_text().contains(&format!("Rejecting failed torrent file: {file}\n")));
    running.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_magnet_file_holds_a_link_per_line() {
    let rig = Rig::new();
    let running = rig.start().await;
    let folder = rig.folder("in");
    running.set(&folder, WatchedFolderOptions::default());
    let links = format!("magnet:?xt=urn:btih:{}\r\n  {}  \nhttp://a/b.torrent\n", "a".repeat(40), "b".repeat(40));
    fs::write(folder.join("links.magnet"), links).unwrap();
    running.added(&rig, 2).await;
    rig.wait("deletion", || !folder.join("links.magnet").exists()).await;
    let log = rig.log_text();
    assert!(log.contains("Invalid Magnet URI. URI: http://a/b.torrent. Reason: "), "{log}");
    assert_eq!(log.matches("Invalid Magnet URI").count(), 1, "{log}");
    running.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn subfolders_become_categories_or_paths() {
    for auto_tmm in [true, false] {
        let rig = Rig::new();
        let running = rig.start().await;
        let folder = rig.folder("in");
        rig.folder("in/a/b");
        rig.folder("in/own");
        // A link back must not be followed for ever.
        std::os::unix::fs::symlink(&folder, folder.join("a/loop")).unwrap();
        fs::write(folder.join("a/b/x.torrent"), rig.torrent("v1")).unwrap();
        // This one is broken at first, so it takes the other way through the code.
        fs::write(folder.join("a/late.torrent"), "").unwrap();
        fs::write(folder.join("own/y.torrent"), rig.torrent("v2")).unwrap();
        let mut add = AddOptions { category: "c".to_owned(), auto_tmm: Some(auto_tmm), ..AddOptions::default() };
        if !auto_tmm {
            add.save_path = rig.path("out");
        }
        // Watched on its own, with its own options.
        running.set(&folder.join("own"), WatchedFolderOptions::default());
        running.set(&folder, recursive(add));
        running.added(&rig, 2).await;
        tokio::time::sleep(PACE.interval).await;
        fs::write(folder.join("a/late.torrent"), rig.torrent("v1-multi")).unwrap();
        let torrents = running.added(&rig, 3).await;
        let mut places: Vec<_> =
            torrents.iter().map(|torrent| (torrent.category.as_str(), torrent.save_path.clone())).collect();
        places.sort();
        let downloads = &rig.profile.directories.downloads;
        let expected = if auto_tmm {
            [("", downloads.clone()), ("c/a", downloads.join("c/a")), ("c/a/b", downloads.join("c/a/b"))]
        } else {
            [("", downloads.clone()), ("c", rig.path("out/a")), ("c", rig.path("out/a/b"))]
        };
        assert_eq!(places, expected);
        running.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn without_the_option_subfolders_do_not_count() {
    let rig = Rig::new();
    let running = rig.start().await;
    let folder = rig.folder("in");
    rig.folder("in/sub");
    fs::write(folder.join("sub/a.torrent"), rig.torrent("v1")).unwrap();
    running.set(&folder, WatchedFolderOptions::default());
    fs::write(folder.join("b.torrent"), rig.torrent("v2")).unwrap();
    running.added(&rig, 1).await;
    assert!(folder.join("sub/a.torrent").exists());
    // Switched on, it takes effect at once.
    running.set(&folder, recursive(AddOptions::default()));
    running.added(&rig, 2).await;
    // And off again.
    running.set(&folder, WatchedFolderOptions::default());
    fs::write(folder.join("c.torrent"), rig.torrent("v1-multi")).unwrap();
    running.added(&rig, 3).await;
    running.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removed_folder_is_left_alone() {
    let rig = Rig::new();
    let running = rig.start().await;
    let (first, second) = (rig.folder("first"), rig.folder("second"));
    fs::write(first.join("bad.torrent"), "no torrent").unwrap();
    running.set(&first, WatchedFolderOptions::default());
    running.set(&second, WatchedFolderOptions::default());
    fs::write(second.join("a.torrent"), rig.torrent("v1")).unwrap();
    running.added(&rig, 1).await;
    running.watched.update(|folders| drop(folders.remove(&first)));
    fs::write(first.join("b.torrent"), rig.torrent("v2")).unwrap();
    tokio::time::sleep(PACE.interval * 8).await;
    assert_eq!(running.torrents().len(), 1);
    assert!(first.join("b.torrent").exists() && first.join("bad.torrent").exists());
    running.stop().await;
}

/// Upstream does not notice the folder in either case.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_may_appear_later_and_come_back() {
    let rig = Rig::new();
    let running = rig.start().await;
    let folder = rig.path("later");
    running.set(&folder, WatchedFolderOptions::default());
    rig.wait("watcher", || rig.log_text().contains("Watching folder")).await;
    rig.folder("later");
    fs::write(folder.join("a.torrent"), rig.torrent("v1")).unwrap();
    running.added(&rig, 1).await;

    let other = rig.folder("other");
    running.set(&other, WatchedFolderOptions::default());
    fs::write(other.join("b.torrent"), rig.torrent("v2")).unwrap();
    running.added(&rig, 2).await;
    fs::rename(&other, rig.path("moved")).unwrap();
    rig.folder("other");
    fs::write(other.join("c.torrent"), rig.torrent("v1-multi")).unwrap();
    running.added(&rig, 3).await;
    running.stop().await;
}

/// The watcher deletes the file at once, so the copy may have to come from memory.
#[tokio::test(flavor = "multi_thread")]
async fn a_watched_torrent_has_a_backup() {
    let rig = Rig::new();
    rig.settings.set("BitTorrent/Session/TorrentBackupEnabled", &true);
    rig.settings.set("BitTorrent/Session/TorrentBackupDirectory", &rig.path("copies"));
    let running = rig.start().await;
    let folder = rig.folder("in");
    fs::write(folder.join("a.torrent"), rig.torrent("v1")).unwrap();
    running.set(&folder, WatchedFolderOptions::default());
    let name = running.added(&rig, 1).await.remove(0).name.clone();
    running.stop().await;
    let copy = fs::read(rig.path("copies").join(format!("{name}.torrent"))).unwrap();
    assert!(mr_engine::AddParams::from_torrent(&copy, mr_swarm::LIMITS).is_ok());
}

/// The program starts with folders in its file, and a file that came while it was off.
#[tokio::test(flavor = "multi_thread")]
async fn the_folders_survive_a_restart() {
    let rig = Rig::new();
    let folder = rig.folder("in");
    rig.load().update(|folders| drop(folders.insert(folder.clone(), WatchedFolderOptions::default())));
    fs::write(folder.join("a.torrent"), rig.torrent("v1")).unwrap();
    let running = rig.start().await;
    running.added(&rig, 1).await;
    running.stop().await;
}

#[test]
fn every_option_is_kept() {
    let rig = Rig::new();
    let full = json!({"/in": {
        "add_torrent_params": {
            "add_to_top_of_queue": true,
            "category": "a/b",
            "content_layout": "NoSubfolder",
            "download_limit": 1024,
            "download_path": "/part",
            "inactive_seeding_time_limit": 5,
            "operating_mode": "Forced",
            "ratio_limit": 1.5,
            "save_path": "/out",
            "seed_mode": true,
            "seeding_time_limit": -1,
            "share_limit_action": "Remove",
            "share_limits_mode": "MatchAll",
            "ssl_certificate": "c",
            "ssl_dh_params": "d",
            "ssl_private_key": "k",
            "stop_condition": "FilesChecked",
            "stopped": false,
            "tags": ["x", "y"],
            "upload_limit": 0,
            "use_auto_tmm": false,
            "use_download_path": true,
        },
        "recursive": true,
    }});
    fs::write(rig.file(), full.to_string()).unwrap();
    let watched = rig.load();
    let options = watched.folders().remove(Utf8Path::new("/in")).unwrap();
    assert!(options.recursive && options.add.forced && options.add.seed_mode);
    assert_eq!((options.add.upload_limit, options.add.download_limit), (Some(0), Some(1024)));
    assert_eq!(options.add.stop_condition, Some(StopCondition::FilesChecked));
    // Any change writes the whole file.
    watched.update(|folders| {
        folders.insert("/other".into(), WatchedFolderOptions::default());
        folders.insert("relative".into(), WatchedFolderOptions::default());
    });
    let written = rig.json();
    assert_eq!(written["/in"], full["/in"]);
    // Upstream's defaults, as `cargo xtask record-preferences` recorded them.
    let defaults = json!({
        "add_torrent_params": {
            "category": "", "download_limit": -1, "download_path": "", "inactive_seeding_time_limit": -2,
            "operating_mode": "AutoManaged", "ratio_limit": -2, "save_path": "", "seed_mode": false,
            "seeding_time_limit": -2, "share_limit_action": "Default", "share_limits_mode": "Default",
            "ssl_certificate": "", "ssl_dh_params": "", "ssl_private_key": "", "tags": [], "upload_limit": -1,
        },
        "recursive": false,
    });
    assert_eq!(written["/other"], defaults);
    assert_eq!(written.as_object().unwrap().len(), 2);
}

#[test]
fn a_file_that_cannot_be_used_is_reported_and_kept() {
    for (content, problem) in [
        ("{", "Failed to parse Watched Folders configuration from "),
        ("[]", "Error: \"Invalid data format.\""),
        ("{\"a\": {}}", "Watched folder Path cannot be relative."),
        ("{\"\": {}}", "Watched folder Path cannot be empty."),
    ] {
        let rig = Rig::new();
        fs::write(rig.file(), content).unwrap();
        assert!(rig.load().folders().is_empty());
        assert!(rig.log_text().contains(problem), "{content}: {}", rig.log_text());
        assert_eq!(fs::read_to_string(rig.file()).unwrap(), content);
    }
}

#[test]
fn folders_of_old_versions_are_taken_over() {
    let rig = Rig::new();
    let places = [
        ("/here".to_owned(), HashItem::Integer(0)),
        ("/default".to_owned(), HashItem::Integer(1)),
        ("/there/".to_owned(), HashItem::Text("/out".to_owned())),
        ("/unset".to_owned(), HashItem::Text(String::new())),
    ];
    rig.settings.set(LEGACY_KEY, &Stored::Variant(Variant::MixedHash(places.into())));
    let folders = rig.load().folders();
    let place = |folder: &str| {
        let add = &folders[Utf8Path::new(folder)].add;
        (add.save_path.as_str(), add.auto_tmm)
    };
    assert_eq!(place("/here"), ("/here", Some(false)));
    assert_eq!(place("/default"), ("", None));
    assert_eq!(place("/there"), ("/out", Some(false)));
    assert_eq!(place("/unset"), ("", Some(false)));
    assert!(!rig.settings.contains(LEGACY_KEY));
    assert_eq!(rig.json().as_object().unwrap().len(), 4);
}

#[test]
fn folders_that_cannot_be_read_are_not_lost() {
    for value in [Stored::Opaque("@Variant(\\0\\0\\0\\x1c?)".to_owned()), Stored::String("/in".to_owned())] {
        let rig = Rig::new();
        rig.settings.set(LEGACY_KEY, &value);
        for _ in 0..2 {
            assert!(rig.load().folders().is_empty());
            assert!(!rig.file().exists());
            assert_eq!(rig.settings.get(LEGACY_KEY, Stored::Invalid), value);
        }
        assert_eq!(rig.log_text().matches("Cannot read the watched folders").count(), 2, "{}", rig.log_text());
    }
}
