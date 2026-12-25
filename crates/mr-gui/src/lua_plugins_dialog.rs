//! The dialog with the Lua plugins. Ported from upstream's `pluginsdialog.cpp`.

use std::borrow::Cow;
use std::cell::Cell;
use std::cmp::Ordering;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::gio::{File, ListStore, Menu, SimpleAction, SimpleActionGroup};
use gtk4::prelude::*;
use gtk4::{Align, Button, FileDialog, FileFilter, Label, SortType, Window, glib};
use mr_config::{SettingsStore, Utf8PathBuf};
use mr_plugins::{PluginInfo, Plugins};
use tokio::runtime::Handle;

use crate::compare::ignoring_case;
use crate::dialogs::new_dialog;
use crate::drops::accept_drops;
use crate::menus::append;
use crate::row_table::{Row, RowTable};
use crate::saved_size::keep_size;
use crate::texts::{fill, tr};
use crate::trackers_tab::warn;

const LAST_FOLDER: &str = "PluginsDialog/LastUsedPath";

/// The Swedish translation breaks its lines as HTML does.
fn lines(text: &str) -> String {
    text.replace("<br>", "\n")
}

/// Access to the Lua plugins.
#[derive(Clone)]
pub struct PluginEngine {
    pub plugins: Plugins,
    /// That of the session.
    pub runtime: Handle,
}

#[derive(Clone, Copy, Debug)]
enum Column {
    Id,
    Name,
    Version,
    Invocable,
    Enabled,
}

#[derive(PartialEq)]
struct PluginRow(PluginInfo);

impl Row for PluginRow {
    type Column = Column;
    const COLUMNS: &'static [Column] = &[Column::Id, Column::Name, Column::Version, Column::Invocable, Column::Enabled];

    fn title(column: Column) -> Cow<'static, str> {
        match column {
            Column::Id => tr("PluginsDialog", "ID"),
            Column::Name => tr("PluginsDialog", "Name"),
            Column::Version => tr("PluginsDialog", "Version"),
            Column::Invocable => tr("PluginsDialog", "Invocable"),
            Column::Enabled => tr("PluginsDialog", "Enabled"),
        }
    }

    fn width(column: Column) -> i32 {
        match column {
            Column::Id | Column::Name => 150,
            _ => 90,
        }
    }

    fn key(&self) -> String {
        self.0.id.clone()
    }

    fn text(&self, column: Column, _is_open: bool) -> String {
        let yes_or_no =
            |is_so: bool| if is_so { tr("PluginsDialog", "Yes") } else { tr("PluginsDialog", "No") }.into_owned();
        match column {
            Column::Id => self.0.id.clone(),
            Column::Name => self.0.name.clone(),
            Column::Version => self.0.version.to_string(),
            Column::Invocable => yes_or_no(self.0.is_invocable),
            Column::Enabled => yes_or_no(self.0.is_enabled),
        }
    }

    fn tooltip(&self, column: Column) -> String {
        match column {
            Column::Invocable => tr("PluginsDialog", "Plugin provides 'invoke' function that is called when user triggers corresponding plugin action from 'Plugins' menu.").into_owned(),
            _ => String::new(),
        }
    }

    fn compare(&self, other: &Self, column: Column) -> Ordering {
        ignoring_case(&self.text(column, false), &other.text(column, false))
    }

    fn class(&self) -> Option<&'static str> {
        Some(if self.0.is_enabled { "enabled-plugin" } else { "disabled-plugin" })
    }
}

struct Dialog {
    window: Window,
    settings: Arc<SettingsStore>,
    engine: PluginEngine,
    table: RowTable<PluginRow>,
    /// How many plugins are being installed or removed.
    waiting: Cell<usize>,
}

