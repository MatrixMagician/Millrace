//! A field for a folder or a file.

use gtk4::gio::{File, ListStore, Menu, MenuItem, SimpleAction, SimpleActionGroup};
use gtk4::glib::{self, VariantTy};
use gtk4::prelude::*;
use gtk4::{Button, Entry, FileDialog, FileFilter, MenuButton, Orientation, Window};
use mr_config::Utf8PathBuf;

/// Names of kinds of files, each with its patterns, such as `*.pem`.
pub type Kinds = &'static [(&'static str, &'static [&'static str])];

pub fn filters(kinds: Kinds) -> ListStore {
    let filters = ListStore::new::<FileFilter>();
    for (name, patterns) in kinds {
        let filter = FileFilter::new();
        filter.set_name(Some(name));
        patterns.iter().for_each(|pattern| filter.add_pattern(pattern));
        filters.append(&filter);
    }
    filters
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
    pub fn new(title: &'static str) -> Self {
        Self::build(title, None)
    }

    /// The same for a file of one of the `kinds`. Without any, every file is offered.
    pub fn for_file(title: &'static str, kinds: Kinds) -> Self {
        Self::build(title, Some(kinds))
    }

    fn build(title: &'static str, kinds: Option<Kinds>) -> Self {
        let entry = Entry::builder().hexpand(true).build();
        let history = Menu::new();
        let widget = gtk4::Box::new(Orientation::Horizontal, 4);
        widget.append(&entry);
        let history_button = MenuButton::builder().menu_model(&history).visible(false).build();
        widget.append(&history_button);
        let browse = Button::with_label("...");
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

        let chosen = entry.downgrade();
        browse.connect_clicked(move |button| {
            let Some(entry) = chosen.upgrade() else { return };
            let dialog = FileDialog::builder().title(title).build();
            let current = File::for_path(entry.text());
            match kinds {
                None => dialog.set_initial_folder(Some(&current)),
                Some(kinds) => {
                    if !entry.text().is_empty() {
                        dialog.set_initial_file(Some(&current));
                    }
                    if !kinds.is_empty() {
                        dialog.set_filters(Some(&filters(kinds)));
                    }
                }
            }
            let window = button.root().and_downcast::<Window>();
            glib::spawn_future_local(async move {
                // An error means that the user chose nothing.
                let chosen = match kinds {
                    None => dialog.select_folder_future(window.as_ref()).await,
                    Some(_) => dialog.open_future(window.as_ref()).await,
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
