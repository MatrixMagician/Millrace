//! Connects the window to the running session.

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use gtk4::{AlertDialog, Window, gdk, glib};
use mr_config::{SettingsStore, Utf8Path, Utf8PathBuf};
use mr_core::{
    Addition, CategoryOptions, CoreHandle, LogKind, PeerView, Session, SessionView, TorrentId, count_by_source,
    tracker_host, valid_file_name,
};
use mr_desktop::{Desktop, Notifier, PowerAction, SleepInhibitor};
use mr_engine::TorrentFlags;
use mr_net::{Countries, Downloaded, Downloader, HostNames};
use tokio::runtime::Handle;
use tokio::sync::mpsc::UnboundedReceiver;

use crate::add_manager::AddManager;
use crate::after_download::{Quit, follow_downloads};
use crate::appearance::{apply_color_scheme, apply_theme};
use crate::favicons::{Favicons, Fetched};
use crate::loading_dialog::show_loading;
use crate::lua_plugins_dialog::PluginEngine;
use crate::notices::Notices;
use crate::peers_tab::{RESOLVES_COUNTRIES, RESOLVES_HOST_NAMES};
use crate::sleep::keep_awake;
use crate::texts::{choose_language, follow_direction, tr};
use crate::tray::Tray;
use crate::{
    Answer, Command, Edit, MainWindow, OptionsEngine, Peer, Question, RssEngine, SearchEngine, TorrentOptions, icons,
    splash,
};

/// The least time between two updates of the window. The engine can report far more often.
const PAUSE: Duration = Duration::from_millis(100);
/// The time between two looks at the log and the settings, which do not change with the session.
const LOG_PAUSE: Duration = Duration::from_millis(250);
/// How long the end of the program waits for the desktop.
const LAST_WAIT: Duration = Duration::from_secs(5);
/// In bytes. Upstream has no limit, but any tracker can send what it likes.
const LARGEST_ICON: u64 = 1 << 20;
/// The same for a list of trackers.
const LARGEST_LIST: u64 = 10 << 20;

/// What the window asks about the addresses of peers.
pub struct Lookups {
    pub countries: Countries,
    pub host_names: HostNames,
}

/// The parts of the program besides the session.
pub struct Engines {
    pub lookups: Lookups,
    pub search: SearchEngine,
    pub rss: RssEngine,
    pub options: OptionsEngine,
    pub plugins: PluginEngine,
    pub desktop: Desktop,
}

/// Connects to the display.
pub fn open() -> Result<(), glib::Error> {
    // The desktop finds the entry of a window by this name.
    glib::set_prgname(Some(mr_desktop::ID));
    gtk4::init().map_err(|error| glib::Error::new(glib::FileError::Failed, &error.message))?;
    let display = gdk::Display::default();
    display.map_or(Ok(()), |display| icons::install(&display))
}

/// Returns once the user has closed the text.
pub fn show_notice(title: &str, text: &str) {
    follow_direction();
    let dialog = AlertDialog::builder().message(title).detail(text).buttons(["OK"]).modal(true).build();
    // However the dialog closes, the user has seen it.
    let _ = glib::MainContext::default().block_on(dialog.choose_future(None::<&Window>));
}