pub fn manage_plugins(parent: &Window, settings: &Arc<SettingsStore>, engine: &PluginEngine) {
    let (window, content) = new_dialog(parent, &tr("PluginsDialog", "Plugins"));
    keep_size(&window, settings, "PluginsDialog", (600, 400));
    let heading = format!("<b>{}</b>", glib::markup_escape_text(&tr("PluginsDialog", "Installed plugins:")));
    content.append(&Label::builder().label(heading).use_markup(true).xalign(0.0).build());
    let table = RowTable::new(Some((settings, "Plugins", Column::Id, SortType::Ascending)));
    table.widget.set_has_frame(true);
    content.append(&table.widget);
    let buttons = gtk4::Box::builder().spacing(6).halign(Align::End).build();
    let install = Button::with_label(&tr("PluginsDialog", "Install/Update plugins"));
    buttons.append(&install);
    buttons.append(&Button::builder().label(tr("PluginsDialog", "Close")).action_name("window.close").build());
    content.append(&buttons);

    let (settings, engine) = (Arc::clone(settings), engine.clone());
    let dialog = Rc::new(Dialog { window: window.clone(), settings, engine, table, waiting: Cell::default() });
    let weak = Rc::downgrade(&dialog);
    install.connect_clicked(move |_| {
        weak.upgrade().inspect(Dialog::ask_for_files);
    });
    let weak = Rc::downgrade(&dialog);
    accept_drops(&window, move |paths| {
        weak.upgrade().inspect(|dialog| dialog.install(paths));
    });
    dialog.add_actions();
    // The dialog lives as long as this listens.
    let listening = Cell::new(Some(glib::spawn_future_local(Rc::clone(&dialog).listen())));
    window.connect_destroy(move |_| {
        listening.take().inspect(glib::JoinHandle::abort);
    });
    window.present();
}

impl Dialog {
    async fn listen(self: Rc<Self>) {
        let mut plugins = self.engine.plugins.subscribe();
        loop {
            // The engine must not wait for the table.
            let list = plugins.borrow_and_update().clone();
            self.table.update(list.into_iter().map(|plugin| (PluginRow(plugin), Vec::new())).collect());
            if plugins.changed().await.is_err() {
                return;
            }
        }
    }

