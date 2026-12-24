//! Plugins against a real session. What upstream does comes from the same calls in qBittorrent 5.3.1.

use std::fs;
use std::sync::Arc;
use std::thread::sleep;
use std::time::{Duration, Instant};

use mr_config::{Profile, ProfileOptions, SettingsStore, Utf8PathBuf};
use mr_core::{
    AddOptions, AnnounceStatus, CategoryOptions, Core, CoreConfig, Event, FolderRename, Identity, Log, Session,
    ShareLimitAction, ShareLimits, ShareLimitsMode, Tag, TorrentView, TrackerAnswer, TrackerEndpoint, TrackerState,
    TrackerStatus,
};
use mr_engine::{AddParams, InfoHashes, TrackerSpec, clock_now};
use mr_net::{Downloader, Sites};
use tokio::runtime::Runtime;

use crate::api::Services;
use crate::engine::Engine;
use crate::plugin::Plugin;

const EVENTS: &str = include_str!("../testdata/EventHandler.lua");
const HEAD: &str = "NAME = 'Test'\nVERSION = '0.1'\n";

/// A session with one stopped torrent. Plugins have to run outside of the runtime's tasks, as they do in the
/// program.
struct Rig {
    services: Services,
    profile: Arc<Profile>,
    core: Option<Core>,
    runtime: Runtime,
    root: tempfile::TempDir,
}

impl Drop for Rig {
    fn drop(&mut self) {
        if let Some(core) = self.core.take() {
            self.runtime.block_on(core.shut_down());
        }
    }
}

impl Rig {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let path = Utf8PathBuf::from_path_buf(root.path().to_owned()).unwrap();
        let options = ProfileOptions { root: Some(path), ..ProfileOptions::default() };
        let profile = Arc::new(Profile::open("test", &options).unwrap());
        fs::create_dir_all(&profile.directories.config).unwrap();
        let settings = "[BitTorrent]\nSession\\Port=0\nSession\\InterfaceAddress=127.0.0.1\nSession\\DHTEnabled=false\n\
                        Session\\LSDEnabled=false\n[Meta]\nMigrationVersion=12\n";
        fs::write(profile.settings_path(), settings).unwrap();
        let settings = Arc::new(SettingsStore::open(profile.settings_path()).unwrap());
        let log = Arc::new(Log::default());
        let downloader = Downloader::new(Arc::clone(&settings));
        let runtime = Runtime::new().unwrap();
        let network = mr_net::Services::new(
            Arc::clone(&settings),
            downloader.clone(),
            log.reporter(),
            Sites::default(),
            profile.directories.data.clone(),
        );
        let core = runtime.block_on(async {
            let core = Core::start(CoreConfig {
                profile: Arc::clone(&profile),
                settings,
                log: Arc::clone(&log),
                identity: Identity { fingerprint: "-MR0100-".to_owned(), user_agent: "Millrace/test".to_owned() },
                downloader,
                torrenting_port: None,
            })
            .await
            .unwrap();
            assert!(core.handle.restored().await);
            let mut events = core.handle.subscribe();
            let fixture = mr_swarm::fixtures().find(|fixture| fixture.name == "v1-multi").unwrap();
            let files = tempfile::tempdir().unwrap();
            let torrent = fixture.create(files.path(), "http://127.0.0.1:9/announce", None).unwrap();
            let source = AddParams::from_torrent(&torrent, mr_swarm::LIMITS).unwrap();
            let options = AddOptions { stopped: Some(true), ..AddOptions::default() };
            core.handle.call(move |session| session.add_torrent(source, &options)).await.unwrap().unwrap();
            while !matches!(events.recv().await.unwrap(), Event::TorrentAdded(_)) {}
            core
        });
        let execute = |command: &str| command == "true";
        let services = Services { core: core.handle.clone(), log, mailer: network.mailer, execute };
        Self { services, profile, core: Some(core), runtime, root }
    }

    fn torrent(&self) -> Arc<TorrentView> {
        Arc::clone(self.services.core.view().torrents.values().next().unwrap())
    }

    /// Everything logged since the last call.
    fn log(&self, since: &mut usize) -> Vec<String> {
        let texts: Vec<String> = self.services.log.since(None).into_iter().map(|message| message.text).collect();
        let new = texts[*since..].to_vec();
        *since = texts.len();
        new
    }

    fn engine(&self, plugins: &[(&str, &str)]) -> Engine {
        let folder = self.profile.directories.data.join("plugins");
        fs::create_dir_all(&folder).unwrap();
        for (id, source) in plugins {
            fs::write(folder.join(format!("{id}.lua")), source).unwrap();
        }
        let mut engine = Engine::new(self.services.clone(), &self.profile);
        engine.load();
        for (id, _) in plugins {
            engine.set_enabled(id, true);
        }
        engine
    }

    /// Runs `body` with the torrent as `t` and `qBittorrent` as `q`, and returns what it passes to `say`.
    fn run(&self, body: &str) -> Vec<String> {
        self.run_with(self.torrent(), body)
    }

    fn run_with(&self, torrent: Arc<TorrentView>, body: &str) -> Vec<String> {
        let source = format!(
            "{HEAD}function onTorrentStopped(t)\n local q, say = qBittorrent, qBittorrent.log\n\
             local function fails(f, ...) local ok, why = pcall(f, ...) assert(not ok) return why end\n{body}\nend"
        );
        let _runtime = self.runtime.enter();
        let engine = self.engine(&[("test", &source)]);
        let mut start = 0;
        self.log(&mut start);
        engine.handle(&Event::TorrentStopped(torrent));
        self.log(&mut start)
    }
}

