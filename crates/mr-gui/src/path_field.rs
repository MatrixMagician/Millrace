//! A field for a folder or a file.

use std::borrow::Cow;

use gtk4::gio::{self, Cancellable, File, FileQueryInfoFlags, FileType, ListStore, Menu, MenuItem};
use gtk4::gio::{SimpleAction, SimpleActionGroup};
use gtk4::glib::{self, VariantTy};
use gtk4::prelude::*;
use gtk4::{Button, Entry, EntryIconPosition, FileDialog, FileFilter, MenuButton, Orientation, Window};
use mr_config::Utf8PathBuf;

use crate::icons;
use crate::texts::{tr, tr_as};

/// Names of kinds of files, each with its patterns, such as `*.pem`.
pub type Kinds<'a> = &'a [(&'a str, &'a [&'a str])];

pub fn filters(kinds: Kinds<'_>) -> ListStore {
    let filters = ListStore::new::<FileFilter>();
    for (name, patterns) in kinds {
        let filter = FileFilter::new();
        filter.set_name(Some(name));
        patterns.iter().for_each(|pattern| filter.add_pattern(pattern));
        filters.append(&filter);
    }
    filters
}

/// What a path is for, which decides what can be wrong with it.
#[derive(Clone, Copy, PartialEq)]
enum Purpose {
    /// The program writes there, and creates the folder if it has to.
    FolderToWrite,
    FolderToRead,
    FileToRead,
}

/// Why a path does not work. Ported from `FileSystemPathValidator::testPath`.
fn problem(path: &str, purpose: Purpose) -> Option<Cow<'static, str>> {
    const ATTRIBUTES: &str = "standard::type,access::can-read,access::can-write";
    let found = File::for_path(path).query_info(ATTRIBUTES, FileQueryInfoFlags::NONE, Cancellable::NONE);
    // Nobody can see what is in a folder without permission, so that looks the same.
    let Ok(info) = found.map_err(drop).and_then(|info| if path.is_empty() { Err(()) } else { Ok(info) }) else {
        let is_needed = purpose != Purpose::FolderToWrite;
        return is_needed.then(|| tr("Private::FileLineEdit", "Path does not exist"));
    };
    if purpose == Purpose::FileToRead && info.file_type() != FileType::Regular {
        return Some(tr("Private::FileLineEdit", "Path does not point to a file"));
    }
    if purpose != Purpose::FileToRead && info.file_type() != FileType::Directory {
        return Some(tr("Private::FileLineEdit", "Path does not point to a directory"));
    }
    if purpose == Purpose::FolderToWrite {
        let can_write = info.boolean(gio::FILE_ATTRIBUTE_ACCESS_CAN_WRITE);
        return (!can_write).then(|| tr("Private::FileLineEdit", "Don't have write permission to path"));
    }
    let can_read = info.boolean(gio::FILE_ATTRIBUTE_ACCESS_CAN_READ);
    (!can_read).then(|| tr("Private::FileLineEdit", "Don't have read permission to path"))
}

/// A path with the ones used before.
pub struct PathField {
    pub widget: gtk4::Box,
    pub entry: Entry,
    history: Menu,
    history_button: MenuButton,
}

impl PathField {
    /// `title` is that of the dialog to choose a folder.
    pub fn new(title: &str) -> Self {
        Self::build(title, None, Purpose::FolderToWrite)
    }

    /// The same for a folder that has to be there already.
    pub fn for_existing(title: &str) -> Self {
        Self::build(title, None, Purpose::FolderToRead)
    }

    /// The same for a file of one of the `kinds`. Without any, every file is offered.
    pub fn for_file(title: &str, kinds: Kinds<'_>) -> Self {
        Self::build(title, Some(filters(kinds)), Purpose::FileToRead)
    }

    fn build(title: &str, kinds: Option<ListStore>, purpose: Purpose) -> Self {
        let entry = Entry::builder().hexpand(true).build();
        // Only a warning, because the path may be right later.
        entry.connect_changed(move |entry| {
            let problem = problem(entry.text().trim(), purpose);
            let icon = problem.is_some().then(|| icons::name("dialog-warning"));
            entry.set_icon_from_icon_name(EntryIconPosition::Secondary, icon.as_deref());
            entry.set_icon_tooltip_text(EntryIconPosition::Secondary, problem.as_deref());
        });
        let history = Menu::new();
        let widget = gtk4::Box::new(Orientation::Horizontal, 4);
        widget.append(&entry);
        let history_button = MenuButton::builder().menu_model(&history).visible(false).build();
        widget.append(&history_button);
        let browse = Button::with_label(&tr_as("FileSystemPathEdit", "...", "Launch file dialog button text (brief)"));
        widget.append(&browse);

        let actions = SimpleActionGroup::new();
        let pick = SimpleAction::new("pick", Some(VariantTy::STRING));
        let picked = entry.downgrade();
        pick.connect_activate(move |_, path| {
            if let (Some(entry), Some(path)) = (picked.upgrade(), path.and_then(glib::Variant::str)) {
                entry.set_text(path);
            }
        });
        actions.add_action(&pick);
        widget.insert_action_group("path", Some(&actions));

        let (chosen, title) = (entry.downgrade(), title.to_owned());
        browse.connect_clicked(move |button| {
            let Some(entry) = chosen.upgrade() else { return };
            let dialog = FileDialog::builder().title(&title).build();
            let current = File::for_path(entry.text());
            match &kinds {
                None => dialog.set_initial_folder(Some(&current)),
                Some(kinds) => {
                    if !entry.text().is_empty() {
                        dialog.set_initial_file(Some(&current));
                    }
                    if kinds.n_items() > 0 {
                        dialog.set_filters(Some(kinds));
                    }
                }
            }
            let window = button.root().and_downcast::<Window>();
            let is_folder = kinds.is_none();
            glib::spawn_future_local(async move {
                // An error means that the user chose nothing.
                let chosen = if is_folder {
                    dialog.select_folder_future(window.as_ref()).await
                } else {
                    dialog.open_future(window.as_ref()).await
                };
                let Ok(chosen) = chosen else { return };
                if let Some(path) = chosen.path().as_deref().and_then(|path| path.to_str()) {
                    entry.set_text(path);
                }
            });
        });
        Self { widget, entry, history, history_button }
    }

    pub fn path(&self) -> Utf8PathBuf {
        self.entry.text().trim().into()
    }

    pub fn set_history(&self, paths: &[String]) {
        self.history_button.set_visible(true);
        self.history.remove_all();
        for path in paths {
            let item = MenuItem::new(Some(&path.replace('_', "__")), None);
            item.set_action_and_target_value(Some("path.pick"), Some(&path.to_variant()));
            self.history.append_item(&item);
        }
    }
}