/// Shows the main window. Returns once the session has ended. The runtime of the engines is that of the session.
///
/// `quit` gets what to do with the computer once the program has ended.
pub fn run(
    core: &CoreHandle,
    settings: Arc<SettingsStore>,
    mut additions: UnboundedReceiver<Addition>,
    engines: Engines,
    shows_splash: bool,
    quit: impl Fn(Option<PowerAction>) + 'static,
) {
    let context = glib::MainContext::default();
    choose_language(&settings);
    apply_color_scheme(&settings);
    for warning in apply_theme(&settings) {
        core.log().add(LogKind::Warning, warning);
    }
    let Engines { lookups, search, rss, options, plugins, desktop } = engines;
    let session = core.clone();
    let runtime = search.runtime.clone();
    let (notifier, inhibitor) = {
        let _guard = runtime.enter();
        (Notifier::new(&desktop), Arc::new(SleepInhibitor::new(&desktop, Arc::clone(&search.log))))
    };
    let (notifier, mut clicks) = notifier;
    let notices = Rc::new(Notices::new(notifier, Arc::clone(&settings)));
    let waking = glib::spawn_future_local(keep_awake(core.clone(), Arc::clone(&settings), Arc::downgrade(&inhibitor)));
    let (downloader, network) = (core.downloader().clone(), runtime.clone());
    let favicons = Favicons::new(Arc::clone(&settings), move |url| -> Fetched {
        let downloader = downloader.clone();
        let download = network.spawn(async move { downloader.download(&url, LARGEST_ICON).await });
        Box::pin(async move {
            match download.await {
                Ok(Ok(Downloaded::Data(data))) => Some(data),
                _ => None,
            }
        })
    });
    let (exporting, ending, showing) = (runtime.clone(), runtime.clone(), runtime.clone());
    let adding = AddManager::new(core.clone(), Arc::clone(&settings), runtime);
    let manager = Rc::clone(&adding);
    let (ask, mut questions) = tokio::sync::mpsc::unbounded_channel();
    let answers =
        Rc::new(Answers { core: core.clone(), settings: Arc::clone(&settings), lookups, runtime: exporting.clone() });
    let quit: Quit = Rc::new(quit);
    let (exit, own_settings) = (Rc::clone(&quit), Arc::clone(&settings));
    let told = Rc::clone(&notices);
    let main = MainWindow::new(settings, core.settings().clone(), move |command| match command {
        Command::Quit => quit(None),
        Command::Notify(title, text) => told.show(&title, &text),
        Command::ShowInFolder(path) => {
            let (desktop, session) = (desktop.clone(), session.clone());
            exporting.spawn(async move {
                if let Err(error) = desktop.show_in_folder(&path).await {
                    session.log().add(LogKind::Warning, error.to_string());
                }
            });
        }
        // The receiver ends with the window.
        Command::Ask(question) => drop(ask.send(question)),
        Command::Add(sources) => manager.add(Addition { sources, ..Addition::default() }),
        Command::AddFound(source, skips_dialog) => {
            manager.add(Addition { sources: vec![source], skips_dialog, ..Addition::default() });
        }
        Command::RemoveTracker(host) => {
            let (session, found) = (session.clone(), trackers_of(&session.view(), &host));
            glib::spawn_future_local(async move {
                let remove = move |session: &mut Session| {
                    for (id, urls) in found {
                        session.remove_trackers(id, &urls);
                    }
                };
                session.call(remove).await
            });
        }
        Command::Ban(addresses) => {
            let session = session.clone();
            glib::spawn_future_local(async move {
                let banned = addresses.clone();
                session.call(move |session| banned.into_iter().for_each(|address| session.ban(address))).await;
                for address in addresses {
                    session.log().add(LogKind::Normal, format!("Peer \"{address}\" is manually banned"));
                }
            });
        }
        Command::Export(ids, folder) => {
            let export = exporting.spawn(export(session.clone(), ids, folder));
            glib::spawn_future_local(async move {
                if export.await.unwrap_or(false) {
                    return;
                }
                let text = tr(
                    "TransferListWidget",
                    "Errors occurred when exporting .torrent files. Check execution log for details.",
                );
                AlertDialog::builder()
                    .message(tr("TransferListWidget", "Export .torrent file error"))
                    .detail(text)
                    .build()
                    .show(None::<&Window>);
            });
        }
        command => {
            let session = session.clone();
            // The new view shows the effect.
            glib::spawn_future_local(async move { session.call(move |session| apply(session, command)).await });
        }
    });
    main.offer_search(search);
    main.offer_rss(rss);
    main.offer_options(options);
    main.offer_plugins(plugins);
    adding.set_parent(&main.window);
    let tray = Tray::new(&main, Arc::clone(&own_settings), showing);
    main.start();
    if shows_splash {
        splash::show(&main.window);
    }
    let parent: Window = main.window.clone().upcast();
    let (restoring, stop) = (core.clone(), Rc::clone(&exit));
    let progress = move || {
        let view = restoring.view();
        (!view.is_restored).then_some(view.restore_progress)
    };
    let loading = glib::spawn_future_local(show_loading(parent.clone(), progress, move || stop(None)));
    let finishing = follow_downloads(core.clone(), own_settings, Rc::clone(&adding), parent, notices, exit);
    let finishing = glib::spawn_future_local(finishing);
    let clicked = main.clone();
    glib::spawn_future_local(async move {
        while clicks.recv().await.is_some() {
            clicked.activate();
        }
    });
    let answered = main.clone();
    let answering = glib::spawn_future_local(async move {
        while let Some(question) = questions.recv().await {
            let (answers, answered) = (Rc::clone(&answers), answered.clone());
            // A download can take long, and must not hold up the others.
            glib::spawn_future_local(async move { answered.answer(answers.find(question).await) });
        }
    });
    let shown = main.clone();
    glib::spawn_future_local(async move {
        while let Some(addition) = additions.recv().await {
            if addition.sources.is_empty() {
                // The user has started the program once more.
                shown.activate();
            }
            adding.add(addition);
        }
    });
    let (logging, log) = (main.clone(), core.clone());
    let logging = glib::spawn_future_local(async move {
        loop {
            logging.update_log(log.log());
            logging.configure();
            tray.update();
            glib::timeout_future(LOG_PAUSE).await;
        }
    });
    context.block_on(async {
        let mut changes = core.view_changes();
        loop {
            changes.borrow_and_update();
            main.update(&core.view());
            favicons.update(main.sidebar());
            glib::timeout_future(PAUSE).await;
            if changes.changed().await.is_err() {
                break;
            }
        }
    });
    loading.abort();
    finishing.abort();
    answering.abort();
    logging.abort();
    waking.abort();
    main.window.destroy();
    // Otherwise it would forbid the computer to sleep right after the program. The program does not wait for long.
    if let Some(inhibitor) = Arc::into_inner(inhibitor) {
        let _ = ending.block_on(async { tokio::time::timeout(LAST_WAIT, inhibitor.stop()).await });
    }
}

