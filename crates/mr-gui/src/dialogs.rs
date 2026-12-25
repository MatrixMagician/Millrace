//! The small dialogs of the main window. Ported from upstream's `deletionconfirmationdialog.cpp` and
//! `downloadfromurldialog.cpp`.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::gio::Cancellable;
use gtk4::prelude::*;
use gtk4::{
    AlertDialog, Align, Button, CallbackAction, CheckButton, Entry, Image, Label, NamedAction, Orientation,
    ScrolledWindow, Shortcut, ShortcutController, ShortcutScope, ShortcutTrigger, TextView, Window, glib,
};
use mr_config::SettingsStore;
use mr_core::{Tag, is_link, parse_trackers, without_extension};
use mr_engine::TrackerSpec;

use crate::icons;
use crate::saved_size::keep_size;
use crate::texts::{fill, tr, tr_as};

const REMOVES_CONTENT: &str = "Preferences/General/DeleteTorrentsFilesAsDefault";
const CONFIRMS_TRACKER_REMOVAL: &str = "GUI/ConfirmActions/RemoveTrackerFromAllTorrents";
const CONFIRMS_EXIT: &str = "Preferences/General/ExitConfirm";

pub fn new_dialog(parent: &Window, title: &str) -> (Window, gtk4::Box) {
    let content = gtk4::Box::new(Orientation::Vertical, 12);
    content.set_margin_top(12);
    content.set_margin_bottom(12);
    content.set_margin_start(12);
    content.set_margin_end(12);
    let window = Window::builder()
        .title(title)
        .transient_for(parent)
        .modal(true)
        .destroy_with_parent(true)
        .child(&content)
        .build();
    // GTK 4.14 keeps the parent of a closed window that something still holds, and uses it even when it is gone.
    window.connect_unrealize(|window| window.set_transient_for(None::<&Window>));
    close_on_escape(&window);
    (window, content)
}

/// Runs when the window closes, to let go of what may hold the window itself. `connect_destroy` is too late for that,
/// because GTK only sends the signal once nobody holds the window any more.
pub fn when_closed(window: &Window, run: impl FnOnce() + 'static) {
    let run = Cell::new(Some(run));
    window.connect_unrealize(move |_| {
        if let Some(run) = run.take() {
            run();
        }
    });
}

/// Unless something inside the window uses the key, such as a name that is being edited.
pub fn close_on_escape(window: &Window) {
    let escape = ShortcutTrigger::parse_string("Escape");
    let controller = ShortcutController::new();
    controller.add_shortcut(Shortcut::new(escape, Some(NamedAction::new("window.close"))));
    window.add_controller(controller);
}

pub fn add_shortcut(window: &Window, shortcut: Shortcut) {
    let controller = ShortcutController::new();
    controller.set_scope(ShortcutScope::Global);
    controller.add_shortcut(shortcut);
    window.add_controller(controller);
}

/// Upstream takes the buttons of most questions from Qt, so these come from dialogs that name their own.
pub fn yes() -> Cow<'static, str> {
    tr("PropertiesWidget", "Yes")
}

pub fn no() -> Cow<'static, str> {
    tr("PropertiesWidget", "No")
}

pub fn close() -> Cow<'static, str> {
    tr("PluginsDialog", "Close")
}

/// Appends the buttons to cancel and to accept, and returns them.
pub fn add_buttons(window: &Window, content: &gtk4::Box, accept: &str) -> (Button, Button) {
    let buttons = gtk4::Box::builder().spacing(6).halign(Align::End).build();
    let (cancel, accept) = (Button::with_label("Cancel"), Button::with_label(accept));
    let closed = window.downgrade();
    cancel.connect_clicked(move |_| {
        closed.upgrade().inspect(Window::close);
    });
    buttons.append(&accept);
    buttons.append(&cancel);
    content.append(&buttons);
    (cancel, accept)
}

