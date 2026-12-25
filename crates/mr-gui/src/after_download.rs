//! What the window does when downloads finish. Ported from upstream's `application.cpp` and `shutdownconfirmdialog.cpp`.

use std::borrow::Cow;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::prelude::*;
use gtk4::{AlertDialog, CheckButton, Image, Label, Orientation, Window, glib};
use mr_config::{SettingsStore, Utf8PathBuf};
use mr_core::{AddOptions, Addition, CoreHandle, Event, LogKind, TorrentView};
use mr_desktop::PowerAction;

use crate::add_manager::AddManager;
use crate::dialogs::{add_buttons, new_dialog};
use crate::icons;
use crate::notices::Notices;
use crate::texts::{Phrase, fill, phrase, tr};

const EXITS: &str = "Preferences/Downloads/AutoShutDownqBTOnCompletion";
const SUSPENDS: &str = "Preferences/Downloads/AutoSuspendOnCompletion";
const HIBERNATES: &str = "Preferences/Downloads/AutoHibernateOnCompletion";
const REBOOTS: &str = "Preferences/Downloads/AutoRebootOnCompletion";
const SHUTS_DOWN: &str = "Preferences/Downloads/AutoShutDownOnCompletion";
/// The entries of the menu, their names and their settings. At most one of them is on.
pub const CHOICES: [(Phrase, &str, &str); 5] = [
    (phrase("MainWindow", "&Exit qBittorrent", ""), "exit", EXITS),
    (phrase("MainWindow", "&Suspend System", ""), "suspend", SUSPENDS),
    (phrase("MainWindow", "&Hibernate System", ""), "hibernate", HIBERNATES),
    (phrase("MainWindow", "&Reboot System", ""), "reboot", REBOOTS),
    (phrase("MainWindow", "Sh&utdown System", ""), "shutdown", SHUTS_DOWN),
];
const SKIPS_QUESTION: &str = "ShutdownConfirmDlg/DontConfirmAutoExit";
const IGNORES_INNER_TORRENTS: &str = "Preferences/Advanced/DisableRecursiveDownload";
/// In seconds.
const COUNTDOWN: u32 = 15;

/// Ends the program, and then does something with the computer if there is an action.
pub type Quit = Rc<dyn Fn(Option<PowerAction>)>;

/// Runs until the session ends. Nothing happens for the saved torrents while they return.
pub async fn follow_downloads(
    core: CoreHandle,
    settings: Arc<SettingsStore>,
    adding: Rc<AddManager>,
    window: Window,
    notices: Rc<Notices>,
    quit: Quit,
) {
    let mut events = core.subscribe();
    // The answer shows that the subscription is in place, so `Restored` is in the view or still to come.
    core.call(|_| ()).await;
    let mut is_restored = core.view().is_restored;
    let is_asking = Rc::new(Cell::new(false));
    while let Some(event) = events.recv().await {
        if is_restored {
            notices.tell(&event);
        }
        match event {
            Event::Restored => is_restored = true,
            Event::TorrentFinished(torrent) if is_restored && !settings.get(IGNORES_INNER_TORRENTS, false) => {
                let files = inner_torrents(&torrent);
                if !files.is_empty() {
                    let (settings, adding) = (Arc::clone(&settings), Rc::clone(&adding));
                    glib::spawn_future_local(offer(core.clone(), settings, adding, window.clone(), torrent, files));
                }
            }
            Event::AllTorrentsFinished if is_restored => match wanted(&settings) {
                Some(None) if settings.get(SKIPS_QUESTION, false) => quit(None),
                Some(action) if !is_asking.replace(true) => {
                    confirm(&window, &settings, action, Rc::clone(&is_asking), Rc::clone(&quit));
                }
                _ => {}
            },
            _ => {}
        }
    }
}

/// What the user wants once all downloads have finished. Only the program ends if there is no action.
fn wanted(settings: &SettingsStore) -> Option<Option<PowerAction>> {
    let choices = [
        (SUSPENDS, Some(PowerAction::Suspend)),
        (HIBERNATES, Some(PowerAction::Hibernate)),
        (SHUTS_DOWN, Some(PowerAction::ShutDown)),
        (REBOOTS, Some(PowerAction::Reboot)),
        (EXITS, None),
    ];
    choices.into_iter().find(|(key, _)| settings.get(key, false)).map(|(_, action)| action)
}