    /// Runs `work` for the engine and shows the title and the text that it returns.
    fn report(self: &Rc<Self>, work: impl Future<Output = (Cow<'static, str>, String)> + Send + 'static) {
        self.waiting.set(self.waiting.get() + 1);
        self.window.set_cursor_from_name(Some("wait"));
        let (work, weak) = (self.engine.runtime.spawn(work), Rc::downgrade(self));
        glib::spawn_future_local(async move {
            let done = work.await;
            let Some(dialog) = weak.upgrade() else { return };
            dialog.waiting.set(dialog.waiting.get() - 1);
            if dialog.waiting.get() == 0 {
                dialog.window.set_cursor_from_name(None);
            }
            if let Ok((title, text)) = done {
                warn(&dialog.window, &title, &text);
            }
        });
    }

    fn install(self: &Rc<Self>, paths: Vec<String>) {
        for path in paths {
            let (plugins, path) = (self.engine.plugins.clone(), Utf8PathBuf::from(path));
            let id = path.file_stem().unwrap_or_default().to_owned();
            let is_update = plugins.subscribe().borrow().iter().any(|plugin| plugin.id == id);
            self.report(async move {
                match (plugins.install(path.clone()).await, is_update) {
                    (Ok(_), false) => (
                        tr("PluginsDialog", "Plugin install"),
                        fill(&tr("PluginsDialog", "Plugin '%1' installed."), &[&id]),
                    ),
                    (Ok(plugin), true) => (
                        tr("PluginsDialog", "Plugin update"),
                        fill(
                            &tr("PluginsDialog", "Plugin '%1' updated to version %2."),
                            &[&id, &plugin.version.to_string()],
                        ),
                    ),
                    (Err(reason), false) => (
                        tr("PluginsDialog", "Plugin install"),
                        fill(
                            &lines(&tr("PluginsDialog", "Couldn't install plugin from file '%1'.\n%2")),
                            &[path.as_str(), &reason],
                        ),
                    ),
                    (Err(reason), true) => (
                        tr("PluginsDialog", "Plugin update"),
                        fill(
                            &lines(&tr("PluginsDialog", "Couldn't update plugin '%1' from file '%2'.\n%3")),
                            &[&id, path.as_str(), &reason],
                        ),
                    ),
                }
            });
        }
    }

    fn uninstall(self: &Rc<Self>) {
        for PluginInfo { id, .. } in self.selected() {
            let plugins = self.engine.plugins.clone();
            self.report(async move {
                let text = match plugins.uninstall(id.clone()).await {
                    Ok(()) => fill(&tr("PluginsDialog", "Plugin '%1' uninstalled."), &[&id]),
                    Err(reason) => {
                        // If it has to stay, it should at least do nothing.
                        plugins.set_enabled(id.clone(), false).await;
                        fill(&lines(&tr("PluginsDialog", "Failed to uninstall plugin '%1'.\n%2")), &[&id, &reason])
                    }
                };
                (tr("PluginsDialog", "Plugin uninstall"), text)
            });
        }
    }

    fn enable(&self, is_enabled: impl Fn(&PluginInfo) -> bool) {
        let changes: Vec<_> = self.selected().into_iter().map(|plugin| (is_enabled(&plugin), plugin.id)).collect();
        let plugins = self.engine.plugins.clone();
        self.engine.runtime.spawn(async move {
            for (is_enabled, id) in changes {
                plugins.set_enabled(id, is_enabled).await;
            }
        });
    }

    fn selected(&self) -> Vec<PluginInfo> {
        self.table.selected(|row| Some(row.0.clone()))
    }

    fn add_actions(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.table.on("uninstall", move || {
            weak.upgrade().inspect(Self::uninstall);
        });
        let weak = Rc::downgrade(self);
        self.table.on_activate(move || {
            weak.upgrade().inspect(|dialog| dialog.enable(|plugin| !plugin.is_enabled));
        });
        // The check mark is that of the first selected plugin, and a click sets all of them alike.
        let enabled = SimpleAction::new_stateful("enabled", None, &false.to_variant());
        let weak = Rc::downgrade(self);
        enabled.connect_activate(move |_, _| {
            let Some(dialog) = weak.upgrade() else { return };
            let is_enabled = dialog.selected().first().is_some_and(|plugin| !plugin.is_enabled);
            dialog.enable(|_| is_enabled);
        });
        let actions = SimpleActionGroup::new();
        actions.add_action(&enabled);
        self.table.widget.insert_action_group("plugin", Some(&actions));
        let weak = Rc::downgrade(self);
        self.table.set_menu(move || {
            let (menu, first, last) = (Menu::new(), Menu::new(), Menu::new());
            let selected = weak.upgrade().map(|dialog| dialog.selected()).unwrap_or_default();
            if let Some(plugin) = selected.first() {
                enabled.set_state(&plugin.is_enabled.to_variant());
                first.append(Some(&tr("PluginsDialog", "Enabled")), Some("plugin.enabled"));
                append(&last, &tr("PluginsDialog", "Uninstall"), "table.uninstall", "list-remove");
            }
            menu.append_section(None, &first);
            menu.append_section(None, &last);
            menu
        });
    }

    fn ask_for_files(self: &Rc<Self>) {
        let filter = FileFilter::new();
        filter.set_name(Some(&format!("{} (*.lua)", tr("PluginsDialog", "qBittorrent plugin"))));
        filter.add_suffix("lua");
        let filters = ListStore::from_iter([filter]);
        let chooser = FileDialog::builder().title(tr("PluginsDialog", "Select plugins")).filters(&filters).build();
        let folder: String = self.settings.get(LAST_FOLDER, String::new());
        let folder = if folder.is_empty() { glib::home_dir() } else { folder.into() };
        chooser.set_initial_folder(Some(&File::for_path(folder)));
        let (weak, window) = (Rc::downgrade(self), self.window.clone());
        glib::spawn_future_local(async move {
            // An error means that the user chose nothing.
            let Ok(files) = chooser.open_multiple_future(Some(&window)).await else { return };
            let paths = files.iter::<File>().flatten().filter_map(|file| file.path());
            let paths: Vec<_> = paths.filter_map(|path| Utf8PathBuf::from_path_buf(path).ok()).collect();
            let Some(dialog) = weak.upgrade() else { return };
            if let Some(folder) = paths.first().and_then(|path| path.parent()) {
                dialog.settings.set(LAST_FOLDER, &folder.to_string());
            }
            dialog.install(paths.into_iter().map(Utf8PathBuf::into_string).collect());
        });
    }
}