/// Asks before torrents go. `on_accept` gets whether their files go too.
pub fn confirm_removal(
    parent: &Window,
    settings: &Arc<SettingsStore>,
    (count, name): (usize, &str),
    removes_content: bool,
    on_accept: impl Fn(bool) + 'static,
) {
    let (window, content) = new_dialog(parent, &tr("DeletionConfirmationDialog", "Remove torrent(s)"));
    let question = if count == 1 {
        let question = tr_as(
            "DeletionConfirmationDialog",
            "Are you sure you want to remove '%1' from the transfer list?",
            "Are you sure you want to remove 'ubuntu-linux-iso' from the transfer list?",
        );
        fill(&question, &[name])
    } else {
        let question = tr_as(
            "DeletionConfirmationDialog",
            "Are you sure you want to remove these %1 torrents from the transfer list?",
            "Are you sure you want to remove these 5 torrents from the transfer list?",
        );
        fill(&question, &[&count.to_string()])
    };
    let text = gtk4::Box::new(Orientation::Horizontal, 12);
    text.append(&Image::builder().icon_name(icons::name("dialog-warning")).pixel_size(32).build());
    text.append(&Label::builder().label(question).wrap(true).max_width_chars(60).build());
    content.append(&text);

    let choice = gtk4::Box::new(Orientation::Horizontal, 6);
    let remember = Button::builder()
        .child(&Image::from_icon_name(&icons::name("object-locked")))
        .tooltip_text(tr("DeletionConfirmationDialog", "Remember choice"))
        .sensitive(false)
        .build();
    let is_checked = removes_content || settings.get(REMOVES_CONTENT, false);
    let check = CheckButton::builder()
        .label(tr("DeletionConfirmationDialog", "Also remove the content files"))
        .active(is_checked)
        .build();
    choice.append(&remember);
    choice.append(&check);
    content.append(&choice);

    let label = |is_checked| {
        if is_checked {
            tr("DeletionConfirmationDialog", "Remove torrent and content")
        } else {
            tr("DeletionConfirmationDialog", "Remove torrent")
        }
    };
    let (cancel, accept) = add_buttons(&window, &content, &label(is_checked));
    let (store, saved, button) = (Arc::clone(settings), remember.clone(), accept.clone());
    check.connect_toggled(move |check| {
        saved.set_sensitive(check.is_active() != store.get(REMOVES_CONTENT, false));
        button.set_label(&label(check.is_active()));
    });
    let (store, chosen) = (Arc::clone(settings), check.clone());
    remember.connect_clicked(move |remember| {
        store.set(REMOVES_CONTENT, &chosen.is_active());
        remember.set_sensitive(false);
    });
    let closed = window.downgrade();
    accept.connect_clicked(move |_| {
        on_accept(check.is_active());
        closed.upgrade().inspect(Window::close);
    });
    gtk4::prelude::GtkWindowExt::set_focus(&window, Some(&cancel));
    window.present();
}

/// Lets the user choose among the tags that are `known` and add new ones. Ported from `torrenttagsdialog.cpp`.
pub fn choose_tags(
    parent: &Window,
    settings: &Arc<SettingsStore>,
    known: &BTreeSet<Tag>,
    chosen: &BTreeSet<Tag>,
    on_accept: impl Fn(BTreeSet<Tag>) + 'static,
) {
    let (window, content) = new_dialog(parent, &tr("TorrentTagsDialog", "Torrent Tags"));
    keep_size(&window, settings, "TorrentTagsDialog", (300, 360));
    let list = gtk4::Box::new(Orientation::Vertical, 4);
    let checks: Rc<RefCell<Vec<(Tag, CheckButton)>>> = Rc::default();
    let (shown, all) = (list.clone(), Rc::clone(&checks));
    let add = move |tag: &Tag, is_chosen| {
        let check = CheckButton::builder().label(tag.as_str()).active(is_chosen).build();
        shown.append(&check);
        all.borrow_mut().push((tag.clone(), check));
    };
    for tag in known.union(chosen) {
        add(tag, chosen.contains(tag));
    }
    content.append(&ScrolledWindow::builder().child(&list).vexpand(true).has_frame(true).build());
    let new_tag = Entry::builder().placeholder_text(tr("TorrentTagsDialog", "Add tag")).hexpand(true).build();
    let plus = Button::with_label("+");
    let line = gtk4::Box::new(Orientation::Horizontal, 6);
    line.append(&new_tag);
    line.append(&plus);
    content.append(&line);

    let (typed, existing, closed) = (new_tag.clone(), Rc::clone(&checks), window.downgrade());
    plus.connect_clicked(move |_| {
        let text = typed.text();
        let problem = match Tag::new(&text) {
            None => {
                let text = fill(&tr("TorrentTagsDialog", "Tag name '%1' is invalid."), &[&text]);
                (tr("TorrentTagsDialog", "Invalid tag name"), text)
            }
            Some(tag) if existing.borrow().iter().any(|(known, _)| *known == tag) => (
                tr("TorrentTagsDialog", "Tag exists"),
                tr("TorrentTagsDialog", "Tag name already exists.").into_owned(),
            ),
            Some(tag) => {
                add(&tag, true);
                return typed.set_text("");
            }
        };
        let alert = AlertDialog::builder().message(problem.0).detail(problem.1).modal(true).build();
        alert.show(closed.upgrade().as_ref());
    });
    new_tag.connect_activate(move |_| plus.emit_clicked());
    let (_, accept) = add_buttons(&window, &content, "OK");
    let closed = window.downgrade();
    accept.connect_clicked(move |_| {
        let checks = checks.borrow();
        on_accept(checks.iter().filter(|(_, check)| check.is_active()).map(|(tag, _)| tag.clone()).collect());
        closed.upgrade().inspect(Window::close);
    });
    window.present();
}