/// One event for each handler, in the order of the names.
fn all_events(torrent: &Arc<TorrentView>) -> Vec<(&'static str, &'static str, Event)> {
    let view = || Arc::clone(torrent);
    let tag = || Tag::new("t").unwrap();
    let rename = FolderRename {
        old_path: "multi/sub".into(),
        new_path: "multi/dir".into(),
        renamed: [(3, "multi/sub/x".into())].into(),
        failed: vec![4],
    };
    let answer = |answer| Event::TrackerAnswered { torrent: view(), url: "http://a/".to_owned(), answer };
    let updated = vec![TrackerStatus { url: "http://a/".to_owned(), ..TrackerStatus::default() }];
    let added = vec![TrackerSpec { url: "http://a/".to_owned(), tier: 1 }];
    let hashes = InfoHashes { has_v1: true, ..InfoHashes::default() };
    vec![
        ("onAddTorrentFailed", "string string", Event::AddTorrentFailed { hashes, reason: "r".to_owned() }),
        (
            "onDuplicateTorrentDetected",
            "string userdata string",
            Event::DuplicateTorrent { torrent: view(), message: "m".to_owned() },
        ),
        ("onTorrentsUpdated", "table", Event::TorrentsUpdated([view()].into())),
        ("onTorrentAdded", "userdata", Event::TorrentAdded(view())),
        ("onTorrentMetadataReady", "userdata", Event::TorrentMetadataReceived(view())),
        ("onTorrentFinished", "userdata", Event::TorrentFinished(view())),
        ("onTorrentStarted", "userdata", Event::TorrentStarted(view())),
        ("onTorrentStopped", "userdata", Event::TorrentStopped(view())),
        ("onTorrentSavePathChanged", "userdata", Event::TorrentSavePathChanged(view())),
        ("onTorrentSavingModeChanged", "userdata", Event::TorrentSavingModeChanged(view())),
        (
            "onTorrentCategoryChanged",
            "userdata string",
            Event::TorrentCategoryChanged { torrent: view(), previous: "old".to_owned() },
        ),
        ("onTorrentTagAdded", "userdata string", Event::TorrentTagAdded { torrent: view(), tag: tag() }),
        ("onTorrentTagRemoved", "userdata string", Event::TorrentTagRemoved { torrent: view(), tag: tag() }),
        (
            "onTorrentContentFileRenamed",
            "userdata number string",
            Event::FileRenamed { torrent: view(), index: 1, old_path: "multi/old".into() },
        ),
        (
            "onTorrentContentFolderRenamed",
            "userdata string string table",
            Event::FolderRenamed { torrent: view(), rename: rename.clone() },
        ),
        (
            "onTorrentContentFolderRenamingFailed",
            "userdata string string table table",
            Event::FolderRenameFailed { torrent: view(), rename },
        ),
        ("onTorrentIOError", "userdata string", Event::TorrentIoError { torrent: view(), message: "io".to_owned() }),
        ("onTorrentAboutToBeRemoved", "userdata", Event::TorrentAboutToBeRemoved(view())),
        ("onTorrentAnnounceSuccess", "userdata string", answer(TrackerAnswer::Success)),
        ("onTorrentAnnounceWarning", "userdata string", answer(TrackerAnswer::Warning)),
        ("onTorrentAnnounceError", "userdata string", answer(TrackerAnswer::Error)),
        ("onTorrentTrackersAdded", "userdata table", Event::TrackersAdded { torrent: view(), added }),
        (
            "onTorrentTrackersRemoved",
            "userdata table",
            Event::TrackersRemoved { torrent: view(), urls: vec!["http://a/".to_owned()] },
        ),
        (
            "onTorrentTrackerStatusesUpdated",
            "userdata table",
            Event::TrackerStatusesUpdated { torrent: view(), updated },
        ),
    ]
}