struct Answers {
    core: CoreHandle,
    settings: Arc<SettingsStore>,
    lookups: Lookups,
    runtime: Handle,
}

impl Answers {
    async fn find(&self, question: Question) -> Answer {
        let core = &self.core;
        match question {
            Question::Pieces(torrent, with_availability) => {
                let downloading = core.downloading_pieces(torrent).await.unwrap_or_default();
                let availability = if with_availability { core.piece_availability(torrent).await } else { None };
                Answer::Pieces { torrent, downloading, availability: availability.unwrap_or_default() }
            }
            Question::Peers(torrent) => {
                let infos = core.peers(torrent).await.unwrap_or_default();
                let view = core.view().torrents.get(&torrent).cloned();
                let peers = view.iter().flat_map(|view| infos.iter().filter_map(|info| PeerView::new(info, view)));
                Answer::Peers { torrent, peers: self.look_up(peers), sources: count_by_source(&infos) }
            }
            Question::AddPeers(id, peers) => {
                let asked = peers.len();
                let connect = move |session: &mut Session| {
                    peers.iter().filter(|peer| session.connect_peer(id, &peer.endpoint())).count()
                };
                Answer::AddedPeers { count: core.call(connect).await.unwrap_or_default(), asked }
            }
            Question::TrackerList(url) => {
                let download = self.runtime.spawn(tracker_list(core.downloader().clone(), url));
                Answer::TrackerList(download.await.unwrap_or_else(|error| Err(error.to_string())))
            }
        }
    }

    fn look_up(&self, peers: impl Iterator<Item = PeerView>) -> Vec<Peer> {
        let with_country = self.settings.get(RESOLVES_COUNTRIES, false);
        let with_host_name = self.settings.get(RESOLVES_HOST_NAMES, false);
        let peers = peers.map(|view| {
            let country = view.ip.filter(|_| with_country).map(|ip| self.lookups.countries.lookup(ip));
            let host_name = view.ip.filter(|_| with_host_name).map(|ip| self.lookups.host_names.resolve(ip));
            Peer { view, country: country.unwrap_or_default(), host_name: host_name.unwrap_or_default() }
        });
        peers.collect()
    }
}

async fn tracker_list(downloader: Downloader, url: String) -> Result<String, String> {
    match downloader.download(&url, LARGEST_LIST).await {
        Ok(Downloaded::Data(data)) => Ok(String::from_utf8_lossy(&data).into_owned()),
        Ok(Downloaded::Magnet(_)) => Err(tr("Net::DownloadHandlerImpl", "Redirected to magnet URI").into_owned()),
        Err(error) => Err(error.to_string()),
    }
}

