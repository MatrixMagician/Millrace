//! The web seeds of a torrent. Ported from the page of HTTP sources in upstream's `propertieswidget.cpp`.

use std::borrow::Cow;
use std::cell::RefCell;
use std::cmp::Ordering;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::Window;
use gtk4::gio::Menu;
use gtk4::prelude::*;
use mr_core::TorrentView;
use mr_net::Url;

use crate::dialogs::ask_for_text;
use crate::main_window::Command;
use crate::menus::append;
use crate::row_table::{Row, RowTable};
use crate::texts::{fill, tr, tr_as};
use crate::torrent_actions::Edit;
use crate::trackers_tab::warn;

#[derive(Clone, Copy, Debug)]
pub enum Column {
    Url,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WebSeed {
    /// As the engine knows it.
    url: String,
    shown: String,
}

impl WebSeed {
    fn new(url: &str) -> Self {
        Self { url: url.to_owned(), shown: Url::parse(url).map(|url| url.to_string()).unwrap_or_default() }
    }
}

impl Row for WebSeed {
    type Column = Column;
    const COLUMNS: &'static [Column] = &[Column::Url];

    fn title(_column: Column) -> Cow<'static, str> {
        "URL".into()
    }

    fn key(&self) -> String {
        self.url.clone()
    }

    fn text(&self, _column: Column, _is_open: bool) -> String {
        self.shown.clone()
    }

    fn tooltip(&self, _column: Column) -> String {
        String::new()
    }

    fn compare(&self, _other: &Self, _column: Column) -> Ordering {
        Ordering::Equal
    }
}

pub struct WebSeedsTab {
    pub table: RowTable<WebSeed>,
    torrent: RefCell<Option<Arc<TorrentView>>>,
    send: Rc<dyn Fn(Command)>,
}

impl WebSeedsTab {
    pub fn new(send: Rc<dyn Fn(Command)>) -> Rc<Self> {
        let tab = Rc::new(Self { table: RowTable::new(None), torrent: RefCell::default(), send });
        tab.on("add", |tab| {
            tab.ask(
                (
                    &tr_as("PropertiesWidget", "Add web seed", "Add HTTP source"),
                    &tr("PropertiesWidget", "Add web seed:"),
                ),
                None,
            )
        });
        tab.on("edit", Self::edit);
        tab.on("remove", |tab| tab.change(tab.table.selected(|seed| Some(seed.url.clone())), Vec::new()));
        tab.on("copy", |tab| {
            let urls = tab.table.selected(|seed| Some(seed.shown.clone()));
            if !urls.is_empty() {
                tab.table.widget.clipboard().set_text(&urls.join("\n"));
            }
        });
        tab.table.add_keys(&[("F2", "table.edit"), ("Delete", "table.remove")]);
        let weak = Rc::downgrade(&tab);
        tab.table.on_activate(move || {
            weak.upgrade().as_ref().inspect(|tab| tab.edit());
        });
        let weak = Rc::downgrade(&tab);
        tab.table.set_menu(move || weak.upgrade().map(|tab| tab.menu()).unwrap_or_default());
        tab
    }

    fn on(self: &Rc<Self>, name: &str, run: fn(&Rc<Self>)) {
        let weak = Rc::downgrade(self);
        self.table.on(name, move || {
            weak.upgrade().as_ref().inspect(|tab| run(tab));
        });
    }

    pub fn show(&self, torrent: Option<&Arc<TorrentView>>) {
        let shown = self.torrent.borrow().as_ref().map(|torrent| torrent.id);
        if shown != torrent.map(|torrent| torrent.id) {
            self.table.clear();
        }
        *self.torrent.borrow_mut() = torrent.cloned();
        let seeds = torrent.iter().flat_map(|torrent| torrent.url_seeds.iter());
        self.table.update(seeds.map(|url| (WebSeed::new(url), Vec::new())).collect());
    }

    fn change(&self, remove: Vec<String>, add: Vec<String>) {
        if let Some(torrent) = self.torrent.borrow().as_ref().filter(|_| !remove.is_empty() || !add.is_empty()) {
            (self.send)(Command::Edit(vec![torrent.id], Edit::WebSeeds { remove, add }));
        }
    }

    fn edit(self: &Rc<Self>) {
        if let [seed] = &self.table.selected(|seed| Some(seed.clone()))[..] {
            self.ask(
                (&tr("PropertiesWidget", "Web seed editing"), &tr("PropertiesWidget", "Web seed URL:")),
                Some(seed.clone()),
            );
        }
    }

    /// Asks for a URL that takes the place of `old`.
    fn ask(self: &Rc<Self>, texts: (&str, &str), old: Option<WebSeed>) {
        let window = self.table.widget.root().and_downcast::<Window>();
        let (Some(window), Some(id)) = (window, self.torrent.borrow().as_ref().map(|torrent| torrent.id)) else {
            return;
        };
        let text = old.as_ref().map_or("http://www.", |old| &old.shown).to_owned();
        let weak = Rc::downgrade(self);
        ask_for_text(&window, texts, &text, if old.is_some() { -1 } else { 0 }, move |window, text| {
            let Some(tab) = weak.upgrade() else { return true };
            let torrent = tab.torrent.borrow().clone();
            let Some(torrent) = torrent.filter(|torrent| torrent.id == id) else { return true };
            if torrent.url_seeds.iter().any(|url| WebSeed::new(url).shown.to_lowercase() == text.to_lowercase()) {
                warn(window, "Millrace", &tr("PropertiesWidget", "This web seed is already in the list."));
                return false;
            }
            let Some(url) = Url::parse(text) else {
                warn(window, "Millrace", &fill(&tr("TorrentsController", "\"%1\" is not a valid URL"), &[text]));
                return false;
            };
            tab.change(old.iter().map(|old| old.url.clone()).collect(), vec![url.to_string()]);
            true
        });
    }

    fn menu(&self) -> Menu {
        let (menu, first, last) = (Menu::new(), Menu::new(), Menu::new());
        append(&first, &tr("PropertiesWidget", "Add web seed..."), "table.add", "list-add");
        if !self.table.selected(|_| Some(())).is_empty() {
            append(&first, &tr("PropertiesWidget", "Remove web seed"), "table.remove", "edit-clear");
            append(&last, &tr("PropertiesWidget", "Copy web seed URL"), "table.copy", "edit-copy");
            append(&last, &tr("PropertiesWidget", "Edit web seed URL..."), "table.edit", "edit-rename");
        }
        menu.append_section(None, &first);
        menu.append_section(None, &last);
        menu
    }
}