#[test]
fn every_handler_gets_its_arguments() {
    let rig = Rig::new();
    let events = all_events(&rig.torrent());
    let names: Vec<String> = events.iter().map(|(name, ..)| format!("'{name}'")).collect();
    let probe = format!(
        "{HEAD}for _, name in ipairs({{{}}}) do _G[name] = function(...)\n\
         local types = {{}} for i = 1, select('#', ...) do types[i] = type((select(i, ...))) end\n\
         qBittorrent.log(name .. ': ' .. table.concat(types, ' ')) end end",
        names.join(",")
    );
    let _runtime = rig.runtime.enter();
    let engine = rig.engine(&[("probe", &probe)]);
    let mut start = 0;
    rig.log(&mut start);
    for (name, types, event) in &events {
        engine.handle(event);
        let mut expected = vec![format!("{name}: {types}")];
        if *name == "onTorrentAdded" {
            expected.push("onTorrentMetadataReady: userdata".to_owned());
        }
        assert_eq!(rig.log(&mut start), expected);
    }
}

#[test]
fn the_example_plugins_of_upstream_work() {
    let rig = Rig::new();
    let events = all_events(&rig.torrent());
    let _runtime = rig.runtime.enter();
    let mut engine = rig.engine(&[
        ("EventHandler", EVENTS),
        ("EmailNotifier", include_str!("../testdata/EmailNotifier.lua")),
        ("Invocable", include_str!("../testdata/Invocable.lua")),
        ("RunExternalProgram", include_str!("../testdata/RunExternalProgram.lua")),
    ]);
    let mut start = 0;
    let loaded = rig.log(&mut start);
    assert_eq!(loaded.iter().filter(|text| text.starts_with("Loaded plugin. ID: ")).count(), 4, "{loaded:?}");
    for (name, _, event) in &events {
        engine.handle(event);
        let texts = rig.log(&mut start);
        let count = match *name {
            // The example has no handlers for these.
            "onAddTorrentFailed" | "onDuplicateTorrentDetected" | "onTorrentsUpdated" => 0,
            "onTorrentAdded" => 2,
            _ => 1,
        };
        assert_eq!(texts.len(), count, "{name}: {texts:?}");
        assert!(texts.iter().all(|text| text.starts_with("Event Handler Example: Torrent 'multi' ")), "{texts:?}");
    }
    let invocable: Vec<_> = engine.plugins().into_iter().filter(|plugin| plugin.is_invocable).collect();
    assert_eq!((invocable.len(), invocable[0].id.as_str()), (1, "Invocable"));
    engine.invoke("Invocable");
    engine.invoke("EventHandler");
    engine.set_enabled("Invocable", false);
    engine.invoke("Invocable");
    assert_eq!(rig.log(&mut start), ["Invocable Example: Invoked."]);
}