/// Returns false if a file could not be written. Ported from `TransferListWidget::exportTorrent`.
async fn export(core: CoreHandle, ids: Vec<TorrentId>, folder: Utf8PathBuf) -> bool {
    let mut is_complete = true;
    for id in ids {
        let Some(name) = core.view().torrents.get(&id).map(|torrent| torrent.name.clone()) else { continue };
        let path = free_path(&folder, &valid_file_name(&name));
        let written = match core.export(id).await {
            Some(Ok(data)) => tokio::fs::write(&path, data).await.map_err(|error| error.to_string()),
            Some(Err(error)) => Err(error),
            None => continue,
        };
        if let Err(reason) = written {
            let text = format!(
                "Export .torrent file failed. Torrent: \"{name}\". Save path: \"{path}\". Reason: \"{reason}\""
            );
            core.log().add(LogKind::Warning, text);
            is_complete = false;
        }
    }
    is_complete
}

/// With a number if the name is taken.
fn free_path(folder: &Utf8Path, name: &str) -> Utf8PathBuf {
    let numbered = (1..).map(|number| format!("{name} ({number}).torrent"));
    let mut paths = std::iter::once(format!("{name}.torrent")).chain(numbered).map(|name| folder.join(name));
    paths.find(|path| !path.exists()).unwrap_or_default()
}

/// Returns false if the torrent is gone.
fn edit(session: &mut Session, id: TorrentId, change: &Edit) -> bool {
    match change {
        Edit::Location(path) => session.set_auto_tmm(id, false) && session.set_save_path(id, path),
        Edit::Name(name) => session.rename(id, name),
        Edit::Category(name) => session.set_category(id, name),
        Edit::AddTags(tags) => tags.iter().all(|tag| session.add_tag(id, tag.clone())),
        Edit::RemoveTag(tag) => session.remove_tag(id, tag),
        Edit::ClearTags => session.set_tags(id, &[]),
        Edit::AutoTmm(enabled) => session.set_auto_tmm(id, *enabled),
        Edit::SuperSeeding(enabled) => session.set_super_seeding(id, *enabled),
        Edit::Sequential(enabled) => session.set_sequential_download(id, *enabled),
        Edit::FirstLast(enabled) => session.set_first_last_piece_priority(id, *enabled),
        Edit::Trackers(trackers) => session.replace_trackers(id, trackers),
        Edit::AddTrackers(trackers) => session.add_trackers(id, trackers),
        Edit::RemoveTrackers(urls) => session.remove_trackers(id, urls),
        Edit::WebSeeds { remove, add } => session.remove_url_seeds(id, remove) && session.add_url_seeds(id, add),
        // The dialog has checked the paths, and the session logs what fails later.
        Edit::Files(renames) => renames.iter().all(|(old, new)| session.rename_file(id, old, new).is_ok()),
        Edit::Folder(old, new) => session.rename_folder(id, old, new).is_ok(),
        Edit::Priorities(priorities) => session.prioritize_files(id, priorities),
        Edit::Recheck => session.recheck(id),
        Edit::Reannounce => session.reannounce(id, None),
        Edit::Announce { urls, dht } => session.reannounce(id, Some(urls)) && (!dht || session.announce_to_dht(id)),
        Edit::Options(options) => set_options(session, id, options),
        Edit::FlushCache => session.flush_cache(id),
    }
}

/// Ported from `TorrentOptionsDialog::accept`, with its order.
fn set_options(session: &mut Session, id: TorrentId, options: &TorrentOptions) -> bool {
    let Some(share_limits) = session.share_limits(id) else { return false };
    if let Some(enabled) = options.auto_tmm {
        session.set_auto_tmm(id, enabled);
    }
    if let Some(path) = &options.save_path {
        session.set_save_path(id, path);
    }
    if let Some(path) = &options.download_path {
        session.set_download_path(id, path);
    }
    if let Some(category) = &options.category {
        // Does nothing for one that exists.
        session.add_category(category, CategoryOptions::default());
        session.set_category(id, category);
    }
    session.set_torrent_limits(id, options.download_limit, options.upload_limit);
    session.set_share_limits(id, options.share_limits.or(share_limits));
    for (source, disables) in [
        (TorrentFlags::DISABLE_DHT, options.disables_dht),
        (TorrentFlags::DISABLE_PEX, options.disables_pex),
        (TorrentFlags::DISABLE_LSD, options.disables_lsd),
    ] {
        if let Some(disables) = disables {
            session.set_peer_source_disabled(id, source, disables);
        }
    }
    if let Some(enabled) = options.sequential {
        session.set_sequential_download(id, enabled);
    }
    if let Some(enabled) = options.first_last {
        session.set_first_last_piece_priority(id, enabled);
    }
    true
}

