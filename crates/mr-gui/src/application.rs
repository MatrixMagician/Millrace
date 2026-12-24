//! Connects the window to the running session.

use std::sync::Arc;
use std::time::Duration;

use gtk4::prelude::*;
use gtk4::{AlertDialog, Window, gdk, glib};
use mr_config::SettingsStore;
use mr_core::{CoreHandle, Session};

use crate::{Command, MainWindow, icons};

/// The least time between two updates of the window. The engine can report far more often.
const PAUSE: Duration = Duration::from_millis(100);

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

/// Shows the main window. Returns once the session has ended.
pub fn run(core: &CoreHandle, settings: Arc<SettingsStore>, quit: impl Fn() + 'static) {
    let context = glib::MainContext::default();
    let session = core.clone();
    let main = MainWindow::new(settings, move |command| match command {
        Command::Quit => quit(),
        command => {
            let session = session.clone();
            // The new view shows the effect.
            glib::spawn_future_local(async move { session.call(move |session| apply(session, command)).await });
        }
    });
    main.window.present();
    context.block_on(async {
        let mut changes = core.view_changes();
        loop {
            changes.borrow_and_update();
            main.update(&core.view());
            glib::timeout_future(PAUSE).await;
            if changes.changed().await.is_err() {
                break;
            }
        }
    });
    main.window.destroy();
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
        Command::PauseSession => session.pause(),
        Command::ResumeSession => session.resume(),
        Command::UseAlternativeLimits(enabled) => session.use_alternative_limits(enabled),
        Command::Quit => {}
    }
}