#[test]
fn a_plugin_reads_a_torrent() {
    let rig = Rig::new();
    let torrent = rig.torrent();
    let texts = rig.run(
        "for _, k in ipairs{'id','infoHashV1','infoHashV2','hasMetadata','name','creationTime','filesCount','pieceSize',\
         'piecesCount','totalSize','private','savePath','downloadPath','category','completedTime','timeSinceUpload',\
         'timeSinceActivity','completedSize','wastedSize','progress','rootPath','contentPath','currentTracker',\
         'hasMissingFiles','hasError','error','nosuch'} do say(k .. '=' .. tostring(t[k])) end\n\
         say(#t.tags .. ' ' .. #t.trackerStatuses .. ' ' .. #t.urlSeeds)\n\
         local s = t.trackerStatuses[1]\n\
         say(table.concat({s.url, s.tier, tostring(s.updating), s.state, s.message, s.numSeeds, #s.endpoints}, ' '))\n\
         local l = t.shareLimits\n\
         say(table.concat({l.ratioLimit, l.seedingTimeLimit, l.inactiveSeedingTimeLimit, l.mode, l.action}, ' '))\n\
         say(t:filePath(0) .. '|' .. t:filePath(0.0) .. '|' .. t:filePath(99) .. '|' .. t:filePath(-1))\n\
         say(t:fileSize(0) .. ' ' .. t:fileSize(99))",
    );
    let metadata = torrent.metadata.as_ref().unwrap();
    let (id, folder) = (torrent.id, &torrent.save_path);
    let expected = [
        format!("id={id}"),
        format!("infoHashV1={id}"),
        "infoHashV2=".to_owned(),
        "hasMetadata=true".to_owned(),
        "name=multi".to_owned(),
        format!("creationTime={}", torrent.creation_date),
        format!("filesCount={}", torrent.files.len()),
        format!("pieceSize={}", metadata.piece_length),
        format!("piecesCount={}", metadata.num_pieces),
        format!("totalSize={}", metadata.total_size),
        "private=false".to_owned(),
        format!("savePath={folder}"),
        "downloadPath=".to_owned(),
        "category=".to_owned(),
        "completedTime=0".to_owned(),
        "timeSinceUpload=-1".to_owned(),
        "timeSinceActivity=-1".to_owned(),
        "completedSize=0".to_owned(),
        "wastedSize=0".to_owned(),
        "progress=0.0".to_owned(),
        format!("rootPath={}", torrent.root_path()),
        format!("contentPath={}", torrent.content_path()),
        "currentTracker=http://127.0.0.1:9/announce".to_owned(),
        "hasMissingFiles=false".to_owned(),
        "hasError=false".to_owned(),
        "error=".to_owned(),
        "nosuch=nil".to_owned(),
        "0 1 0".to_owned(),
        "http://127.0.0.1:9/announce 0 false 1  -1 0".to_owned(),
        "-2.0 -2 -2 -1 -1".to_owned(),
        "multi/a.bin|multi/a.bin||".to_owned(),
        format!("{} -1", torrent.files[0].size),
    ];
    assert_eq!(texts, expected);
}

