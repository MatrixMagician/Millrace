//! The session against real peers on the loopback interface.

mod backup;
mod control;
mod edit;
mod embedded_tracker;
mod metadata;
mod source;
mod states;
mod tracker_list;
mod url;

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail, ensure};
use mr_config::{Profile, ProfileOptions, SettingsStore, Utf8PathBuf};
use mr_core::{
    AddOptions, CategoryOptions, ContentLayout, Core, CoreConfig, CoreHandle, Event, Identity, Log, OperatingMode,
    Session, StopCondition, Tag, TorrentId, TorrentState, TorrentView,
};
use mr_engine::AddParams;
use mr_net::Downloader;
use mr_swarm::{Fixture, LIMITS, Seed, fixtures};
use tempfile::TempDir;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::timeout;

const PATIENCE: Duration = Duration::from_secs(30);

/// A profile that only talks to this machine.
const SETTINGS: &str = "[Network]
PortForwardingEnabled=false

[BitTorrent]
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
    settings: Arc<SettingsStore>,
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

    async fn launch(&self) -> Result<(Core, Arc<Log>, Arc<SettingsStore>)> {
        let options = ProfileOptions { root: Some(self.path("")), ..ProfileOptions::default() };
        let profile = Arc::new(Profile::open("test", &options)?);
        let settings = Arc::new(SettingsStore::open(profile.settings_path())?);
        let store = Arc::clone(&settings);
        let log = Arc::new(Log::default());
        let identity = Identity { fingerprint: "-MR0100-".to_owned(), user_agent: "Millrace/test".to_owned() };
        let downloader = Downloader::new(Arc::clone(&settings));
        let config =
            CoreConfig { profile, settings, log: Arc::clone(&log), identity, downloader, torrenting_port: None };
        let core = Core::start(config).await?;
        Ok((core, log, store))
    }

    async fn start(&self) -> Result<Running> {
        let (core, log, settings) = self.launch().await?;
        let events = core.handle.subscribe();
        let running = Running { core, events, log, settings };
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

    /// Saves the settings too, as the program does.
    async fn stop(self) -> Result<()> {
        self.core.shut_down().await;
        Ok(self.settings.save()?)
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

    async fn call<T: Send + 'static>(&self, command: impl FnOnce(&mut Session) -> T + Send + 'static) -> Result<T> {
        self.handle().call(command).await.context("no session")
    }

    /// Adds a fixture that is stopped, below `folder`, without its files. Its tracker answers nothing.
    async fn add_stopped(&mut self, rig: &Rig, name: &str, options: AddOptions) -> Result<TorrentId> {
        let torrent = fixture(name).create(rig.path("source").as_std_path(), "http://127.0.0.1:9/announce", None)?;
        let options = AddOptions { stopped: Some(true), ..options };
        Ok(self.add(AddParams::from_torrent(&torrent, LIMITS)?, options).await?.id)
    }

    /// Adds a fixture whose files are all there, and waits until it seeds.
    async fn add_complete(&mut self, rig: &Rig, name: &str) -> Result<TorrentId> {
        let files = rig.path("complete");
        let torrent = fixture(name).create(files.as_std_path(), "http://127.0.0.1:9/announce", None)?;
        let options = AddOptions { save_path: files, ..AddOptions::default() };
        let id = self.add(AddParams::from_torrent(&torrent, LIMITS)?, options).await?.id;
        self.state(id, TorrentState::StalledUploading).await?;
        Ok(id)
    }

    async fn until(&self, id: TorrentId, what: &str, check: impl Fn(&TorrentView) -> bool) -> Result<Arc<TorrentView>> {
        self.wait(what, |handle| handle.view().torrents.get(&id).filter(|torrent| check(torrent)).cloned()).await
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

fn is_empty(path: &Path) -> bool {
    !path.exists() || fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_none())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_download_survives_a_restart() -> Result<()> {
    let source = Seed::start("v1-multi", 0)?;
    let rig = Rig::new("")?;
    let mut running = rig.start().await?;
    let options = AddOptions { tags: [Tag::new("x").context("tag")?].into(), ..AddOptions::default() };
    let added = running.add(source.params()?, options).await?;
    let finished = running.event("finished", |event| matches!(event, Event::TorrentFinished(_)).then_some(())).await;
    finished?;
    let before = running.state(added.id, TorrentState::StalledUploading).await?;
    source.check_files(rig.path("test/downloads").as_std_path(), str::to_owned)?;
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
    let source = Seed::start("magnet-hybrid", 0)?;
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
    source
        .check_files(rig.path("test/downloads").as_std_path(), |path| path.trim_start_matches("multi/").to_owned())?;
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
async fn a_magnet_link_downloads_only_the_files_that_it_selects() -> Result<()> {
    let source = Seed::start("v1-multi", 0)?;
    let rig = Rig::new("")?;
    let mut running = rig.start().await?;
    let link = format!("{}&tr={}&so=2,4", source.magnet()?, source.tracker);
    let id = running.add(AddParams::from_magnet(&link)?, AddOptions::default()).await?.id;
    let torrent = running.state(id, TorrentState::StalledUploading).await?;
    let is_wanted: Vec<_> = torrent.files.iter().map(|file| file.priority > 0).collect();
    assert_eq!(is_wanted, [false, false, true, false, true]);
    running.stop().await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_category_moves_its_torrents() -> Result<()> {
    let source = Seed::start("v2-multi", 0)?;
    let rig = Rig::new(
        "Session\\DisableAutoTMMByDefault=false\nSession\\DisableAutoTMMTriggers\\CategorySavePathChanged=false\n",
    )?;
    let mut running = rig.start().await?;
    let options = AddOptions { category: "films".to_owned(), ..AddOptions::default() };
    let id = running.add(source.params()?, options).await?.id;
    let torrent = running.state(id, TorrentState::StalledUploading).await?;
    assert!(torrent.is_auto_tmm);
    source.check_files(rig.path("test/downloads/films").as_std_path(), str::to_owned)?;

    let target = rig.path("moved");
    let edited = CategoryOptions { save_path: target.clone(), ..CategoryOptions::default() };
    assert_eq!(running.handle().call(|session| session.edit_category("films", edited)).await, Some(true));
    // On one disk the move may be over already.
    let torrent = running.torrent(id)?;
    assert!(torrent.state == TorrentState::Moving || torrent.location == target, "{:?}", torrent.state);
    running.wait("move", |handle| (handle.view().torrents[&id].location == target).then_some(())).await?;
    source.check_files(target.as_std_path(), str::to_owned)?;
    assert!(!rig.path("test/downloads/films/multi/a.bin").exists());

    assert_eq!(running.handle().call(|session| session.remove_category("films")).await, Some(true));
    running
        .wait("move back", |handle| (handle.view().torrents[&id].location == rig.path("test/downloads")).then_some(()))
        .await?;
    source.check_files(rig.path("test/downloads").as_std_path(), str::to_owned)?;
    assert_eq!(running.torrent(id)?.category, "");
    running.core.shut_down().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_conditions_stop_the_torrent() -> Result<()> {
    let magnet = Seed::start("magnet", 0)?;
    let rig = Rig::new("")?;
    let mut running = rig.start().await?;
    let options = AddOptions { stop_condition: Some(StopCondition::MetadataReceived), ..AddOptions::default() };
    let id = running.add(magnet.params()?, options).await?.id;
    running.event("metadata", |event| matches!(event, Event::TorrentMetadataReceived(_)).then_some(())).await?;
    let torrent = running.state(id, TorrentState::StoppedDownloading).await?;
    assert_eq!((torrent.progress, torrent.files.len()), (0.0, 5));
    running.handle().call(move |session| session.start(id, OperatingMode::Forced)).await;
    running.state(id, TorrentState::ForcedUploading).await?;
    magnet.check_files(rig.path("test/downloads").as_std_path(), str::to_owned)?;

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
    // Any change saves the torrent. What it had must be saved with it, although the files are gone.
    let tag = Tag::new("x").context("tag")?;
    running.handle().call(move |session| session.add_tag(id, tag)).await;
    running.core.shut_down().await;
    let saved = AddParams::from_resume_data(&fs::read(rig.backup(id, "fastresume"))?, LIMITS)?;
    ensure!(saved.has_pieces(), "the saved torrent lost its progress");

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

/// Upstream's default: a new path is for new torrents. Files that are in place stay there.
#[tokio::test(flavor = "multi_thread")]
async fn a_changed_or_removed_category_leaves_files_in_place() -> Result<()> {
    let source = Seed::start("v1-multi", 0)?;
    let rig =
        Rig::new("Session\\DisableAutoTMMByDefault=false\nSession\\DisableAutoTMMTriggers\\CategoryChanged=true\n")?;
    let mut running = rig.start().await?;
    let films = rig.path("films");
    let options = CategoryOptions { save_path: films.clone(), ..CategoryOptions::default() };
    running.handle().call(|session| session.add_category("films", options)).await;
    let options = AddOptions { category: "films".to_owned(), ..AddOptions::default() };
    let id = running.add(source.params()?, options).await?.id;
    running.state(id, TorrentState::StalledUploading).await?;
    // Somebody else's file, where a category without a path of its own would put the torrent.
    let other = rig.path("test/downloads/films/multi/a.bin");
    fs::create_dir_all(other.parent().context("a parent")?)?;
    fs::write(&other, "keep")?;

    let removed = running.handle().call(|session| session.remove_category("films")).await;
    let torrent = running.torrent(id)?;
    assert_eq!((removed, torrent.is_auto_tmm, &torrent.save_path), (Some(true), false, &films));
    assert_eq!((&torrent.state, torrent.category.as_str()), (&TorrentState::StalledUploading, ""));

    running.handle().call(|session| session.add_category("shows", CategoryOptions::default())).await;
    running.handle().call(move |session| session.set_category(id, "shows") && session.set_auto_tmm(id, true)).await;
    let shows = rig.path("test/downloads/shows");
    running.wait("move", |handle| (handle.view().torrents[&id].location == shows).then_some(())).await?;
    let edited = CategoryOptions { save_path: rig.path("new"), ..CategoryOptions::default() };
    running.handle().call(|session| session.edit_category("shows", edited)).await;
    let torrent = running.torrent(id)?;
    assert_eq!((torrent.is_auto_tmm, &torrent.save_path, &torrent.location), (false, &shows, &shows));
    source.check_files(shows.as_std_path(), str::to_owned)?;
    assert_eq!(fs::read(&other)?, b"keep");
    running.core.shut_down().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_removed_subcategory_hands_its_torrents_to_the_parent() -> Result<()> {
    let rig = Rig::new("Session\\DisableAutoTMMByDefault=false\n")?;
    let mut running = rig.start().await?;
    let torrent = fixture("v1").create(rig.root.path(), "http://127.0.0.1:9/announce", None)?;
    let options = AddOptions { category: "films/old".to_owned(), stopped: Some(true), ..AddOptions::default() };
    let id = running.add(AddParams::from_torrent(&torrent, LIMITS)?, options).await?.id;
    assert_eq!(running.handle().call(|session| session.remove_category("films/old")).await, Some(true));
    assert_eq!(running.torrent(id)?.category, "films");
    assert_eq!(running.torrent(id)?.save_path, rig.path("test/downloads/films"));
    running.core.shut_down().await;
    Ok(())
}

/// Each change saves the torrent, and a save that returns while metadata is handled used to start
/// the handling again.
#[tokio::test(flavor = "multi_thread")]
async fn changes_while_metadata_arrives_do_no_harm() -> Result<()> {
    let source = Seed::start("magnet", 0)?;
    let rig = Rig::new("")?;
    let mut running = rig.start().await?;
    let id = running.add(source.params()?, AddOptions::default()).await?.id;
    let tag = Tag::new("x").context("tag")?;
    while running.torrent(id)?.state != TorrentState::StalledUploading {
        let tag = tag.clone();
        running.handle().call(move |session| session.add_tag(id, tag.clone()) && session.remove_tag(id, &tag)).await;
    }
    assert!(!running.log_text().contains("Failed to reload"), "{}", running.log_text());
    running.handle().call(move |session| session.remove(id, true)).await;
    running.wait("deletion", |_| running.log_text().contains("Torrent content removed").then_some(())).await?;
    assert!(!rig.path("test/downloads/multi").exists());
    running.core.shut_down().await;
    let mut received = 0;
    while let Some(event) = running.events.recv().await {
        received += i32::from(matches!(event, Event::TorrentMetadataReceived(_)));
    }
    assert_eq!(received, 1);
    Ok(())
}

/// Leaves 300 torrents behind, enough to look at the session while it restores them.
async fn save_magnets(rig: &Rig) -> Result<()> {
    let mut running = rig.start().await?;
    for number in 0..300_u64 {
        let magnet = format!("magnet:?xt=urn:btih:{:040x}", (number + 1) * 2_654_435_761);
        let options = AddOptions { to_queue_top: Some(true), ..AddOptions::default() };
        running.add(AddParams::from_magnet(&magnet)?, options).await?;
    }
    running.core.shut_down().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn the_restore_tells_how_far_it_is() -> Result<()> {
    let rig = Rig::new("")?;
    save_magnets(&rig).await?;
    let core = rig.launch().await?.0;
    let mut events = core.handle.subscribe();
    let mut seen = vec![0];
    let restored = async {
        loop {
            let view = core.handle.view();
            if seen.last() != Some(&view.restore_progress) {
                seen.push(view.restore_progress);
            }
            match events.try_recv() {
                Ok(Event::Restored) => return,
                _ => tokio::task::yield_now().await,
            }
        }
    };
    timeout(PATIENCE, restored).await?;
    let view = core.handle.view();
    assert_eq!((view.is_restored, view.restore_progress, view.torrents.len()), (true, 100, 300));
    assert!(seen.is_sorted() && seen.iter().any(|percent| (1..100).contains(percent)), "{seen:?}");
    core.shut_down().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_during_the_restore_keeps_the_queue() -> Result<()> {
    let rig = Rig::new("")?;
    save_magnets(&rig).await?;
    let queue = rig.path("test/data/BT_backup/queue");
    let before = fs::read_to_string(&queue)?;
    assert_eq!(before.lines().count(), 300);

    let core = rig.launch().await?.0;
    while core.handle.view().torrents.len() < 20 {
        tokio::task::yield_now().await;
    }
    assert!(!core.handle.view().is_restored, "the restore was too fast for this test");
    core.shut_down().await;
    assert_eq!(fs::read_to_string(&queue)?, before);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hybrid_torrent_added_by_both_hashes_becomes_one() -> Result<()> {
    let source = Seed::start("magnet-hybrid", 0)?;
    let rig = Rig::new("")?;
    let mut running = rig.start().await?;
    let hashes = AddParams::from_torrent(&source.torrent, LIMITS)?.info().info_hashes;
    let hex = |bytes: &[u8]| bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
    for topic in [format!("btih:{}", hex(&hashes.v1)), format!("btmh:1220{}", hex(&hashes.v2))] {
        let magnet = format!("magnet:?xt=urn:{topic}&x.pe=127.0.0.1:{}", source.port);
        running.add(AddParams::from_magnet(&magnet)?, AddOptions::default()).await?;
    }
    let id = TorrentId::new(&hashes);
    running.state(id, TorrentState::StalledUploading).await?;
    assert_eq!(running.handle().view().torrents.len(), 1);
    source.check_files(rig.path("test/downloads").as_std_path(), str::to_owned)?;
    running.core.shut_down().await;
    Ok(())
}
