//! The folders that the program takes torrents from. Ported from upstream's `watchedfoldersmodel.cpp` and
//! `watchedfolderoptionsdialog.cpp`.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::gio::File;
use gtk4::prelude::*;
use gtk4::{Button, FileDialog, Label, ListBox, ScrolledWindow, Window, glib};
use mr_config::{SettingsStore, Utf8Path, Utf8PathBuf};
use mr_core::{WatchedFolderOptions, WatchedFolders};

use crate::add_dialog::{check, framed, row};
use crate::add_options_form::AddOptionsForm;
use crate::dialogs::{add_buttons, new_dialog};
use crate::option_pages::{append, column, without_tags};
use crate::saved_size::keep_size;
use crate::texts::{fill, tr};
use crate::trackers_tab::warn;

const LAST_FOLDER: &str = "Preferences/Downloads/ScanDirsLastPath";

type Folders = BTreeMap<Utf8PathBuf, WatchedFolderOptions>;

/// What to do to the folders once the user applies it.
pub struct Changes {
    folders: Folders,
    removed: BTreeSet<Utf8PathBuf>,
}

impl Changes {
    /// Waits for the disk. A folder that another client added in the meantime stays.
    pub fn apply(self, watched: &WatchedFolders) {
        watched.update(|folders| {
            folders.retain(|folder, _| !self.removed.contains(folder));
            folders.extend(self.folders);
        });
    }
}

pub struct WatchedList {
    pub widget: gtk4::Box,
    list: ListBox,
    settings: Arc<SettingsStore>,
    folders: RefCell<Folders>,
    removed: RefCell<BTreeSet<Utf8PathBuf>>,
    is_changed: Cell<bool>,
    new_form: Rc<dyn Fn() -> AddOptionsForm>,
    on_change: Rc<dyn Fn()>,
}

impl WatchedList {
    pub fn new(
        settings: Arc<SettingsStore>,
        folders: Folders,
        new_form: Rc<dyn Fn() -> AddOptionsForm>,
        on_change: Rc<dyn Fn()>,
    ) -> Rc<Self> {
        let list = ListBox::builder().activate_on_single_click(false).build();
        let (add, edit, remove) = (
            Button::with_label(&tr("OptionsDialog", "Add...")),
            Button::with_label(&tr("OptionsDialog", "Options..")),
            Button::with_label(&tr("OptionsDialog", "Remove")),
        );
        edit.set_sensitive(false);
        remove.set_sensitive(false);
        let widget = column();
        let scrolled = ScrolledWindow::builder().child(&list).has_frame(true).min_content_height(110).build();
        append(&widget, &[&scrolled, &row(&[add.upcast_ref(), edit.upcast_ref(), remove.upcast_ref()])]);

        let folders = RefCell::new(folders);
        let (removed, is_changed) = (RefCell::default(), Cell::default());
        let watched = Rc::new(Self { widget, list, settings, folders, removed, is_changed, new_form, on_change });
        watched.show();
        let buttons = [edit.clone(), remove.clone()];
        watched.list.connect_row_selected(move |_, row| {
            buttons.iter().for_each(|button| button.set_sensitive(row.is_some()));
        });
        let on = |button: &Button, run: fn(&Rc<Self>)| {
            let weak = Rc::downgrade(&watched);
            button.connect_clicked(move |_| {
                weak.upgrade().inspect(run);
            });
        };
        on(&add, Self::choose);
        on(&edit, Self::edit_selected);
        on(&remove, |watched| {
            let Some(folder) = watched.selected() else { return };
            watched.folders.borrow_mut().remove(&folder);
            watched.removed.borrow_mut().insert(folder);
            watched.changed();
        });
        let weak = Rc::downgrade(&watched);
        watched.list.connect_row_activated(move |_, _| {
            weak.upgrade().as_ref().inspect(|watched| watched.edit_selected());
        });
        watched
    }

    /// Returns `None` if there is nothing to apply. The next call only knows of later changes.
    pub fn take_changes(&self) -> Option<Changes> {
        let folders = self.folders.borrow().clone();
        self.is_changed.take().then(|| Changes { folders, removed: self.removed.take() })
    }

    fn show(&self) {
        self.list.remove_all();
        for folder in self.folders.borrow().keys() {
            self.list.append(&Label::builder().label(folder.as_str()).xalign(0.0).build());
        }
    }

    fn changed(&self) {
        self.is_changed.set(true);
        self.show();
        (self.on_change)();
    }

