//! A field for a folder.

use gtk4::gio::{File, Menu, MenuItem, SimpleAction, SimpleActionGroup};
use gtk4::glib::{self, VariantTy};
use gtk4::prelude::*;
use gtk4::{Button, Entry, FileDialog, MenuButton, Orientation, Window};
use mr_config::Utf8PathBuf;

/// A folder with the ones used before.
pub struct PathField {
    pub widget: gtk4::Box,
    pub entry: Entry,
    history: Menu,
    history_button: MenuButton,
}

impl PathField {
    /// `title` is that of the dialog to choose a folder.
    pub fn new(title: &'static str) -> Self {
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
            dialog.set_initial_folder(Some(&File::for_path(entry.text())));
            let window = button.root().and_downcast::<Window>();
            glib::spawn_future_local(async move {
                // An error means that the user chose nothing.
                let Ok(folder) = dialog.select_folder_future(window.as_ref()).await else { return };
                if let Some(path) = folder.path().as_deref().and_then(|path| path.to_str()) {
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