/// Asks for a new name. The part before the extension is selected if it `is_file`.
pub fn ask_for_name(parent: &Window, name: &str, is_file: bool, on_accept: impl Fn(&str) + 'static) {
    let stem = if is_file { without_extension(name.into()).as_str() } else { name };
    let selected = i32::try_from(stem.chars().count()).unwrap_or(-1);
    ask_for_text(
        parent,
        (&tr("TorrentContentWidget", "Renaming"), &tr("TorrentContentWidget", "New name:")),
        name,
        selected,
        move |_, name| {
            on_accept(name);
            true
        },
    );
}

/// Asks for a new name of a torrent.
pub fn ask_for_new_name(parent: &Window, name: &str, on_accept: impl Fn(&str) + 'static) {
    ask_for_text(
        parent,
        (&tr("TransferListWidget", "Rename"), &tr("TransferListWidget", "New name:")),
        name,
        -1,
        move |_, name| {
            on_accept(name);
            true
        },
    );
}

/// Ported from `TransferListWidget::askTagsForSelection`.
pub fn ask_for_tags(parent: &Window, on_accept: impl Fn(Vec<Tag>) + 'static) {
    ask_for_text(
        parent,
        (&tr("TransferListWidget", "Add tags"), &tr("TransferListWidget", "Comma-separated tags:")),
        "",
        0,
        move |window, text| {
            let mut tags = Vec::new();
            for name in text.trim().split(',').filter(|name| !name.is_empty()) {
                let Some(tag) = Tag::new(name) else {
                    let detail = fill(&tr("TransferListWidget", "Tag name: '%1' is invalid"), &[name.trim()]);
                    AlertDialog::builder()
                        .message(tr("TransferListWidget", "Invalid tag"))
                        .detail(detail)
                        .modal(true)
                        .build()
                        .show(Some(window));
                    return false;
                };
                tags.push(tag);
            }
            if !tags.is_empty() {
                on_accept(tags);
            }
            true
        },
    );
}

/// Lets the user edit trackers as text. Ported from `trackerentriesdialog.cpp`.
pub fn edit_trackers(
    parent: &Window,
    settings: &Arc<SettingsStore>,
    trackers: &[TrackerSpec],
    on_accept: impl Fn(Vec<TrackerSpec>) + 'static,
) {
    let (window, content) = new_dialog(parent, &tr("TrackerEntriesDialog", "Edit trackers"));
    keep_size(&window, settings, "TrackerEntriesDialog", (506, 500));
    let hint = tr(
        "TrackerEntriesDialog",
        "One tracker URL per line.\n\n- You can split the trackers into groups by inserting blank lines.\n- All trackers within the same group will belong to the same tier.\n- The group on top will be tier 0, the next group tier 1 and so on.\n- Below will show the common subset of trackers of the selected torrents.",
    );
    content.append(&Label::builder().label(hint).wrap(true).xalign(0.0).build());
    let text = TextView::builder().monospace(true).build();
    text.buffer().set_text(&trackers_to_text(trackers));
    content.append(&ScrolledWindow::builder().child(&text).vexpand(true).has_frame(true).build());
    let (_, accept) = add_buttons(&window, &content, "OK");
    let closed = window.downgrade();
    accept.connect_clicked(move |_| {
        let buffer = text.buffer();
        on_accept(parse_trackers(&buffer.text(&buffer.start_iter(), &buffer.end_iter(), false)));
        closed.upgrade().inspect(Window::close);
    });
    window.present();
}

/// An empty line ends a tier.
fn trackers_to_text(trackers: &[TrackerSpec]) -> String {
    let last = trackers.iter().map(|tracker| tracker.tier).max().unwrap_or(0);
    let tier = |tier: u8| {
        let urls = trackers.iter().filter(|tracker| tracker.tier == tier).map(|tracker| format!("{}\n", tracker.url));
        urls.collect::<String>()
    };
    (0..=last).map(tier).collect::<Vec<_>>().join("\n")
}

