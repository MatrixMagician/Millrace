//! Connects the window to the running session.

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use gtk4::{AlertDialog, Window, gdk, glib};
use mr_config::SettingsStore;
use mr_core::{Addition, CoreHandle, Session, SessionView, TorrentId, tracker_host};
use mr_net::Downloaded;
use tokio::runtime::Handle;
use tokio::sync::mpsc::UnboundedReceiver;

use crate::add_manager::AddManager;
use crate::favicons::{Favicons, Fetched};
use crate::{Command, MainWindow, icons, splash};

/// The least time between two updates of the window. The engine can report far more often.
const PAUSE: Duration = Duration::from_millis(100);
/// In bytes. Upstream has no limit, but any tracker can send what it likes.
const LARGEST_ICON: u64 = 1 << 20;

/// Connects to the display.
pub fn open() -> Result<(), glib::Error> {
    gtk4::init().map_err(|error| glib::Error::new(glib::FileError::Failed, &error.message))?;
    let display = gdk::Display::default();
    display.map_or(Ok(()), |display| icons::install(&display))
}

/// Returns once the user has closed the text.
pub fn show_notice(title: &str, text: &str) {
    let dialog = AlertDialog::builder().message(title).detail(text).buttons(["OK"]).modal(true).build();
    // However the dialog closes, the user has seen it.
    let _ = glib::MainContext::default().block_on(dialog.choose_future(None::<&Window>));
}

/// Shows the main window. Returns once the session has ended. `runtime` is that of the session.
pub fn run(
    core: &CoreHandle,
    settings: Arc<SettingsStore>,
    mut additions: UnboundedReceiver<Addition>,
    runtime: Handle,
    shows_splash: bool,
    quit: impl Fn() + 'static,
) {
    let context = glib::MainContext::default();
    let session = core.clone();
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
    let adding = AddManager::new(core.clone(), Arc::clone(&settings), runtime);
    let manager = Rc::clone(&adding);
    let main = MainWindow::new(settings, core.settings().clone(), move |command| match command {
        Command::Quit => quit(),
        Command::Add(sources) => manager.add(Addition { sources, ..Addition::default() }),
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
        command => {
            let session = session.clone();
            // The new view shows the effect.
            glib::spawn_future_local(async move { session.call(move |session| apply(session, command)).await });
        }
    });
    adding.set_parent(&main.window);
    main.window.present();
    if shows_splash {
        splash::show(&main.window);
    }
    glib::spawn_future_local(async move {
        while let Some(addition) = additions.recv().await {
            adding.add(addition);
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
    main.window.destroy();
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
        Command::MoveInQueue(ids, step) => session.move_in_queue(&ids, step),
        Command::Remove(ids, removes_content) => {
            for id in ids {
                session.remove(id, removes_content);
            }
        }
        Command::PauseSession => session.pause(),
        Command::ResumeSession => session.resume(),
        Command::UseAlternativeLimits(enabled) => session.use_alternative_limits(enabled),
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
        Command::Add(_) | Command::RemoveTracker(_) | Command::Quit => {}
    }
}