/// The URLs with that host, for every torrent that has any.
fn trackers_of(view: &SessionView, host: &str) -> Vec<(TorrentId, Vec<String>)> {
    let torrents = view.torrents.values().map(|torrent| {
        let urls = torrent.trackers.iter().map(|tracker| &tracker.url);
        (torrent.id, urls.filter(|url| tracker_host(url) == host).cloned().collect::<Vec<_>>())
    });
    torrents.filter(|(_, urls)| !urls.is_empty()).collect()
}

fn apply(session: &mut Session, command: Command) {
    match command {
        // A torrent that is gone in the meantime needs nothing.
        Command::Start(ids, mode) => {
            for id in ids {
                session.start(id, mode);
            }
        }
        Command::Stop(ids) => {
            for id in ids {
                session.stop(id);
            }
        }
        Command::Edit(ids, change) => {
            for id in ids {
                edit(session, id, &change);
            }
        }
        Command::MoveInQueue(ids, step) => session.move_in_queue(&ids, step),
        Command::Remove(ids, removes_content) => {
            for id in ids {
                session.remove(id, removes_content);
            }
        }
        Command::PauseSession => session.pause(),
        Command::ResumeSession => session.resume(),
        Command::UseAlternativeLimits(enabled) => session.use_alternative_limits(enabled),
        Command::LimitSpeed(limits) => {
            session.set_speed_limits(limits.is_alternative, limits.download, limits.upload);
        }
        Command::AddCategory(name, options) => {
            session.add_category(&name, options);
        }
        Command::EditCategory(name, options) => {
            session.edit_category(&name, options);
        }
        Command::RemoveCategories(names) => {
            // One may be gone already, together with the category above it.
            for name in names {
                session.remove_category(&name);
            }
        }
        Command::AddTag(tag) => {
            session.create_tag(&tag);
        }
        Command::RemoveTags(tags) => {
            for tag in tags {
                session.delete_tag(&tag);
            }
        }
        // These are not for the session itself.
        Command::Add(_)
        | Command::AddFound(..)
        | Command::Ask(_)
        | Command::Ban(_)
        | Command::Export(..)
        | Command::RemoveTracker(_)
        | Command::Notify(..)
        | Command::ShowInFolder(_)
        | Command::Quit => {}
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use mr_config::{Profile, ProfileOptions, SettingsStore, Utf8PathBuf};
    use mr_core::{AddOptions, Core, CoreConfig, CoreHandle, Identity, PeerAddress, ShareLimits, Tag, TorrentView};
    use mr_engine::{AddParams, TorrentFlags, TrackerSpec};
    use mr_net::{Reporter, Services, Sites};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::runtime::Handle;

    use super::{Answers, Lookups, apply, export};
    use crate::{Answer, ChosenLimits, Command, Edit, Question, TorrentOptions};

    const SETTINGS: &str = "[Network]\nPortForwardingEnabled=false\n\n[BitTorrent]\n\
        Session\\InterfaceAddress=127.0.0.1\nSession\\Port=0\nSession\\DHTEnabled=false\nSession\\LSDEnabled=false\n";

    async fn wait_until(core: &CoreHandle, what: &str, is_done: impl Fn(&TorrentView) -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !core.view().torrents.values().any(|torrent| is_done(torrent)) {
            assert!(Instant::now() < end, "{what}: {:?}", core.view().torrents);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn edits_reach_the_session() {
        let folder = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::try_from(folder.path().to_owned()).unwrap();
        std::fs::create_dir_all(root.join("test/config")).unwrap();
        std::fs::write(root.join("test/config/test.conf"), SETTINGS).unwrap();
        let options = ProfileOptions { root: Some(root.clone()), ..ProfileOptions::default() };
        let profile = Arc::new(Profile::open("test", &options).unwrap());
        let settings = Arc::new(SettingsStore::open(profile.settings_path()).unwrap());
        let config = CoreConfig {
            profile,
            settings: Arc::clone(&settings),
            log: Arc::default(),
            identity: Identity { fingerprint: "-MR0100-".to_owned(), user_agent: "Millrace/test".to_owned() },
            downloader: mr_net::Downloader::new(settings),
            torrenting_port: None,
        };
        let core = Core::start(config).await.unwrap();
        let handle = core.handle.clone();
        assert!(handle.restored().await);

        let mut data = b"d4:infod5:filesld6:lengthi5e4:pathl5:a.txteed6:lengthi7e4:pathl5:b.txteee".to_vec();
        data.extend(b"4:name1:t12:piece lengthi16384e6:pieces20:aaaaaaaaaaaaaaaaaaaaee");
        let params = AddParams::from_torrent(&data, handle.settings().load_limits()).unwrap();
        let options = AddOptions { stopped: Some(true), save_path: root.join("first"), ..AddOptions::default() };
        handle.call(move |session| session.add_torrent(params, &options).is_ok()).await.filter(|added| *added).unwrap();
        wait_until(&handle, "added", |torrent| torrent.files.len() == 2).await;
        let id = *handle.view().torrents.keys().next().unwrap();

        let tag = |name: &str| Tag::new(name).unwrap();
        let tracker = TrackerSpec { url: "http://127.0.0.1:9/announce".to_owned(), tier: 0 };
        let edits = [
            Edit::Name("a/b".to_owned()),
            Edit::Category("films".to_owned()),
            Edit::AddTags(vec![tag("x"), tag("y")]),
            Edit::RemoveTag(tag("x")),
            Edit::Sequential(true),
            Edit::FirstLast(true),
            Edit::Trackers(vec![tracker]),
            Edit::Files(vec![("t/a.txt".into(), "t/c.txt".into())]),
            Edit::Location(root.join("second")),
        ];
        let add = Command::AddCategory("films".to_owned(), Default::default());
        for command in [add].into_iter().chain(edits.map(|edit| Command::Edit(vec![id], edit))) {
            handle.call(move |session| apply(session, command)).await.unwrap();
        }
        wait_until(&handle, "edited", |torrent| {
            let flags = TorrentFlags::from_bits_retain(torrent.status.flags);
            torrent.name == "a/b"
                && torrent.category == "films"
                && torrent.tags == [tag("y")].into()
                && flags.contains(TorrentFlags::SEQUENTIAL_DOWNLOAD)
                && torrent.has_first_last_piece_priority
                && torrent.trackers.len() == 1
                && torrent.files[0].path.as_str() == "t/c.txt"
                && torrent.save_path == root.join("second")
        })
        .await;
        for edit in [Edit::ClearTags, Edit::Category(String::new()), Edit::AutoTmm(true)] {
            handle.call(move |session| apply(session, Command::Edit(vec![id], edit))).await.unwrap();
        }
        wait_until(&handle, "reset", |torrent| {
            // A move that still runs would make the session drop one of the next two.
            let has_moved = torrent.location == torrent.save_path;
            torrent.tags.is_empty() && torrent.category.is_empty() && torrent.is_auto_tmm && has_moved
        })
        .await;

        let options = TorrentOptions {
            auto_tmm: Some(false),
            save_path: Some(root.join("third")),
            download_path: Some(root.join("incomplete")),
            category: Some("new/one".to_owned()),
            upload_limit: Some(2048),
            share_limits: ChosenLimits { ratio: Some(2.0), ..ChosenLimits::default() },
            disables_pex: Some(true),
            sequential: Some(false),
            ..TorrentOptions::default()
        };
        for edit in [Edit::Options(Box::new(options)), Edit::FlushCache] {
            handle.call(move |session| apply(session, Command::Edit(vec![id], edit))).await.unwrap();
        }
        wait_until(&handle, "options", |torrent| {
            let flags = TorrentFlags::from_bits_retain(torrent.status.flags);
            !torrent.is_auto_tmm
                && torrent.save_path == root.join("third")
                && torrent.download_path == root.join("incomplete")
                && torrent.category == "new/one"
                && (torrent.download_limit, torrent.upload_limit) == (0, 2048)
                && torrent.share_limits == ShareLimits { ratio: 2.0, ..ShareLimits::default() }
                && flags.contains(TorrentFlags::DISABLE_PEX)
                && !flags.contains(TorrentFlags::SEQUENTIAL_DOWNLOAD)
                && torrent.has_first_last_piece_priority
        })
        .await;

        for edit in [Edit::Priorities(vec![0, 7]), Edit::Folder("t".into(), "u".into())] {
            handle.call(move |session| apply(session, Command::Edit(vec![id], edit))).await.unwrap();
        }
        wait_until(&handle, "files", |torrent| {
            let files: Vec<_> = torrent.files.iter().map(|file| (file.path.as_str(), file.priority)).collect();
            files == [("u/c.txt", 0), ("u/b.txt", 7)]
        })
        .await;

        let spec = |url: &str, tier| TrackerSpec { url: url.to_owned(), tier };
        let seeds = |urls: &[&str]| urls.iter().map(|url| (*url).to_owned()).collect::<Vec<_>>();
        for edit in [
            Edit::AddTrackers(vec![spec("http://127.0.0.1:9/b", 1), spec("http://127.0.0.1:9/c", 2)]),
            Edit::RemoveTrackers(vec!["http://127.0.0.1:9/announce".to_owned()]),
            Edit::WebSeeds { remove: Vec::new(), add: seeds(&["http://127.0.0.1:9/x", "http://127.0.0.1:9/y"]) },
            Edit::WebSeeds { remove: seeds(&["http://127.0.0.1:9/x"]), add: seeds(&["http://127.0.0.1:9/z"]) },
            Edit::Announce { urls: seeds(&["http://127.0.0.1:9/b"]), dht: true },
        ] {
            handle.call(move |session| apply(session, Command::Edit(vec![id], edit))).await.unwrap();
        }
        wait_until(&handle, "sources", |torrent| {
            let trackers: Vec<_> =
                torrent.trackers.iter().map(|tracker| (tracker.url.as_str(), tracker.tier)).collect();
            trackers == [("http://127.0.0.1:9/b", 1), ("http://127.0.0.1:9/c", 2)]
                && torrent.url_seeds[..] == seeds(&["http://127.0.0.1:9/y", "http://127.0.0.1:9/z"])
        })
        .await;

        let own = Arc::new(SettingsStore::open(root.join("own.conf")).unwrap());
        let (downloader, reporter) = (handle.downloader().clone(), Reporter::new(|_, _| ()));
        let services = Services::new(Arc::clone(&own), downloader, reporter, Sites::default(), root.join("data"));
        let lookups = Lookups { countries: services.countries.clone(), host_names: services.host_names.clone() };
        let answers = Answers { core: handle.clone(), settings: own, lookups, runtime: Handle::current() };
        let none = Answer::Peers { torrent: id, peers: Vec::new(), sources: [(0, 0); 3] };
        assert_eq!(answers.find(Question::Peers(id)).await, none);
        let peer = PeerAddress::parse("127.0.0.1:9").unwrap();
        let added = Answer::AddedPeers { count: 1, asked: 1 };
        assert_eq!(answers.find(Question::AddPeers(id, vec![peer])).await, added);
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/list", server.local_addr().unwrap());
        tokio::spawn(async move {
            let (mut client, _) = server.accept().await.unwrap();
            assert_ne!(client.read(&mut [0; 4096]).await.unwrap(), 0);
            client.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nhttp://a/").await.unwrap();
        });
        let list = Answer::TrackerList(Ok("http://a/".to_owned()));
        assert_eq!(answers.find(Question::TrackerList(url)).await, list);
        let failed = answers.find(Question::TrackerList("http://127.0.0.1:9/".to_owned())).await;
        assert!(matches!(failed, Answer::TrackerList(Err(_))), "{failed:?}");

        // The name is not one for a file, and the second export must not replace the first.
        for _ in 0..2 {
            assert!(export(handle.clone(), vec![id], root.clone()).await);
        }
        for name in ["a_b.torrent", "a_b (1).torrent"] {
            let written = std::fs::read(root.join(name)).unwrap();
            assert!(AddParams::from_torrent(&written, handle.settings().load_limits()).is_ok(), "{name}");
        }
        assert!(!export(handle.clone(), vec![id], root.join("missing")).await);
        core.shut_down().await;
    }
}