/// Every value differs, so that no property can stand in for another.
#[test]
fn every_property_shows_its_own_value() {
    let rig = Rig::new();
    let mut torrent = TorrentView::clone(&rig.torrent());
    torrent.creator = "me".to_owned();
    torrent.effective_share_limits = ShareLimits {
        ratio: 1.5,
        seeding_minutes: 11,
        inactive_seeding_minutes: 12,
        mode: ShareLimitsMode::MatchAll,
        action: ShareLimitAction::RemoveWithContent,
    };
    let status = &mut torrent.status;
    (status.added_time, status.last_seen_complete_time) = (21, 22);
    (status.active_seconds, status.finished_seconds) = (23, 24);
    (status.total_wanted, status.num_pieces, status.queue_position) = (25, 26, 27);
    status.last_download = clock_now() - 1000;
    let answer = |first| AnnounceStatus {
        state: TrackerState::TrackerError,
        is_updating: true,
        message: format!("m{first}"),
        num_peers: first + 1,
        num_seeds: first + 2,
        num_leeches: first + 3,
        num_downloaded: first + 4,
        next_announce: i64::from(first) + 5,
        min_announce: i64::from(first) + 6,
    };
    let endpoint = TrackerEndpoint { name: "1.2.3.4:5".to_owned(), bt_version: 2, status: answer(40) };
    torrent.trackers =
        [TrackerStatus { url: "u".to_owned(), tier: 7, status: answer(30), endpoints: vec![endpoint] }].into();
    let texts = rig.run_with(
        Arc::new(torrent),
        "local function all(o, names) local r = {} for i, k in ipairs(names) do r[i] = tostring(o[k]) end\n\
         say(table.concat(r, ' ')) end\n\
         all(t, {'creator','addedTime','lastSeenComplete','activeTime','finishedTime','wantedSize','piecesHave',\
         'queuePosition'})\n\
         say(tostring(t.timeSinceDownload >= 1000 and t.timeSinceDownload < 1100))\n\
         all(t.effectiveShareLimits, {'ratioLimit','seedingTimeLimit','inactiveSeedingTimeLimit','mode','action'})\n\
         local counts = {'updating','state','message','numPeers','numSeeds','numLeeches','numDownloaded'}\n\
         local s = t.trackerStatuses[1] all(s, {'url','tier'}) all(s, counts)\n\
         for key, e in pairs(s.endpoints) do say(key[1] .. ' ' .. key[2])\n\
         all(e, {'name','btVersion','nextAnnounceTime','minAnnounceTime'}) all(e, counts) end\n\
         all(q.TrackerEndpointState, {'NotContacted','Working','NotWorking','TrackerError','Unreachable'})\n\
         all(q.ShareLimitAction, {'Default','Stop','Remove','RemoveWithContent','EnableSuperSeeding'})\n\
         all(q.ShareLimitsMode, {'Default','MatchAny','MatchAll'})",
    );
    let expected = [
        "me 21 22 23 24 25 26 27",
        "true",
        "1.5 11 12 1 3",
        "u 7",
        "true 5 m30 31 32 33 34",
        "1.2.3.4:5 2",
        "1.2.3.4:5 2 45 46",
        "true 5 m40 41 42 43 44",
        "1 2 4 5 6",
        "-1 0 1 3 2",
        "-1 0 1",
    ];
    assert_eq!(texts, expected);
}

#[test]
fn a_plugin_changes_a_torrent() {
    let rig = Rig::new();
    let texts = rig.run(
        "t.name = 5 say(t.name)\n\
         t.name = 'renamed' t.comment = 'c' t.category = 'none' say(t.name .. t.comment .. t.category)\n\
         say(tostring(t:addTag('a')) .. tostring(t:addTag('a')) .. tostring(t:addTag('b,c')) .. tostring(t:hasTag('a')))\n\
         say(tostring(t:removeTag('x')) .. tostring(t:removeTag('a')) .. #t.tags)\n\
         t:addTag('b') t:clearTags() say(#t.tags)\n\
         say(fails(function() t.id = 'x' end))\n\
         say(fails(function() t.nosuch = 'x' end))\n\
         say(fails(function() q.ShareLimits().mode = 1 end))\n\
         t.shareLimits = q.ShareLimits() say(t.shareLimits.ratioLimit)\n\
         t:start() t:stop()",
    );
    let place = |text: &String| text.split_once(": ").map_or(text.clone(), |(_, rest)| rest.to_owned());
    let errors: Vec<String> = texts[5..8].iter().map(place).collect();
    assert_eq!(texts[..5], ["5", "renamedc", "truefalsefalsetrue", "falsetrue0", "0"]);
    assert_eq!(errors, ["'id' is read-only", "no writable member 'nosuch'", "'mode' is read-only"]);
    assert_eq!(texts[8], "-2.0");
    let torrent = rig.torrent();
    assert_eq!((torrent.name.as_str(), torrent.comment.as_str(), torrent.is_stopped), ("renamed", "c", true));
}

