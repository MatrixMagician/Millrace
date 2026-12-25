//! What the menu of the selected torrents does. Ported from upstream's `transferlistwidget.cpp`.

use std::borrow::Cow;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::gio::{Cancellable, File, SimpleAction};
use gtk4::glib::{self, Variant, VariantTy};
use gtk4::prelude::*;
use gtk4::{AlertDialog, DialogError, FileDialog, FileLauncher, Window};
use mr_config::{Utf8Path, Utf8PathBuf};
use mr_core::{Tag, TorrentId, TorrentView, plan_file_rename};
use mr_engine::TrackerSpec;

use crate::batch_rename::rename_files;
use crate::category_dialog::create_category;
use crate::dialogs::{ask_for_new_name, ask_for_tags, edit_trackers};
use crate::main_window::{Command, Inner};
use crate::preview::{has_preview, preview};
use crate::texts::{fill, tr};
use crate::torrent_offer::is_finished;
use crate::torrent_options::{TorrentOptions, ask_for_options};

const CONFIRMS_RECHECK: &str = "Preferences/Advanced/confirmTorrentRecheck";
const CONFIRMS_CLEARING_TAGS: &str = "Preferences/Advanced/confirmRemoveAllTags";
const DOUBLE_CLICK: &str = "Preferences/Downloads/DblClOnTorDl";
const DOUBLE_CLICK_FINISHED: &str = "Preferences/Downloads/DblClOnTorFn";

/// A change to each of some torrents.
#[derive(Clone, Debug, PartialEq)]
pub enum Edit {
    Location(Utf8PathBuf),
    Name(String),
    Category(String),
    AddTags(Vec<Tag>),
    RemoveTag(Tag),
    ClearTags,
    AutoTmm(bool),
    SuperSeeding(bool),
    Sequential(bool),
    FirstLast(bool),
    Trackers(Vec<TrackerSpec>),
    AddTrackers(Vec<TrackerSpec>),
    RemoveTrackers(Vec<String>),
    WebSeeds {
        remove: Vec<String>,
        add: Vec<String>,
    },
    /// Old and new paths.
    Files(Vec<(Utf8PathBuf, Utf8PathBuf)>),
    Folder(Utf8PathBuf, Utf8PathBuf),
    /// One for each file.
    Priorities(Vec<u8>),
    Recheck,
    /// To everything there is.
    Reannounce,
    Announce {
        urls: Vec<String>,
        dht: bool,
    },
    Options(Box<TorrentOptions>),
    /// Before another program reads the files.
    FlushCache,
}