/// Asks for a tag that is not among the `known` ones. Ported from `TagFilterWidget::addTag`.
pub fn ask_for_tag(parent: &Window, known: Vec<String>, on_accept: impl Fn(Tag) + 'static) {
    ask_for_text(
        parent,
        (&tr("TagFilterWidget", "Add tag"), &tr("TagFilterWidget", "Tag:")),
        "",
        0,
        move |window, text| {
            let problem = match Tag::new(text) {
                None if text.trim().is_empty() => return true,
                None => {
                    let text = fill(&tr("TagFilterWidget", "Tag name '%1' is invalid"), &[text]);
                    (tr("TagFilterWidget", "Invalid tag name"), text)
                }
                Some(tag) if known.iter().any(|name| name == tag.as_str()) => (
                    tr("TagFilterWidget", "Tag exists"),
                    tr("TagFilterWidget", "Tag name already exists.").into_owned(),
                ),
                Some(tag) => {
                    on_accept(tag);
                    return true;
                }
            };
            AlertDialog::builder().message(problem.0).detail(problem.1).modal(true).build().show(Some(window));
            false
        },
    );
}

/// How wide a field has to be to show all of `text`, in characters of the usual width.
fn needed_chars(field: &Entry, text: &str) -> i32 {
    let usual = field.pango_context().metrics(None, None).approximate_char_width().max(1);
    field.create_pango_layout(Some(text)).size().0 / usual + 1
}

/// The dialog is wide enough for `text` and closes once `on_accept` returns true. Ported from
/// `autoexpandabledialog.cpp`.
pub fn ask_for_text(
    parent: &Window,
    (title, label): (&str, &str),
    text: &str,
    selected: i32,
    on_accept: impl Fn(&Window, &str) -> bool + 'static,
) {
    let (window, content) = new_dialog(parent, title);
    content.append(&Label::builder().label(label).xalign(0.0).build());
    let entry = Entry::builder().text(text).activates_default(true).width_chars(50).build();
    entry.set_max_width_chars(needed_chars(&entry, text));
    content.append(&entry);
    let (_, accept) = add_buttons(&window, &content, "OK");
    window.set_default_widget(Some(&accept));
    let (typed, asking) = (entry.clone(), window.downgrade());
    accept.connect_clicked(move |_| {
        let Some(window) = asking.upgrade() else { return };
        if on_accept(&window, &typed.text()) {
            window.close();
        }
    });
    window.present();
    entry.grab_focus();
    entry.select_region(0, selected);
}

/// Asks before a tracker goes from every torrent. Ported from `TrackersFilterWidget::onRemoveTrackerTriggered`.
pub fn confirm_tracker_removal(
    parent: &Window,
    settings: &Arc<SettingsStore>,
    host: &str,
    on_accept: impl Fn() + 'static,
) {
    if !settings.get(CONFIRMS_TRACKER_REMOVAL, true) {
        return on_accept();
    }
    let (window, content) = new_dialog(parent, &tr("TrackersFilterWidget", "Removal confirmation"));
    let question =
        fill(&tr("TrackersFilterWidget", "Are you sure you want to remove tracker \"%1\" from all torrents?"), &[host]);
    content.append(&Label::builder().label(question).wrap(true).max_width_chars(60).xalign(0.0).build());
    let never_again = CheckButton::with_label(&tr("TrackersFilterWidget", "Don't ask me again."));
    content.append(&never_again);
    let (cancel, accept) = add_buttons(&window, &content, &yes());
    cancel.set_label(&no());
    let (settings, closed) = (Arc::clone(settings), window.downgrade());
    accept.connect_clicked(move |_| {
        if never_again.is_active() {
            settings.set(CONFIRMS_TRACKER_REMOVAL, &false);
        }
        on_accept();
        closed.upgrade().inspect(Window::close);
    });
    gtk4::prelude::GtkWindowExt::set_focus(&window, Some(&cancel));
    window.present();
}

/// Asks before the program ends while torrents transfer. Ported from `MainWindow::closeEvent`.
pub fn confirm_exit(parent: &Window, settings: &Arc<SettingsStore>, on_answer: impl Fn(bool) + 'static) {
    if !settings.get(CONFIRMS_EXIT, true) {
        return on_answer(true);
    }
    let question = AlertDialog::builder()
        .message(tr("MainWindow", "Exiting qBittorrent"))
        .detail(
            tr("MainWindow", "Some files are currently transferring.")
                + "\n"
                + &*tr("MainWindow", "Are you sure you want to quit qBittorrent?"),
        )
        .buttons([&*tr("MainWindow", "&No"), &*tr("MainWindow", "&Yes"), &*tr("MainWindow", "&Always Yes")])
        .cancel_button(0)
        .default_button(0)
        .modal(true)
        .build();
    let settings = Arc::clone(settings);
    question.choose(Some(parent), None::<&Cancellable>, move |answer| {
        if answer == Ok(2) {
            settings.set(CONFIRMS_EXIT, &false);
        }
        on_answer(matches!(answer, Ok(1 | 2)));
    });
}

