//! The dialog with the search plugins. Ported from upstream's `searchpluginselectdialog.cpp` and
//! `searchpluginsourcedialog.cpp`.

use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::gio::{File, ListStore, Menu, SimpleAction, SimpleActionGroup};
use gtk4::prelude::*;
use gtk4::{Align, Button, DropTarget, FileDialog, FileFilter, Label, Orientation, SortType, Window, gdk, glib};
use mr_config::SettingsStore;
use mr_net::Downloader;
use mr_search::{PluginEvent, SearchPlugin};
use tokio::sync::broadcast::error::RecvError;

use crate::compare::ignoring_case;
use crate::dialogs::{ask_for_text, new_dialog};
use crate::row_table::{Row, RowTable};
use crate::saved_size::keep_size;
use crate::search_page::SearchEngine;
use crate::trackers_tab::warn;

const UPDATE: &str = "Search plugin update";

#[derive(Clone, Copy, Debug)]
enum Column {
    Name,
    Version,
    Url,
    Enabled,
}

#[derive(Clone, PartialEq)]
struct PluginRow(SearchPlugin);

impl Row for PluginRow {
    type Column = Column;
    const COLUMNS: &'static [Column] = &[Column::Name, Column::Version, Column::Url, Column::Enabled];

    fn title(column: Column) -> &'static str {
        match column {
            Column::Name => "Name",
            Column::Version => "Version",
            Column::Url => "Url",
            Column::Enabled => "Enabled",
        }
    }

    fn width(column: Column) -> i32 {
        match column {
            Column::Name => 180,
            Column::Url => 220,
            _ => 80,
        }
    }

    fn key(&self) -> String {
        self.0.name.clone()
    }

    fn text(&self, column: Column, _is_open: bool) -> String {
        match column {
            Column::Name => self.0.full_name.clone(),
            Column::Version => self.0.version.to_string(),
            Column::Url => self.0.url.clone(),
            Column::Enabled => if self.0.is_enabled { "Yes" } else { "No" }.to_owned(),
        }
    }

    fn tooltip(&self, _column: Column) -> String {
        String::new()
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
    engine: SearchEngine,
    table: RowTable<PluginRow>,
    /// How many answers are still to come.
    waiting: Cell<usize>,
    /// How many of them belong to one look for updates, and what they brought.
    updating: Cell<usize>,
    updated: RefCell<Vec<String>>,
}

pub fn show_plugins(parent: &Window, settings: &Arc<SettingsStore>, engine: &SearchEngine) {
    let (window, content) = new_dialog(parent, "Search plugins");
    keep_size(&window, settings, "SearchPluginSelectDialog", (600, 400));
    let label = |text: &str| Label::builder().label(text).use_markup(true).wrap(true).xalign(0.0).build();
    content.append(&label("<b>Installed search plugins:</b>"));
    let table = RowTable::new(Some((settings, "SearchPlugins", Column::Name, SortType::Ascending)));
    table.widget.set_has_frame(true);
    content.append(&table.widget);
    content.append(&label(
        "Warning: Be sure to comply with your country's copyright laws when downloading torrents from any of these \
         search engines.",
    ));
    content.append(&label(
        "<i>You can get new search engine plugins here: \
         <a href=\"https://plugins.qbittorrent.org\">https://plugins.qbittorrent.org</a></i>",
    ));
    let buttons = gtk4::Box::builder().spacing(6).halign(Align::End).build();
    let titles = ["Install a new one", "Check for updates", "Close"];
    let [install, update, close] = titles.map(|title| {
        let button = Button::with_label(title);
        buttons.append(&button);
        button
    });
    content.append(&buttons);

    let dialog = Rc::new(Dialog {
        window: window.clone(),
        engine: engine.clone(),
        table,
        waiting: Cell::default(),
        updating: Cell::default(),
        updated: RefCell::default(),
    });
    let weak = Rc::downgrade(&dialog);
    install.connect_clicked(move |_| {
        weak.upgrade().inspect(Dialog::ask_for_source);
    });
    let weak = Rc::downgrade(&dialog);
    update.connect_clicked(move |_| {
        let Some(dialog) = weak.upgrade() else { return };
        dialog.wait_for(1);
        let plugins = Arc::clone(&dialog.engine.plugins);
        dialog.engine.runtime.spawn(async move { plugins.check_for_updates().await });
    });
    let closed = window.downgrade();
    close.connect_clicked(move |_| {
        closed.upgrade().inspect(Window::close);
    });
    dialog.add_actions();
    dialog.accept_drops();
    // The dialog lives as long as this listens.
    let listening = glib::spawn_future_local(Rc::clone(&dialog).listen());
    let listening = Cell::new(Some(listening));
    window.connect_destroy(move |_| {
        listening.take().inspect(glib::JoinHandle::abort);
    });
    window.present();
}