pub fn add_actions(inner: &Rc<Inner>) {
    on(inner, "set-location", None, |inner, _| set_location(inner));
    on(inner, "rename", None, |inner, _| rename(inner));
    on(inner, "manage-content", None, |inner, _| manage_content(inner));
    on(inner, "edit-trackers", None, |inner, _| {
        let torrents = inner.list.selected_torrents();
        let send = sender(inner, &torrents);
        edit_trackers(&inner.window, &inner.settings, &common_trackers(&torrents), move |trackers| {
            send(Edit::Trackers(trackers));
        });
    });
    on(inner, "new-category", None, |inner, _| {
        let (weak, send) = (Rc::downgrade(inner), sender(inner, &inner.list.selected_torrents()));
        let categories = inner.categories.borrow().clone();
        create_category(&inner.window, inner.session.clone(), categories, "", move |name, options| {
            weak.upgrade().inspect(|inner| inner.send(Command::AddCategory(name.clone(), options)));
            send(Edit::Category(name));
        });
    });
    on(inner, "reset-category", None, |inner, _| edit(inner, Edit::Category(String::new())));
    let category = SimpleAction::new_stateful("category", Some(VariantTy::STRING), &"".to_variant());
    connect(inner, &category, |inner, name| edit(inner, Edit::Category(text(name))));
    on(inner, "add-tags", None, |inner, _| {
        let send = sender(inner, &inner.list.selected_torrents());
        ask_for_tags(&inner.window, move |tags| send(Edit::AddTags(tags)));
    });
    on(inner, "clear-tags", None, |inner, _| {
        let question = (
            tr("TransferListWidget", "Remove All Tags"),
            tr("TransferListWidget", "Remove all tags from selected torrents?"),
        );
        confirm(inner, inner.settings.get(CONFIRMS_CLEARING_TAGS, true), question, Edit::ClearTags);
    });
    on(inner, "add-tag", Some(VariantTy::STRING), |inner, name| {
        Tag::new(&text(name)).into_iter().for_each(|tag| edit(inner, Edit::AddTags(vec![tag])));
    });
    on(inner, "remove-tag", Some(VariantTy::STRING), |inner, name| {
        Tag::new(&text(name)).into_iter().for_each(|tag| edit(inner, Edit::RemoveTag(tag)));
    });
    on(inner, "auto-tmm", Some(VariantTy::BOOLEAN), |inner, enabled| {
        let question = (
            tr("TransferListWidget", "Enable automatic torrent management"),
            tr(
                "TransferListWidget",
                "Are you sure you want to enable Automatic Torrent Management for the selected torrent(s)? They may be relocated.",
            ),
        );
        confirm(inner, is_true(enabled), question, Edit::AutoTmm(is_true(enabled)));
    });
    on(inner, "super-seeding", Some(VariantTy::BOOLEAN), |inner, on| edit(inner, Edit::SuperSeeding(is_true(on))));
    on(inner, "sequential", Some(VariantTy::BOOLEAN), |inner, on| edit(inner, Edit::Sequential(is_true(on))));
    on(inner, "first-last", Some(VariantTy::BOOLEAN), |inner, on| edit(inner, Edit::FirstLast(is_true(on))));
    on(inner, "recheck", None, |inner, _| {
        let question = (
            tr("TransferListWidget", "Recheck confirmation"),
            tr("TransferListWidget", "Are you sure you want to recheck the selected torrent(s)?"),
        );
        confirm(inner, inner.settings.get(CONFIRMS_RECHECK, true), question, Edit::Recheck);
    });
    on(inner, "reannounce", None, |inner, _| edit(inner, Edit::Reannounce));
    on(inner, "options", None, |inner, _| {
        let torrents = inner.list.selected_torrents();
        let send = sender(inner, &torrents);
        let categories = inner.categories.borrow().clone();
        ask_for_options(&inner.window, &inner.settings, inner.session.clone(), categories, &torrents, move |options| {
            send(Edit::Options(Box::new(options)));
        });
    });
    on(inner, "preview", None, |inner, _| {
        for torrent in inner.list.selected_torrents() {
            if has_preview(&torrent) {
                preview_file(inner, &torrent);
            } else {
                let text = tr("TransferListWidget", "The selected torrent \"%1\" does not contain previewable files");
                let text = fill(&text, &[&torrent.name]);
                let dialog = AlertDialog::builder()
                    .message(tr("TransferListWidget", "Unable to preview"))
                    .detail(text)
                    .modal(true)
                    .build();
                dialog.show(Some(&inner.window));
            }
        }
    });
    on(inner, "open-folder", None, |inner, _| {
        let mut opened = Vec::new();
        for torrent in inner.list.selected_torrents() {
            let path = shown_path(&torrent);
            if !opened.contains(&path) {
                open_folder(inner, &torrent);
                opened.push(path);
            }
        }
    });
    on(inner, "copy-name", None, |inner, _| copy(inner, "\n", |torrent| Some(torrent.name.clone())));
    on(inner, "copy-hash-v1", None, |inner, _| {
        copy(inner, "\n", |torrent| torrent.hashes.has_v1.then(|| hex(&torrent.hashes.v1)));
    });
    on(inner, "copy-hash-v2", None, |inner, _| {
        copy(inner, "\n", |torrent| torrent.hashes.has_v2.then(|| hex(&torrent.hashes.v2)));
    });
    on(inner, "copy-magnet", None, |inner, _| copy(inner, "\n", |torrent| Some(torrent.magnet_uri())));
    on(inner, "copy-id", None, |inner, _| copy(inner, "\n", |torrent| Some(torrent.id.to_string())));
    on(inner, "copy-comment", None, |inner, _| {
        copy(inner, "\n---------\n", |torrent| Some(torrent.comment.clone()).filter(|text| !text.is_empty()));
    });
    on(inner, "copy-path", None, |inner, _| {
        copy(inner, "\n", |torrent| Some(torrent.content_path().into_string()).filter(|path| !path.is_empty()));
    });
    on(inner, "export", None, |inner, _| export(inner));
}