    fn selected(&self) -> Option<Utf8PathBuf> {
        let index = usize::try_from(self.list.selected_row()?.index()).ok()?;
        self.folders.borrow().keys().nth(index).cloned()
    }

    fn window(&self) -> Option<Window> {
        self.widget.root().and_downcast()
    }

    fn choose(self: &Rc<Self>) {
        let dialog = FileDialog::builder().title(tr("OptionsDialog", "Select folder to monitor")).build();
        let last: Utf8PathBuf = self.settings.get(LAST_FOLDER, Utf8PathBuf::new());
        last.parent().inspect(|folder| dialog.set_initial_folder(Some(&File::for_path(folder))));
        let watched = Rc::clone(self);
        glib::spawn_future_local(async move {
            // An error means that the user chose nothing.
            let Ok(folder) = dialog.select_folder_future(watched.window().as_ref()).await else { return };
            let Some(folder) = folder.path().and_then(|path| Utf8PathBuf::try_from(path).ok()) else { return };
            let adding = Rc::clone(&watched);
            watched.ask(&WatchedFolderOptions::default(), move |options| {
                if let Some(problem) = problem(&folder, &adding.folders.borrow()) {
                    adding
                        .window()
                        .inspect(|window| warn(window, &tr("OptionsDialog", "Adding entry failed"), &problem));
                    return;
                }
                adding.settings.set(LAST_FOLDER, &folder);
                adding.removed.borrow_mut().remove(&folder);
                adding.folders.borrow_mut().insert(folder.clone(), options);
                adding.changed();
            });
        });
    }

    fn edit_selected(self: &Rc<Self>) {
        let Some(folder) = self.selected() else { return };
        let options = self.folders.borrow().get(&folder).cloned().unwrap_or_default();
        let watched = Rc::clone(self);
        self.ask(&options, move |options| {
            watched.folders.borrow_mut().insert(folder.clone(), options);
            watched.changed();
        });
    }

    fn ask(&self, options: &WatchedFolderOptions, on_accept: impl Fn(WatchedFolderOptions) + 'static) {
        let Some(parent) = self.window() else { return };
        let (window, content) = new_dialog(&parent, &tr("WatchedFolderOptionsDialog", "Watched Folder Options"));
        keep_size(&window, &self.settings, "WatchedFolderOptionsDialog", (520, 620));
        let recursive = check(&tr("WatchedFolderOptionsDialog", "Recursive mode"), options.recursive);
        recursive.set_tooltip_text(Some(&without_tags(&tr(
            "WatchedFolderOptionsDialog",
            "<html><head/><body><p>Will watch the folder and all its subfolders. In Manual torrent management mode it \
            will also add subfolder name to the selected Save path.</p></body></html>",
        ))));
        let form = (self.new_form)();
        form.set(options.add.clone());
        let parameters = ScrolledWindow::builder().child(&form.widget).vexpand(true).build();
        append(&content, &[&recursive, &framed(&tr("WatchedFolderOptionsDialog", "Torrent parameters"), &parameters)]);
        let (_, accept) = add_buttons(&window, &content, "OK");
        let closed = window.downgrade();
        accept.connect_clicked(move |_| {
            on_accept(WatchedFolderOptions { add: form.get(), recursive: recursive.is_active() });
            closed.upgrade().inspect(Window::close);
        });
        window.present();
    }
}

fn problem(folder: &Utf8Path, known: &Folders) -> Option<String> {
    let about = |text: Cow<str>| Some(fill(&text, &[folder.as_str()]));
    if known.contains_key(folder) {
        return about(tr("WatchedFoldersModel", "Folder '%1' is already in watch list."));
    }
    if !folder.is_dir() {
        return about(tr("WatchedFoldersModel", "Folder '%1' doesn't exist."));
    }
    if fs::read_dir(folder).is_err() {
        return about(tr("WatchedFoldersModel", "Folder '%1' isn't readable."));
    }
    None
}

#[cfg(test)]
mod tests {
    use mr_config::Utf8Path;

    use super::{Folders, problem};

    #[test]
    fn only_new_folders_that_exist_can_be_watched() {
        let folder = tempfile::tempdir().unwrap();
        let folder = Utf8Path::from_path(folder.path()).unwrap();
        let mut known = Folders::new();
        assert_eq!(problem(folder, &known), None);
        assert!(problem(&folder.join("missing"), &known).unwrap().ends_with("doesn't exist."));
        known.insert(folder.to_owned(), Default::default());
        assert!(problem(folder, &known).unwrap().ends_with("is already in watch list."));
    }
}