/// The torrent files among the content.
fn inner_torrents(torrent: &TorrentView) -> Vec<Utf8PathBuf> {
    let is_torrent = |path: &&mr_config::Utf8Path| path.as_str().to_ascii_lowercase().ends_with(".torrent");
    let paths = torrent.files.iter().map(|file| &*file.path).filter(is_torrent);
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
    let text =
        tr("Application", "The torrent '%1' contains .torrent files, do you want to proceed with their downloads?");
    let text = fill(&text, &[name]);
    let question =
        AlertDialog::builder().message(tr("Application", "Recursive download confirmation")).detail(text).modal(true);
    let answers = [tr("TransferListModel", "Yes"), tr("TransferListModel", "No"), tr("Application", "Never")];
    let question = question.buttons(answers.map(Cow::into_owned)).default_button(0).cancel_button(1).build();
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

/// Goes ahead after a while unless the user cancels.
fn confirm(
    parent: &Window,
    settings: &Arc<SettingsStore>,
    action: Option<PowerAction>,
    is_asking: Rc<Cell<bool>>,
    quit: Quit,
) {
    let (title, news, button) = match action {
        None => (
            tr("ShutdownConfirmDialog", "Exit confirmation"),
            tr("ShutdownConfirmDialog", "qBittorrent will now exit."),
            tr("ShutdownConfirmDialog", "E&xit Now"),
        ),
        Some(PowerAction::ShutDown) => (
            tr("ShutdownConfirmDialog", "Shutdown confirmation"),
            tr("ShutdownConfirmDialog", "The computer is going to shutdown."),
            tr("ShutdownConfirmDialog", "&Shutdown Now"),
        ),
        Some(PowerAction::Suspend) => (
            tr("ShutdownConfirmDialog", "Suspend confirmation"),
            tr("ShutdownConfirmDialog", "The computer is going to enter suspend mode."),
            tr("ShutdownConfirmDialog", "&Suspend Now"),
        ),
        Some(PowerAction::Hibernate) => (
            tr("ShutdownConfirmDialog", "Hibernate confirmation"),
            tr("ShutdownConfirmDialog", "The computer is going to enter hibernation mode."),
            tr("ShutdownConfirmDialog", "&Hibernate Now"),
        ),
        Some(PowerAction::Reboot) => (
            tr("ShutdownConfirmDialog", "Reboot confirmation"),
            tr("ShutdownConfirmDialog", "The computer is going to reboot."),
            tr("ShutdownConfirmDialog", "&Reboot Now"),
        ),
    };
    let (window, content) = new_dialog(parent, &title);
    let text = move |seconds: u32| {
        let rest = tr("ShutdownConfirmDialog", "You can cancel the action within %1 seconds.");
        format!("{news}\n{}", fill(&rest, &[&seconds.to_string()]))
    };
    let label = Label::builder().label(text(COUNTDOWN)).xalign(0.0).build();
    let message = gtk4::Box::new(Orientation::Horizontal, 12);
    message.append(&Image::builder().icon_name(icons::name("dialog-warning")).pixel_size(32).build());
    message.append(&label);
    content.append(&message);
    let never_again =
        CheckButton::builder().label(tr("ShutdownConfirmDialog", "Don't show again")).visible(action.is_none()).build();
    content.append(&never_again);
    let (cancel, accept) = add_buttons(&window, &content, &button);
    accept.set_use_underline(true);

    let (settings, closed) = (Arc::clone(settings), window.downgrade());
    accept.connect_clicked(move |_| {
        settings.set(SKIPS_QUESTION, &never_again.is_active());
        if action.is_some() {
            // The next downloads must not do it again.
            for key in [SHUTS_DOWN, SUSPENDS, HIBERNATES, REBOOTS] {
                settings.set(key, &false);
            }
        }
        closed.upgrade().inspect(Window::close);
        quit(action);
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
            path: mr_config::Utf8Path::new(path).into(),
            size: 1,
            priority: 1,
            progress: 1.0,
            disk_path: mr_config::Utf8Path::new(path).into(),
            engine_index: 0,
        };
        torrent.files = Arc::from([file("a/b.torrent"), file("a/C.TORRENT"), file("a/torrent"), file("a.torrent.txt")]);
        assert_eq!(inner_torrents(&torrent), ["/downloads/a/b.torrent", "/downloads/a/C.TORRENT"]);
    }
}