/// Asks for links to add. Those in the clipboard are filled in.
pub fn ask_for_links(parent: &Window, settings: &Arc<SettingsStore>, on_accept: impl Fn(Vec<String>) + 'static) {
    let (window, content) = new_dialog(parent, &tr("DownloadFromURLDialog", "Download from URLs"));
    keep_size(&window, settings, "DownloadFromURLDialog", (500, 300));
    let heading = format!("<b>{}</b>", glib::markup_escape_text(&tr("DownloadFromURLDialog", "Add torrent links")));
    content.append(&Label::builder().label(heading).use_markup(true).xalign(0.0).build());
    let text = TextView::new();
    content.append(&ScrolledWindow::builder().child(&text).vexpand(true).has_frame(true).build());
    let hint =
        tr("DownloadFromURLDialog", "One link per line (HTTP links, Magnet links and info-hashes are supported)");
    content.append(&Label::builder().label(hint).wrap(true).xalign(0.0).build());
    let (_, accept) = add_buttons(&window, &content, &tr("DownloadFromURLDialog", "Download"));

    let (typed, closed) = (text.buffer(), window.downgrade());
    let submit = Rc::new(move || {
        let Some(window) = closed.upgrade() else { return };
        let links = unique_lines(&typed.text(&typed.start_iter(), &typed.end_iter(), false));
        if links.is_empty() {
            let warning = AlertDialog::builder()
                .message(tr("DownloadFromURLDialog", "No URL entered"))
                .detail(tr("DownloadFromURLDialog", "Please type at least one URL."));
            warning.modal(true).build().show(Some(&window));
            return;
        }
        on_accept(links);
        window.close();
    });
    let by_keys = Rc::clone(&submit);
    let action = CallbackAction::new(move |_, _| {
        by_keys();
        glib::Propagation::Stop
    });
    add_shortcut(&window, Shortcut::new(ShortcutTrigger::parse_string("<Control>Return"), Some(action)));
    accept.connect_clicked(move |_| submit());

    let (clipboard, buffer) = (window.clipboard(), text.buffer());
    glib::spawn_future_local(async move {
        // The clipboard may hold a picture, or nothing.
        let Ok(Some(copied)) = clipboard.read_text_future().await else { return };
        let links = links_in(&copied);
        // The user may have begun to type.
        if !links.is_empty() && buffer.char_count() == 0 {
            buffer.set_text(&(links.join("\n") + "\n"));
            accept.grab_focus();
        }
    });
    window.present();
}

fn links_in(text: &str) -> Vec<&str> {
    text.lines().map(str::trim).filter(|line| is_link(line)).collect()
}

/// Without empty ones, in their order.
fn unique_lines(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if !lines.iter().any(|known| known == line) {
            lines.push(line.to_owned());
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use mr_core::parse_trackers;
    use mr_engine::TrackerSpec;

    use super::{links_in, trackers_to_text, unique_lines};

    #[test]
    fn links() {
        let hash = "0123456789abcdef0123456789abcdef01234567";
        let text = format!(" https://a/b.torrent \r\n\nsome words\nMAGNET:?xt=1\n{hash}\nfile:///etc/passwd\n");
        assert_eq!(links_in(&text), ["https://a/b.torrent", "MAGNET:?xt=1", hash]);
    }

    #[test]
    fn trackers_keep_their_tiers() {
        let spec = |url: &str, tier| TrackerSpec { url: url.to_owned(), tier };
        let trackers = [spec("http://a/", 0), spec("http://b/", 0), spec("http://c/", 2)];
        let text = trackers_to_text(&trackers);
        assert_eq!(text, "http://a/\nhttp://b/\n\n\nhttp://c/\n");
        assert_eq!(parse_trackers(&text), trackers);
        assert_eq!(trackers_to_text(&[]), "");
    }

    #[test]
    fn lines() {
        assert_eq!(unique_lines("b\n a \n\nb\nA"), ["b", "a", "A"]);
        assert!(unique_lines(" \n").is_empty());
    }
}