impl Dialog {
    async fn listen(self: Rc<Self>) {
        let mut events = self.engine.plugins.subscribe();
        loop {
            let plugins = self.engine.all_plugins().await;
            self.table.update(plugins.into_iter().map(|plugin| (PluginRow(plugin), Vec::new())).collect());
            match events.recv().await {
                Ok(event) => self.report(event),
                Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => return,
            }
        }
    }

    fn wait_for(&self, count: usize) {
        self.waiting.set(self.waiting.get() + count);
        self.window.set_cursor_from_name(Some("wait"));
    }

    fn arrived(&self) {
        // Others can change the plugins too, so more may arrive than was asked for.
        self.waiting.set(self.waiting.get().saturating_sub(1));
        if self.waiting.get() == 0 {
            self.window.set_cursor_from_name(None);
        }
    }

    fn report(&self, event: PluginEvent) {
        if event == PluginEvent::Changed {
            return;
        }
        self.arrived();
        let say = |title: &str, text: String| warn(&self.window, title, &text);
        match event {
            PluginEvent::Installed(name) | PluginEvent::Updated(name) => self.count_update(Some(name)),
            PluginEvent::InstallFailed { name, reason } => {
                say("Search plugin install", format!("Couldn't install \"{name}\" search engine plugin. {reason}"));
                self.count_update(None);
            }
            PluginEvent::UpdateFailed { name, reason } => {
                say(UPDATE, format!("Couldn't update \"{name}\" search engine plugin. {reason}"));
                self.count_update(None);
            }
            PluginEvent::Checked(0) => say(UPDATE, "All your plugins are already up to date.".to_owned()),
            PluginEvent::Checked(count) => {
                self.updating.set(count);
                self.wait_for(count);
            }
            PluginEvent::CheckFailed(reason) => {
                say(UPDATE, format!("Sorry, couldn't check for plugin updates. {reason}"));
            }
            PluginEvent::Changed => {}
        }
    }

    /// Tells what is new once every update has arrived. A plugin that the user installs shows in the list.
    fn count_update(&self, name: Option<String>) {
        let Some(left) = self.updating.get().checked_sub(1) else { return };
        self.updating.set(left);
        self.updated.borrow_mut().extend(name);
        if left > 0 {
            return;
        }
        let mut names = self.updated.take();
        names.sort_by(|left, right| ignoring_case(left, right));
        if !names.is_empty() {
            warn(&self.window, UPDATE, &format!("Plugins installed or updated: {}", names.join(", ")));
        }
    }

    fn install(&self, sources: Vec<String>) {
        self.wait_for(sources.len());
        let plugins = Arc::clone(&self.engine.plugins);
        self.engine.runtime.spawn(async move {
            for source in sources {
                plugins.install(&source).await;
            }
        });
    }

    fn enable(&self, rows: Vec<SearchPlugin>, is_enabled: impl Fn(&SearchPlugin) -> bool) {
        let changes: Vec<_> = rows.iter().map(|plugin| (plugin.name.clone(), is_enabled(plugin))).collect();
        let plugins = Arc::clone(&self.engine.plugins);
        self.engine.runtime.spawn(async move {
            for (name, is_enabled) in changes {
                plugins.enable(&name, is_enabled).await;
            }
        });
    }

    fn selected(&self) -> Vec<SearchPlugin> {
        self.table.selected(|row| Some(row.0.clone()))
    }

