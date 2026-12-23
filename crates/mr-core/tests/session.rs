//! The session against real peers on the loopback interface.

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail, ensure};
use mr_config::{Profile, ProfileOptions, SettingsStore, Utf8Path, Utf8PathBuf};
use mr_core::{
    AddOptions, CategoryOptions, ContentLayout, Core, CoreConfig, CoreHandle, Event, Identity, Log, OperatingMode,
    StopCondition, Tag, TorrentId, TorrentState, TorrentView,
};
use mr_engine::{AddParams, DiskIo, TorrentEvent, TorrentKey};
use mr_swarm::{Fixture, LIMITS, Peer, Tracker, fixtures};
use tempfile::TempDir;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::timeout;

const PATIENCE: Duration = Duration::from_secs(30);

/// A profile that only talks to this machine.
const SETTINGS: &str = "[BitTorrent]
Session\\InterfaceAddress=127.0.0.1
Session\\Port=0
Session\\DHTEnabled=false
Session\\LSDEnabled=false
Session\\MultiConnectionsPerIp=true
Session\\RefreshInterval=100
";

struct Rig {
    root: TempDir,
}

struct Running {
    core: Core,
    events: UnboundedReceiver<Event>,
    log: Arc<Log>,
}

impl Rig {
    fn new(extra: &str) -> Result<Self> {
        let rig = Self { root: tempfile::tempdir()? };
        let config = rig.path("test/config");
        fs::create_dir_all(&config)?;
        fs::write(config.join("test.conf"), format!("{SETTINGS}{extra}"))?;
        Ok(rig)
    }

    fn path(&self, name: &str) -> Utf8PathBuf {
        Utf8PathBuf::from_path_buf(self.root.path().join(name)).expect("a UTF-8 path")
    }

    fn backup(&self, id: TorrentId, extension: &str) -> Utf8PathBuf {
        self.path(&format!("test/data/BT_backup/{id}.{extension}"))
    }

    async fn start(&self) -> Result<Running> {
        let options = ProfileOptions { root: Some(self.path("")), ..ProfileOptions::default() };
        let profile = Arc::new(Profile::open("test", &options)?);
        let settings = Arc::new(SettingsStore::open(profile.settings_path())?);
        let log = Arc::new(Log::default());
        let identity = Identity { fingerprint: "-MR0100-".to_owned(), user_agent: "Millrace/test".to_owned() };
        let core =
            Core::start(CoreConfig { profile, settings, log: Arc::clone(&log), identity, torrenting_port: None })
                .await?;
        let events = core.handle.subscribe();
        let running = Running { core, events, log };
        running.wait("restore", |handle| handle.view().is_restored.then_some(())).await?;
        Ok(running)
    }
}

impl Running {
    fn handle(&self) -> &CoreHandle {
        &self.core.handle
    }