/// What a double click or the enter key does. Ported from `TransferListWidget::torrentDoubleClicked`.
pub fn activate(inner: &Rc<Inner>) {
    let torrents = inner.list.selected_torrents();
    let [torrent] = &torrents[..] else { return };
    let action = if is_finished(torrent) {
        inner.settings.get(DOUBLE_CLICK_FINISHED, 1)
    } else {
        inner.settings.get(DOUBLE_CLICK, 0)
    };
    match action {
        0 if torrent.is_stopped => inner.run("start"),
        0 => inner.run("stop"),
        2 if has_preview(torrent) => preview_file(inner, torrent),
        1 | 2 => open_folder(inner, torrent),
        4 => {
            // The error is that of an unknown action.
            let _ = inner.window.activate_action("torrent.options", None);
        }
        _ => {}
    }
}

fn on(inner: &Rc<Inner>, name: &str, parameter: Option<&VariantTy>, run: fn(&Rc<Inner>, Option<&Variant>)) {
    connect(inner, &SimpleAction::new(name, parameter), run);
}

fn connect(inner: &Rc<Inner>, action: &SimpleAction, run: fn(&Rc<Inner>, Option<&Variant>)) {
    let weak = Rc::downgrade(inner);
    action.connect_activate(move |_, parameter| {
        let Some(inner) = weak.upgrade() else { return };
        if !inner.list.selected().is_empty() {
            run(&inner, parameter);
        }
    });
    inner.torrent_actions.add_action(action);
}

fn text(parameter: Option<&Variant>) -> String {
    parameter.and_then(Variant::str).unwrap_or_default().to_owned()
}

fn is_true(parameter: Option<&Variant>) -> bool {
    parameter.and_then(Variant::get).unwrap_or(false)
}

fn edit(inner: &Rc<Inner>, change: Edit) {
    inner.send(Command::Edit(inner.list.selected(), change));
}

/// For dialogs. The change is for the torrents that were selected when the dialog opened.
fn sender(inner: &Rc<Inner>, torrents: &[Arc<TorrentView>]) -> impl Fn(Edit) + 'static {
    let ids: Vec<TorrentId> = torrents.iter().map(|torrent| torrent.id).collect();
    let weak = Rc::downgrade(inner);
    move |change| {
        weak.upgrade().inspect(|inner| inner.send(Command::Edit(ids.clone(), change)));
    }
}

fn confirm(inner: &Rc<Inner>, asks: bool, (title, question): (Cow<'_, str>, Cow<'_, str>), change: Edit) {
    if !asks {
        return edit(inner, change);
    }
    let send = sender(inner, &inner.list.selected_torrents());
    let dialog = AlertDialog::builder()
        .message(title)
        .detail(question)
        .buttons([tr("TransferListModel", "No"), tr("TransferListModel", "Yes")].map(Cow::into_owned))
        .cancel_button(0);
    let dialog = dialog.default_button(1).modal(true).build();
    dialog.choose(Some(&inner.window), None::<&Cancellable>, move |answer| {
        if answer == Ok(1) {
            send(change);
        }
    });
}

fn rename(inner: &Rc<Inner>) {
    let torrents = inner.list.selected_torrents();
    let [torrent] = &torrents[..] else { return };
    let send = sender(inner, &torrents);
    ask_for_new_name(&inner.window, &torrent.name, move |name| {
        let name = name.replace("\r\n", " ").replace(['\r', '\n'], " ");
        if !name.is_empty() {
            send(Edit::Name(name));
        }
    });
}

fn manage_content(inner: &Rc<Inner>) {
    let torrents = inner.list.selected_torrents();
    let [torrent] = &torrents[..] else { return };
    let send = sender(inner, &torrents);
    let paths: Vec<_> = torrent.files.iter().map(|file| file.path.to_path_buf()).collect();
    let current = std::cell::RefCell::new(paths.clone());
    rename_files(&inner.window, &inner.settings, paths, &Default::default(), move |new| {
        let mut current = current.borrow_mut();
        let (mut renames, mut failures) = (Vec::new(), Vec::new());
        for (file, path) in new {
            let old = current[*file].clone();
            match plan_file_rename(current.iter().map(|path| path.as_path()), &old, path) {
                Ok((_, path)) => {
                    current[*file] = path.clone();
                    renames.push((old, path));
                }
                Err(message) => failures.push((*file, message)),
            }
        }
        if !renames.is_empty() {
            send(Edit::Files(renames));
        }
        failures
    });
}