    fn add_actions(self: &Rc<Self>) {
        let on = |name: &str, run: fn(&Rc<Self>)| {
            let weak = Rc::downgrade(self);
            self.table.on(name, move || {
                weak.upgrade().as_ref().inspect(|dialog| run(dialog));
            });
        };
        on("uninstall", |dialog| {
            let names: Vec<_> = dialog.selected().into_iter().map(|plugin| plugin.name).collect();
            if names.is_empty() {
                return;
            }
            let (plugins, window) = (Arc::clone(&dialog.engine.plugins), dialog.window.downgrade());
            let removal = dialog.engine.runtime.spawn(async move {
                for name in names {
                    plugins.uninstall(&name).await;
                }
            });
            glib::spawn_future_local(async move {
                if removal.await.is_ok() {
                    let text = "All selected plugins were uninstalled successfully";
                    window.upgrade().inspect(|window| warn(window, "Uninstall success", text));
                }
            });
        });
        let weak = Rc::downgrade(self);
        self.table.on_activate(move || {
            weak.upgrade().inspect(|dialog| dialog.enable(dialog.selected(), |plugin| !plugin.is_enabled));
        });
        // The check mark is that of the first selected plugin, and a click sets all of them alike.
        let enabled = SimpleAction::new_stateful("enabled", None, &false.to_variant());
        let weak = Rc::downgrade(self);
        enabled.connect_activate(move |_, _| {
            let Some(dialog) = weak.upgrade() else { return };
            let selected = dialog.selected();
            let is_enabled = selected.first().is_some_and(|plugin| !plugin.is_enabled);
            dialog.enable(selected, |_| is_enabled);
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
                first.append(Some("Enabled"), Some("plugin.enabled"));
                last.append(Some("Uninstall"), Some("table.uninstall"));
            }
            menu.append_section(None, &first);
            menu.append_section(None, &last);
            menu
        });
    }

    fn accept_drops(self: &Rc<Self>) {
        let target = DropTarget::new(glib::Type::INVALID, gdk::DragAction::COPY);
        target.set_types(&[gdk::FileList::static_type(), String::static_type()]);
        let weak = Rc::downgrade(self);
        target.connect_drop(move |_, value, _, _| {
            let Some(dialog) = weak.upgrade() else { return false };
            let sources: Vec<String> = if let Ok(files) = value.get::<gdk::FileList>() {
                let source = |file: &File| match file.path() {
                    Some(path) => path.into_os_string().into_string().ok(),
                    None => Some(file.uri().into()),
                };
                files.files().iter().filter_map(source).collect()
            } else {
                let text = value.get::<String>().unwrap_or_default();
                text.lines().map(str::trim).filter(|line| !line.is_empty()).map(str::to_owned).collect()
            };
            let has_sources = !sources.is_empty();
            if has_sources {
                dialog.install(sources);
            }
            has_sources
        });
        self.window.add_controller(target);
    }

    fn ask_for_source(self: &Rc<Self>) {
        let (window, content) = new_dialog(&self.window, "Plugin source");
        content.append(&Label::builder().label("<b>Search plugin source:</b>").use_markup(true).xalign(0.0).build());
        let line = gtk4::Box::new(Orientation::Horizontal, 6);
        for (title, run) in [("Local file", Self::ask_for_files as fn(&Rc<Self>)), ("Web link", Self::ask_for_link)] {
            let button = Button::builder().label(title).hexpand(true).build();
            let (weak, asking) = (Rc::downgrade(self), window.downgrade());
            button.connect_clicked(move |_| {
                asking.upgrade().inspect(Window::close);
                weak.upgrade().as_ref().inspect(|dialog| run(dialog));
            });
            line.append(&button);
        }
        content.append(&line);
        window.present();
    }

    fn ask_for_files(self: &Rc<Self>) {
        let filter = FileFilter::new();
        filter.set_name(Some("Millrace search plugin"));
        filter.add_suffix("py");
        let filters = ListStore::from_iter([filter]);
        let chooser = FileDialog::builder().title("Select search plugins").filters(&filters).build();
        chooser.set_initial_folder(Some(&File::for_path(glib::home_dir())));
        let weak = Rc::downgrade(self);
        let window = self.window.clone();
        glib::spawn_future_local(async move {
            // An error means that the user chose nothing.
            let Ok(files) = chooser.open_multiple_future(Some(&window)).await else { return };
            let paths = files.iter::<File>().flatten().filter_map(|file| file.path());
            let paths = paths.filter_map(|path| path.into_os_string().into_string().ok()).collect();
            weak.upgrade().inspect(|dialog| dialog.install(paths));
        });
    }

    fn ask_for_link(self: &Rc<Self>) {
        let (weak, clipboard) = (Rc::downgrade(self), self.window.clipboard());
        glib::spawn_future_local(async move {
            // The clipboard may hold a picture, or nothing.
            let copied = clipboard.read_text_future().await.ok().flatten();
            let is_plugin = |text: &glib::GString| Downloader::supports(text) && text.ends_with(".py");
            let link = copied.filter(is_plugin).map_or_else(|| "http://".to_owned(), String::from);
            let Some(dialog) = weak.upgrade() else { return };
            let texts = ("New search engine plugin URL", "URL:");
            ask_for_text(&dialog.window, texts, &link, -1, move |window, link| {
                if !link.is_empty() && !link.ends_with(".py") {
                    warn(window, "Invalid link", "The link doesn't seem to point to a search engine plugin.");
                    return false;
                }
                if let Some(dialog) = weak.upgrade().filter(|_| !link.is_empty()) {
                    dialog.install(vec![link.to_owned()]);
                }
                true
            });
        });
    }
}