#[test]
fn a_plugin_moves_a_torrent() {
    let rig = Rig::new();
    let add = |session: &mut Session| session.add_category("films", CategoryOptions::default());
    assert_eq!(rig.runtime.block_on(rig.services.core.call(add)), Some(true));
    let folder = |name: &str| rig.profile.directories.data.join(name);
    let wait_for = |what: &str, reached: &dyn Fn(&TorrentView) -> bool| {
        let end = Instant::now() + Duration::from_secs(20);
        while !reached(&rig.torrent()) {
            assert!(Instant::now() < end, "{what}: {:?}", rig.torrent());
            sleep(Duration::from_millis(20));
        }
    };
    let (saved, unfinished) = (folder("saved"), folder("unfinished"));
    let texts = rig.run(&format!("t.category = 'films' say(t.category) t.savePath = '{saved}'"));
    assert_eq!(texts[0], "films");
    wait_for("save path", &|torrent| torrent.save_path == saved);
    rig.run(&format!("t.downloadPath = '{unfinished}'"));
    wait_for("download path", &|torrent| torrent.download_path == unfinished && torrent.save_path == saved);
}

#[test]
fn a_removed_torrent_can_be_read_but_not_changed() {
    let rig = Rig::new();
    let source = format!(
        "{HEAD}function onTorrentAboutToBeRemoved(t) qBittorrent.log(t.name)\n\
         local ok, why = pcall(function() t.name = 'x' end) qBittorrent.log(why .. t.name) end"
    );
    let _runtime = rig.runtime.enter();
    let engine = rig.engine(&[("test", &source)]);
    let torrent = rig.torrent();
    let id = torrent.id;
    rig.runtime.block_on(rig.services.core.call(move |session| session.remove(id, false)));
    let mut start = 0;
    rig.log(&mut start);
    engine.handle(&Event::TorrentAboutToBeRemoved(torrent));
    let texts = rig.log(&mut start);
    let texts: Vec<_> = texts.iter().filter(|text| !text.starts_with("Torrent removed")).collect();
    assert_eq!(texts[0], "multi");
    assert!(texts[1].ends_with("the torrent is gonemulti"), "{texts:?}");
}

#[test]
fn functions_answer_as_upstream() {
    let rig = Rig::new();
    let texts = rig.run(
        "say(5) say(nil) say({}) say('two', 'args')\n\
         say(tostring(q.exec('true')) .. tostring(q.exec('')))\n\
         q.debug('d') q.sendMail('s', 'b')\n\
         for _, a in ipairs{{0},{1023},{1536},{-1},{1536,3},{1536,0},{1536,-1},{1<<40},{1.0}} do\n\
         say(q.friendlySizeUnit(table.unpack(a))) end\n\
         say(q.friendlySpeedUnit(1536)) say(q.friendlySpeedUnit(1536, 2))\n\
         say(q.friendlyDuration(90000)) say(q.formatDateTime('yyyy', 1700000000)) say(#q.formatDateTime(1700000000))\n\
         fails(q.friendlySizeUnit) fails(q.friendlySizeUnit, 1.5) fails(q.formatDateTime, 'yyyy')\n\
         local e = q.TrackerEntry() say('[' .. e.url .. ']' .. e.tier)\n\
         say(q.TrackerEndpointState.Unreachable .. q.ShareLimitAction.RemoveWithContent .. q.ShareLimitsMode.MatchAll)",
    );
    let texts: Vec<String> = texts.iter().map(|text| text.replace('\u{a0}', " ")).collect();
    let expected = [
        "5",
        "",
        "",
        "two",
        "truefalse",
        "0 B",
        "1,023 B",
        "1.5 KiB",
        "Unknown",
        "1.500 KiB",
        "1 KiB",
        "1.5 KiB",
        "1.000 TiB",
        "1 B",
        "1.5 KiB/s",
        "1.50 KiB/s",
        "1d 1h",
        "2023",
        "20",
        "[]0",
        "631",
    ];
    assert_eq!(texts, expected);
}