/// Those that every torrent has in the same tier.
fn common_trackers(torrents: &[Arc<TorrentView>]) -> Vec<TrackerSpec> {
    let Some((first, others)) = torrents.split_first() else { return Vec::new() };
    let is_common = |spec: &TrackerSpec| {
        let has = |torrent: &Arc<TorrentView>| {
            torrent.trackers.iter().any(|tracker| (&tracker.url, tracker.tier) == (&spec.url, spec.tier))
        };
        others.iter().all(has)
    };
    let specs = first.trackers.iter().map(|tracker| TrackerSpec { url: tracker.url.clone(), tier: tracker.tier });
    specs.filter(is_common).collect()
}

fn copy(inner: &Rc<Inner>, separator: &str, part: fn(&TorrentView) -> Option<String>) {
    let parts: Vec<String> = inner.list.selected_torrents().iter().filter_map(|torrent| part(torrent)).collect();
    inner.window.clipboard().set_text(&parts.join(separator));
}

fn hex(hash: &[u8]) -> String {
    hash.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn shown_path(torrent: &TorrentView) -> Utf8PathBuf {
    let path = torrent.content_path();
    if path.as_str().is_empty() { torrent.save_path.clone() } else { path }
}

fn preview_file(inner: &Rc<Inner>, torrent: &Arc<TorrentView>) {
    let send = sender(inner, std::slice::from_ref(torrent));
    preview(&inner.window, &inner.settings, torrent, move || send(Edit::FlushCache));
}

fn open_folder(inner: &Rc<Inner>, torrent: &TorrentView) {
    let path = shown_path(torrent);
    if torrent.files.len() == 1 {
        open_containing_folder(&inner.window, &path, sender_of_commands(inner));
    } else {
        open_path(&inner.window, &path);
    }
}

pub fn open_path(window: &Window, path: &Utf8Path) {
    // The desktop tells the user what went wrong, if it can.
    FileLauncher::new(Some(&File::for_path(path))).launch(Some(window), None::<&Cancellable>, |_| ());
}

/// Asks for `Command::ShowInFolder` if the desktop has no service that can select the file.
pub fn open_containing_folder(window: &Window, path: &Utf8Path, send: impl Fn(Command) + 'static) {
    if !path.exists() {
        return open_path(window, path.parent().unwrap_or(path));
    }
    let launcher = FileLauncher::new(Some(&File::for_path(path)));
    let path = path.to_owned();
    launcher.open_containing_folder(Some(window), None::<&Cancellable>, move |result| {
        if result.is_err_and(|error| error.matches(DialogError::Failed)) {
            send(Command::ShowInFolder(path));
        }
    });
}

fn sender_of_commands(inner: &Rc<Inner>) -> impl Fn(Command) + 'static {
    let weak = Rc::downgrade(inner);
    move |command| {
        weak.upgrade().inspect(|inner| inner.send(command));
    }
}

fn set_location(inner: &Rc<Inner>) {
    let torrents = inner.list.selected_torrents();
    let Some(first) = torrents.first() else { return };
    let send = sender(inner, &torrents);
    choose_folder(
        &inner.window,
        &tr("TransferListWidget", "Choose save path"),
        Some(first.save_path.clone()),
        move |folder| {
            send(Edit::Location(folder));
        },
    );
}

fn export(inner: &Rc<Inner>) {
    let (weak, ids) = (Rc::downgrade(inner), inner.list.selected());
    choose_folder(
        &inner.window,
        &tr("TransferListWidget", "Choose folder to save exported .torrent files"),
        None,
        move |folder| {
            weak.upgrade().inspect(|inner| inner.send(Command::Export(ids.clone(), folder)));
        },
    );
}

fn choose_folder(
    window: &Window,
    title: &str,
    initial: Option<Utf8PathBuf>,
    on_accept: impl Fn(Utf8PathBuf) + 'static,
) {
    let dialog = FileDialog::builder().title(title).build();
    dialog.set_initial_folder(initial.map(File::for_path).as_ref());
    let window = window.clone();
    glib::spawn_future_local(async move {
        // An error means that the user chose nothing.
        let Ok(folder) = dialog.select_folder_future(Some(&window)).await else { return };
        if let Some(path) = folder.path().and_then(|path| Utf8PathBuf::from_path_buf(path).ok()) {
            on_accept(path);
        }
    });
}