    async fn wait<T>(&self, what: &str, mut check: impl FnMut(&CoreHandle) -> Option<T>) -> Result<T> {
        let poll = async {
            loop {
                if let Some(found) = check(self.handle()) {
                    return found;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        timeout(PATIENCE, poll).await.map_err(|_| anyhow!("no {what}. Log:\n{}", self.log_text()))
    }

    fn log_text(&self) -> String {
        self.log.since(None).into_iter().map(|message| message.text + "\n").collect()
    }

    async fn event<T>(&mut self, what: &str, mut pick: impl FnMut(Event) -> Option<T>) -> Result<T> {
        let search = async {
            while let Some(event) = self.events.recv().await {
                if let Some(found) = pick(event) {
                    return Some(found);
                }
            }
            None
        };
        match timeout(PATIENCE, search).await {
            Ok(Some(found)) => Ok(found),
            _ => bail!("no {what} event. Log:\n{}", self.log_text()),
        }
    }

    async fn add(&mut self, source: AddParams, options: AddOptions) -> Result<Arc<TorrentView>> {
        self.handle().call(move |session| session.add_torrent(source, &options)).await.context("no session")??;
        self.event("added", |event| match event {
            Event::TorrentAdded(torrent) => Some(Ok(torrent)),
            Event::AddTorrentFailed { reason, .. } => Some(Err(anyhow!("not added: {reason}"))),
            _ => None,
        })
        .await?
    }

    fn torrent(&self, id: TorrentId) -> Result<Arc<TorrentView>> {
        self.handle().view().torrents.get(&id).cloned().with_context(|| format!("no torrent {id}"))
    }

    async fn state(&self, id: TorrentId, state: TorrentState) -> Result<Arc<TorrentView>> {
        let check =
            |handle: &CoreHandle| handle.view().torrents.get(&id).filter(|torrent| torrent.state == state).cloned();
        self.wait(state.as_str(), check).await.map_err(|error| {
            let actual = self.torrent(id).map(|torrent| torrent.state);
            anyhow!("{id} is {actual:?}: {error}")
        })
    }
}

fn fixture(name: &str) -> Fixture {
    fixtures().find(|fixture| fixture.name == name).expect("a known fixture")
}

/// Another peer that has the fixture's files, and the torrent to get them with.
struct Source {
    fixture: Fixture,
    torrent: Vec<u8>,
    tracker: String,
    _peer: Peer,
    _files: TempDir,
}

/// Blocking.
fn source(name: &str) -> Result<Source> {
    let fixture = fixture(name);
    let files = tempfile::tempdir()?;
    let tracker = Tracker::start()?.url;
    let torrent = fixture.create(files.path(), &tracker, None)?;
    let mut peer = Peer::start(DiskIo::Default)?;
    let key = TorrentKey::new(1).context("keys start at 1")?;
    peer.add(AddParams::from_torrent(&torrent, LIMITS)?, key, files.path())?
        .map_err(|failure| anyhow!("{failure:?}"))?;
    peer.wait_for_event("seeding", key, |event| matches!(event, TorrentEvent::Finished).then_some(()))?;
    peer.wait_for_event("tracker reply", key, |event| matches!(event, TorrentEvent::TrackerReply(_)).then_some(()))?;
    Ok(Source { fixture, torrent, tracker, _peer: peer, _files: files })
}

impl Source {
    fn params(&self) -> Result<AddParams> {
        self.fixture.params(&self.torrent, &self.tracker)
    }

    fn check_files(&self, root: &Utf8Path) -> Result<()> {
        self.check_files_named(root, |path| path.to_owned())
    }

    fn check_files_named(&self, root: &Utf8Path, name: impl Fn(&str) -> String) -> Result<()> {
        for (path, expected) in self.fixture.files() {
            let path = root.join(name(path));
            ensure!(fs::read(&path).with_context(|| path.to_string())? == expected, "{path} differs");
        }
        Ok(())
    }
}

fn is_empty(path: &Path) -> bool {
    !path.exists() || fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_none())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_download_survives_a_restart() -> Result<()> {
    let source = source("v1-multi")?;
    let rig = Rig::new("")?;
    let mut running = rig.start().await?;
    let options = AddOptions { tags: [Tag::new("x").context("tag")?].into(), ..AddOptions::default() };
    let added = running.add(source.params()?, options).await?;
    let finished = running.event("finished", |event| matches!(event, Event::TorrentFinished(_)).then_some(())).await;
    finished?;
    let before = running.state(added.id, TorrentState::StalledUploading).await?;
    source.check_files(&rig.path("test/downloads"))?;
    running.core.shut_down().await;

    let running = rig.start().await?;
    let after = running.state(added.id, TorrentState::StalledUploading).await?;
    assert_eq!((&after.name, &after.tags, &after.save_path), (&before.name, &before.tags, &before.save_path));
    assert_eq!((after.progress, after.was_finished), (1.0, true));
    assert_eq!(after.status.added_time, before.status.added_time);
    assert!(running.log_text().contains("Restored torrent. Torrent: \"multi\""));
    assert!(!running.log_text().contains("Torrent download finished"), "{}", running.log_text());
    running.core.shut_down().await;
    Ok(())
}

/// The answer to a command comes after the view that shows its effect.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_is_visible_as_soon_as_it_is_confirmed() -> Result<()> {
    let rig = Rig::new("Session\\RefreshInterval=60000\n")?;
    let mut running = rig.start().await?;
    let torrent = fixture("v1").create(rig.root.path(), "http://127.0.0.1:9/announce", None)?;
    let options = AddOptions { stopped: Some(true), save_path: rig.path("elsewhere"), ..AddOptions::default() };
    let id = running.add(AddParams::from_torrent(&torrent, LIMITS)?, options).await?.id;
    for number in 0..200 {
        let name = format!("c{number}");
        let category = name.clone();
        let changed = running.handle().call(move |session| {
            session.add_category(&category, CategoryOptions::default()) && session.set_category(id, &category)
        });
        assert_eq!(changed.await, Some(true));
        assert_eq!(running.torrent(id)?.category, name);
    }
    running.core.shut_down().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_magnet_link_changes_its_id_and_lays_out_its_files() -> Result<()> {
    let source = source("magnet-hybrid")?;
    let rig = Rig::new("Session\\AddExtensionToIncompleteFiles=true\nSession\\TempPathEnabled=true\n")?;
    let mut running = rig.start().await?;
    let options = AddOptions { content_layout: Some(ContentLayout::NoSubfolder), ..AddOptions::default() };
    let added = running.add(source.params()?, options).await?;
    let (id, previous) = running
        .event("new ID", |event| match event {
            Event::TorrentIdChanged { torrent, previous } => Some((torrent.id, previous)),
            _ => None,
        })
        .await?;
    assert_eq!(previous, added.id);
    assert_eq!(id, TorrentId::new(&AddParams::from_torrent(&source.torrent, LIMITS)?.info().info_hashes));
    running.event("finished", |event| matches!(event, Event::TorrentFinished(_)).then_some(())).await?;
    let torrent = running.state(id, TorrentState::StalledUploading).await?;
    assert_eq!(torrent.location, rig.path("test/downloads"));
    source.check_files_named(&rig.path("test/downloads"), |path| path.trim_start_matches("multi/").to_owned())?;
    assert!(is_empty(rig.path("test/downloads/temp").as_std_path()));
    assert!(running.torrent(previous).is_err());
    running.core.shut_down().await;
    assert!(rig.backup(id, "fastresume").exists() && rig.backup(id, "torrent").exists());
    assert!(!rig.backup(previous, "fastresume").exists());

    let running = rig.start().await?;
    running.state(id, TorrentState::StalledUploading).await?;
    running.core.shut_down().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_category_moves_its_torrents() -> Result<()> {
    let source = source("v2-multi")?;
    let rig = Rig::new("Session\\DisableAutoTMMByDefault=false\n")?;
    let mut running = rig.start().await?;
    let options = AddOptions { category: "films/old".to_owned(), ..AddOptions::default() };
    let id = running.add(source.params()?, options).await?.id;
    let torrent = running.state(id, TorrentState::StalledUploading).await?;
    assert!(torrent.is_auto_tmm);
    source.check_files(&rig.path("test/downloads/films/old"))?;

    let target = rig.path("moved");
    let edited = CategoryOptions { save_path: target.clone(), ..CategoryOptions::default() };
    assert_eq!(running.handle().call(|session| session.edit_category("films", edited)).await, Some(true));
    assert_eq!(running.torrent(id)?.state, TorrentState::Moving);
    running.wait("move", |handle| (handle.view().torrents[&id].location == target.join("old")).then_some(())).await?;
    source.check_files(&target.join("old"))?;
    assert!(!rig.path("test/downloads/films/old/multi/a.bin").exists());

    assert_eq!(running.handle().call(|session| session.remove_category("films")).await, Some(true));
    running
        .wait("move back", |handle| (handle.view().torrents[&id].location == rig.path("test/downloads")).then_some(()))
        .await?;
    source.check_files(&rig.path("test/downloads"))?;
    assert_eq!(running.torrent(id)?.category, "");
    running.core.shut_down().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_conditions_stop_the_torrent() -> Result<()> {
    let magnet = source("magnet")?;
    let rig = Rig::new("")?;
    let mut running = rig.start().await?;
    let options = AddOptions { stop_condition: Some(StopCondition::MetadataReceived), ..AddOptions::default() };
    let id = running.add(magnet.params()?, options).await?.id;
    running.event("metadata", |event| matches!(event, Event::TorrentMetadataReceived(_)).then_some(())).await?;
    let torrent = running.state(id, TorrentState::StoppedDownloading).await?;
    assert_eq!((torrent.progress, torrent.files.len()), (0.0, 5));
    running.handle().call(move |session| session.start(id, OperatingMode::Forced)).await;
    running.state(id, TorrentState::ForcedUploading).await?;
    magnet.check_files(&rig.path("test/downloads"))?;

    // The files are complete, so the check alone decides the state.
    let other = fixture("v1");
    let torrent = other.create(rig.path("test/downloads").as_std_path(), "http://127.0.0.1:9/announce", None)?;
    let options = AddOptions { stop_condition: Some(StopCondition::FilesChecked), ..AddOptions::default() };
    let id = running.add(AddParams::from_torrent(&torrent, LIMITS)?, options).await?.id;
    let torrent = running.state(id, TorrentState::StoppedUploading).await?;
    assert_eq!((torrent.progress, torrent.stop_condition), (1.0, StopCondition::None));

    // A check of a stopped torrent runs it and stops it again.
    running.handle().call(move |session| session.recheck(id)).await;
    assert_eq!(running.torrent(id)?.state, TorrentState::CheckingResumeData);
    running
        .event("check", |event| matches!(event, Event::TorrentChecked(torrent) if torrent.id == id).then_some(()))
        .await?;
    let torrent = running.state(id, TorrentState::StoppedUploading).await?;
    assert!(torrent.is_stopped);
    running.core.shut_down().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn missing_files_are_reported_and_found_again() -> Result<()> {
    let rig = Rig::new("")?;
    let files = rig.path("files");
    fs::create_dir_all(&files)?;
    let torrent = fixture("v1").create(files.as_std_path(), "http://127.0.0.1:9/announce", None)?;
    let mut running = rig.start().await?;
    let options = AddOptions { save_path: files.clone(), ..AddOptions::default() };
    let id = running.add(AddParams::from_torrent(&torrent, LIMITS)?, options).await?.id;
    running.state(id, TorrentState::StalledUploading).await?;
    running.core.shut_down().await;

    fs::rename(&files, rig.path("away"))?;
    let running = rig.start().await?;
    running.state(id, TorrentState::MissingFiles).await?;
    fs::rename(rig.path("away"), &files)?;
    running.handle().call(move |session| session.start(id, OperatingMode::AutoManaged)).await;
    let torrent = running.state(id, TorrentState::StalledUploading).await?;
    assert_eq!(torrent.progress, 1.0);
    running.core.shut_down().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn removal_deletes_what_it_should() -> Result<()> {
    let rig = Rig::new("")?;
    let mut running = rig.start().await?;
    for delete_content in [false, true] {
        let files = rig.path(&format!("files-{delete_content}"));
        fs::create_dir_all(&files)?;
        let torrent = fixture("v1-multi").create(files.as_std_path(), "http://127.0.0.1:9/announce", None)?;
        fs::write(files.join("multi/other"), "not part of the torrent")?;
        let options = AddOptions { save_path: files.clone(), ..AddOptions::default() };
        let id = running.add(AddParams::from_torrent(&torrent, LIMITS)?, options).await?.id;
        running.state(id, TorrentState::StalledUploading).await?;
        running.wait("saved torrent", |_| rig.backup(id, "fastresume").exists().then_some(())).await?;
        assert_eq!(running.handle().call(move |session| session.remove(id, delete_content)).await, Some(true));
        assert!(running.torrent(id).is_err());
        running.wait("removal", |_| (!rig.backup(id, "fastresume").exists()).then_some(())).await?;
        if delete_content {
            running.wait("deletion", |_| (!files.join("multi/sub").exists()).then_some(())).await?;
            running.wait("log", |_| running.log_text().contains("Torrent content removed").then_some(())).await?;
        }
        assert_eq!(files.join("multi/a.bin").exists(), !delete_content);
        assert!(files.join("multi/other").exists());
    }
    running.core.shut_down().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_duplicate_is_refused_under_either_hash() -> Result<()> {
    let rig = Rig::new("")?;
    let mut running = rig.start().await?;
    let torrent = fixture("hybrid").create(rig.path("").as_std_path(), "http://127.0.0.1:9/announce", None)?;
    let params = AddParams::from_torrent(&torrent, LIMITS)?;
    let v1: String = params.info().info_hashes.v1.iter().map(|byte| format!("{byte:02x}")).collect();
    let options = AddOptions { stopped: Some(true), ..AddOptions::default() };
    running.add(params.clone(), options.clone()).await?;
    for source in [params, AddParams::from_magnet(&format!("magnet:?xt=urn:btih:{v1}"))?] {
        let options = options.clone();
        let result = running.handle().call(move |session| session.add_torrent(source, &options)).await;
        assert!(matches!(result, Some(Err(mr_core::AddError::Duplicate(_)))), "{result:?}");
        running.event("duplicate", |event| matches!(event, Event::DuplicateTorrent { .. }).then_some(())).await?;
    }
    assert_eq!(running.handle().view().torrents.len(), 1);
    running.core.shut_down().await;
    Ok(())
}