#[test]
fn the_sandbox_is_that_of_upstream() {
    let rig = Rig::new();
    let texts = rig.run(
        "local gone, kept = {}, {}\n\
         for _, k in ipairs{'collectgarbage','dofile','getmetatable','setmetatable','load','loadfile','rawequal',\
         'rawlen','rawget','rawset','warn','io','os','package','require','debug'} do\n\
         if _G[k] == nil then gone[#gone + 1] = k end end\n\
         for _, k in ipairs{'print','pcall','xpcall','error','next','select','coroutine','utf8','math','string',\
         'table'} do if _G[k] ~= nil then kept[#kept + 1] = k end end\n\
         say(#gone .. ' ' .. #kept .. ' ' .. tostring(string.dump) .. ' ' .. _VERSION)\n\
         say(select(2, xpcall(error, function(why) return 'handled ' .. why end, 'x', 0)))\n\
         say(select(2, pcall(function() while true do end end)))\n\
         say('after')\n while true do end",
    );
    assert_eq!(texts[..2], ["16 11 nil Lua 5.5", "handled x"]);
    assert!(texts[2].ends_with("Timed out."), "{texts:?}");
    // The time is over for the rest of the call too.
    assert!(texts.last().unwrap().starts_with("Failed to call the plugin. Plugin: test. Reason: "), "{texts:?}");
    assert!(texts.last().unwrap().ends_with("Timed out."), "{texts:?}");
}

#[test]
fn a_coroutine_ends_in_time_too() {
    let rig = Rig::new();
    let texts = rig.run("say(select(2, coroutine.resume(coroutine.create(function() while true do end end))))");
    assert!(texts.last().unwrap().ends_with("Timed out."), "{texts:?}");
}

#[test]
fn a_bad_plugin_is_refused_with_a_reason() {
    let rig = Rig::new();
    let refused = |source: &str| Plugin::from_source(source.as_bytes(), &rig.services).err().unwrap_or_default();
    assert_eq!(refused("VERSION = '1.0'"), "Plugin name is missing or invalid.");
    for version in ["", "1", "0.0", "1.2.3", "a.b", "-1.0"] {
        let source = format!("NAME = 'x' VERSION = '{version}'");
        assert_eq!(refused(&source), "Plugin version is missing or invalid.", "{version}");
    }
    assert_eq!(refused("NAME = "), "[string \"NAME = \"]:1: unexpected symbol near <eof>");
    // The functions are not there yet, as in upstream.
    assert!(refused("qBittorrent.log('x')").contains("attempt to index a nil value (global 'qBittorrent')"));
    assert!(refused("while true do end").ends_with("Timed out."));
}

#[test]
fn plugins_are_installed_updated_and_removed() {
    let rig = Rig::new();
    let _runtime = rig.runtime.enter();
    let source = Utf8PathBuf::from_path_buf(rig.root.path().join("mine.lua")).unwrap();
    let write = |version: &str| fs::write(&source, format!("NAME = 'Mine' VERSION = '{version}'")).unwrap();
    let mut engine = rig.engine(&[]);
    let config = || fs::read_to_string(rig.profile.directories.config.join("plugins.json")).unwrap();

    write("1.0");
    engine.install(&source).unwrap();
    assert_eq!(config(), "{\n    \"mine\": {\n        \"enabled\": false\n    }\n}\n");
    engine.set_enabled("mine", true);
    assert_eq!(engine.install(&source).unwrap_err(), "The same version of plugin 'mine' is already installed.");
    write("0.9");
    assert_eq!(engine.install(&source).unwrap_err(), "The newest version of plugin 'mine' is already installed.");
    write("1.1");
    engine.install(&source).unwrap();
    assert!(engine.install("mine.lua".into()).is_err());

    // Another start finds it as it was.
    let mut engine = rig.engine(&[]);
    let plugins = engine.plugins();
    let found = (plugins[0].name.as_str(), plugins[0].version.to_string(), plugins[0].is_enabled);
    assert_eq!((plugins.len(), found), (1, ("Mine", "1.1".to_owned(), true)));
    engine.uninstall("mine").unwrap();
    assert_eq!(engine.uninstall("mine").unwrap_err(), "Plugin 'mine' is not installed.");
    assert!(rig.engine(&[]).plugins().is_empty());
    assert_eq!(config(), "{}\n");
}
