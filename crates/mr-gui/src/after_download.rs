//! What the window does when downloads finish. Ported from upstream's `application.cpp` and `shutdownconfirmdialog.cpp`.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::prelude::*;
use gtk4::{AlertDialog, CheckButton, Image, Label, Orientation, Window, glib};
use mr_config::{SettingsStore, Utf8PathBuf};
use mr_core::{AddOptions, Addition, CoreHandle, Event, LogKind, TorrentView};

use crate::add_manager::AddManager;
use crate::dialogs::{add_buttons, new_dialog};
use crate::icons;

pub const EXITS: &str = "Preferences/Downloads/AutoShutDownqBTOnCompletion";
const SKIPS_QUESTION: &str = "ShutdownConfirmDlg/DontConfirmAutoExit";
const IGNORES_INNER_TORRENTS: &str = "Preferences/Advanced/DisableRecursiveDownload";
/// In seconds.
const COUNTDOWN: u32 = 15;

/// Runs until the session ends. Nothing happens for the saved torrents while they return.
pub async fn follow_downloads(
    core: CoreHandle,
    settings: Arc<SettingsStore>,
    adding: Rc<AddManager>,
    window: Window,
    quit: Rc<dyn Fn()>,
) {
    let mut events = core.subscribe();
    // The answer shows that the subscription is in place, so `Restored` is in the view or still to come.
    core.call(|_| ()).await;
    let mut is_restored = core.view().is_restored;
    let is_asking = Rc::new(Cell::new(false));
    while let Some(event) = events.recv().await {
        match event {
            Event::Restored => is_restored = true,
            Event::TorrentFinished(torrent) if is_restored && !settings.get(IGNORES_INNER_TORRENTS, false) => {
                let files = inner_torrents(&torrent);
                if !files.is_empty() {
                    let (settings, adding) = (Arc::clone(&settings), Rc::clone(&adding));
                    glib::spawn_future_local(offer(core.clone(), settings, adding, window.clone(), torrent, files));
                }
            }
            Event::AllTorrentsFinished if is_restored && settings.get(EXITS, false) => {
                if settings.get(SKIPS_QUESTION, false) {
                    quit();
                } else if !is_asking.replace(true) {
                    confirm_exit(&window, &settings, Rc::clone(&is_asking), Rc::clone(&quit));
                }
            }
            _ => {}
        }
    }
}

/// The torrent files among the content.
fn inner_torrents(torrent: &TorrentView) -> Vec<Utf8PathBuf> {
    let is_torrent = |path: &&Utf8PathBuf| path.as_str().to_ascii_lowercase().ends_with(".torrent");
    let paths = torrent.files.iter().map(|file| &file.path).filter(is_torrent);
    paths.map(|path| torrent.save_path.join(path)).collect()
}

async fn offer(
    core: CoreHandle,
    settings: Arc<SettingsStore>,
    adding: Rc<AddManager>,
    window: Window,
    torrent: Arc<TorrentView>,
    files: Vec<Utf8PathBuf>,
) {
    let name = &torrent.name;
    let text = format!("The torrent '{name}' contains .torrent files, do you want to proceed with their downloads?");
    let question = AlertDialog::builder().message("Recursive download confirmation").detail(text).modal(true);
    let question = question.buttons(["Yes", "No", "Never"]).default_button(0).cancel_button(1).build();
    match question.choose_future(Some(&window)).await {
        // The torrent may be gone by now.
        Ok(0) if core.view().torrents.contains_key(&torrent.id) => {
            for file in &files {
                let text = format!(
                    "Recursive download .torrent file within torrent. Source torrent: \"{name}\". File: \"{file}\""
                );
                core.log().add(LogKind::Normal, text);
            }
            adding.add(Addition {
                sources: files.into_iter().map(Utf8PathBuf::into_string).collect(),
                options: AddOptions { save_path: torrent.save_path.clone(), ..AddOptions::default() },
                skips_dialog: Some(true),
            });
        }
        Ok(2) => settings.set(IGNORES_INNER_TORRENTS, &true),
        _ => {}
    }
}

/// Exits after a while unless the user cancels.
fn confirm_exit(parent: &Window, settings: &Arc<SettingsStore>, is_asking: Rc<Cell<bool>>, quit: Rc<dyn Fn()>) {
    let (window, content) = new_dialog(parent, "Exit confirmation");
    let text = |seconds| format!("Millrace will now exit.\nYou can cancel the action within {seconds} seconds.");
    let label = Label::builder().label(text(COUNTDOWN)).xalign(0.0).build();
    let message = gtk4::Box::new(Orientation::Horizontal, 12);
    message.append(&Image::builder().icon_name(icons::name("dialog-warning")).pixel_size(32).build());
    message.append(&label);
    content.append(&message);
    let never_again = CheckButton::with_label("Don't show again");
    content.append(&never_again);
    let (cancel, accept) = add_buttons(&window, &content, "Exit Now");

    let (settings, closed) = (Arc::clone(settings), window.downgrade());
    accept.connect_clicked(move |_| {
        settings.set(SKIPS_QUESTION, &never_again.is_active());
        closed.upgrade().inspect(Window::close);
        quit();
    });
    let countdown = Cell::new(COUNTDOWN);
    let timer = glib::timeout_add_seconds_local(1, move || {
        countdown.set(countdown.get() - 1);
        label.set_text(&text(countdown.get()));
        if countdown.get() > 0 {
            return glib::ControlFlow::Continue;
        }
        accept.emit_clicked();
        glib::ControlFlow::Break
    });
    let timer = Cell::new(Some(timer));
    window.connect_close_request(move |_| {
        is_asking.set(false);
        // It has ended already if it closes the window.
        let source = timer.take().and_then(|timer| glib::MainContext::default().find_source_by_id(&timer));
        source.inspect(glib::Source::destroy);
        glib::Propagation::Proceed
    });
    window.present();
    cancel.grab_focus();
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use mr_core::FileView;

    use super::inner_torrents;
    use crate::testing::torrent;

    #[test]
    fn torrent_files_are_found_among_the_content() {
        let mut torrent = torrent();
        let file = |path: &str| FileView {
            path: path.into(),
            size: 1,
            priority: 1,
            progress: 1.0,
            disk_path: path.into(),
            engine_index: 0,
        };
        torrent.files = Arc::from([file("a/b.torrent"), file("a/C.TORRENT"), file("a/torrent"), file("a.torrent.txt")]);
        assert_eq!(inner_torrents(&torrent), ["/downloads/a/b.torrent", "/downloads/a/C.TORRENT"]);
    }
}
