//! The lists beside the transfer list that filter it. Ported from upstream's
//! `transferlistfilterswidget.cpp`.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::gio::Menu;
use gtk4::prelude::*;
use gtk4::{
    Expander, GestureClick, Image, Label, ListBox, ListBoxRow, Orientation, PolicyType, ScrolledWindow, SelectionMode,
    gdk, pango,
};
use mr_config::SettingsStore;
use mr_core::{SessionView, StatusFilter, TorrentFilter};

use crate::context_menu::pop_up;
use crate::favicons::site;
use crate::icons;
use crate::menus::section;
use crate::sidebar_rows::{Key, Options, Row, Section};
use crate::texts::{Phrase, phrase};

const SELECTED_STATUS: &str = "TransferListFilters/selectedFilterIndex";
const INDENT: i32 = 16;
/// Of every section, for the torrents that the list shows.
const TORRENT_ENTRIES: [(Phrase, &str, &str); 4] = [
    (phrase("TagFilterWidget", "Start torrents", ""), "win.start-shown", "torrent-start"),
    (phrase("TagFilterWidget", "Force start torrents", ""), "win.force-start-shown", "torrent-start-forced"),
    (phrase("TagFilterWidget", "Stop torrents", ""), "win.stop-shown", "torrent-stop"),
    (phrase("TagFilterWidget", "Remove torrents", ""), "win.remove-shown", "list-remove"),
];

#[derive(Clone)]
pub struct Sidebar {
    pub widget: ScrolledWindow,
    inner: Rc<Inner>,
}

struct Inner {
    settings: Arc<SettingsStore>,
    lists: Vec<List>,
    /// True while an update moves the selection, which is not a choice of the user.
    is_updating: Cell<bool>,
    is_hidden: Cell<bool>,
    /// Those of trackers, by their sites.
    site_icons: RefCell<HashMap<String, gdk::Texture>>,
    shown: RefCell<TorrentFilter>,
    on_change: Box<dyn Fn(&TorrentFilter)>,
}

struct List {
    section: Section,
    expander: Expander,
    list: ListBox,
    rows: RefCell<Vec<Row>>,
    selected: RefCell<Key>,
}

impl Sidebar {
    /// Calls `on_change` with each new filter, but not with the first one.
    pub fn new(settings: Arc<SettingsStore>, on_change: impl Fn(&TorrentFilter) + 'static) -> Self {
        let column = gtk4::Box::new(Orientation::Vertical, 2);
        let index = usize::try_from(settings.get(SELECTED_STATUS, 0_i32)).unwrap_or(0);
        let status = StatusFilter::ALL.get(index).copied().unwrap_or_default();
        let new_list = |section: Section| {
            let list = ListBox::builder().selection_mode(SelectionMode::Browse).build();
            list.add_css_class("navigation-sidebar");
            let expander = Expander::builder()
                .label(section.title())
                .expanded(settings.get(section.setting(), true))
                .child(&list)
                .build();
            column.append(&expander);
            let selected = if section == Section::Status { Key::Status(status) } else { section.any() };
            List { section, expander, list, rows: RefCell::default(), selected: RefCell::new(selected) }
        };
        let lists: Vec<List> = Section::ALL.into_iter().map(new_list).collect();
        let widget = ScrolledWindow::builder().child(&column).hscrollbar_policy(PolicyType::Never).build();
        let inner = Rc::new(Inner {
            settings,
            lists,
            is_updating: Cell::new(false),
            is_hidden: Cell::new(false),
            site_icons: RefCell::default(),
            shown: RefCell::default(),
            on_change: Box::new(on_change),
        });
        inner.show_sections();
        *inner.shown.borrow_mut() = inner.filter();
        for (index, list) in inner.lists.iter().enumerate() {
            let weak = Rc::downgrade(&inner);
            list.list.connect_row_selected(move |_, row| {
                if let (Some(inner), Some(row)) = (weak.upgrade(), row) {
                    inner.select(index, row);
                }
            });
            // Not the list itself, which drops its children when its rows change.
            let (weak, owner) = (Rc::downgrade(&inner), column.downgrade());
            let click = GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
            click.connect_pressed(move |_, _, x, y| {
                let (Some(inner), Some(owner)) = (weak.upgrade(), owner.upgrade()) else { return };
                let list = &inner.lists[index];
                if let Some(row) = list.list.row_at_y(y as i32) {
                    list.list.select_row(Some(&row));
                }
                pop_up(&list.menu(), &owner, &list.list, x, y);
            });
            list.list.add_controller(click);
            let weak = Rc::downgrade(&inner);
            list.expander.connect_expanded_notify(move |expander| {
                if let Some(inner) = weak.upgrade() {
                    inner.settings.set(inner.lists[index].section.setting(), &expander.is_expanded());
                    inner.report();
                }
            });
        }
        Self { widget, inner }
    }

    pub fn filter(&self) -> TorrentFilter {
        self.inner.shown.borrow().clone()
    }

    /// The name of the selected category, tag or tracker.
    pub fn selected(&self, section: Section) -> Option<String> {
        let list = self.inner.lists.iter().find(|list| list.section == section)?;
        list.selected.borrow().name().map(str::to_owned)
    }

    /// The categories, tags or trackers with the numbers of their torrents.
    pub fn names(&self, section: Section) -> Vec<(String, usize)> {
        let lists = self.inner.lists.iter().filter(|list| list.section == section);
        let named = |row: &Row| Some((row.key.name()?.to_owned(), row.count));
        lists.flat_map(|list| list.rows.borrow().iter().filter_map(named).collect::<Vec<_>>()).collect()
    }

    /// Takes over the icon of a site for all its trackers.
    pub fn set_site_icon(&self, site: &str, icon: gdk::Texture) {
        self.inner.site_icons.borrow_mut().insert(site.to_owned(), icon);
        let icons = self.inner.site_icons.borrow();
        for list in &self.inner.lists {
            for (row, index) in list.rows.borrow().iter().zip(0..) {
                let content = list.list.row_at_index(index).and_then(|row| row.child());
                if let Some(image) = content.and_then(|content| content.first_child()).and_downcast::<Image>() {
                    show_icon(&image, &row.key, &icons);
                }
            }
        }
    }

    pub fn set_visible(&self, is_visible: bool) {
        self.widget.set_visible(is_visible);
        self.inner.is_hidden.set(!is_visible);
        self.inner.report();
    }

    /// Takes over a new view of the session, and settings that changed.
    pub fn update(&self, view: &SessionView) {
        self.inner.is_updating.set(true);
        self.inner.show_sections();
        let options = self.inner.options();
        for list in &self.inner.lists {
            list.update(list.section.rows(view, options), &self.inner.site_icons.borrow());
        }
        self.inner.is_updating.set(false);
        self.inner.report();
    }
}

impl Inner {
    fn options(&self) -> Options {
        Options {
            hides_empty_statuses: self.settings.get("TransferListFilters/HideZeroStatusFilters", false),
            separates_tracker_status: self.settings.get("TransferListFilters/SeparateTrackerStatusFilter", false),
        }
    }

    fn show_sections(&self) {
        let is_separate = self.options().separates_tracker_status;
        for list in self.lists.iter().filter(|list| list.section == Section::TrackerStatus) {
            list.expander.set_visible(is_separate);
        }
    }

    fn select(&self, list: usize, row: &ListBoxRow) {
        if self.is_updating.get() {
            return;
        }
        let list = &self.lists[list];
        let index = usize::try_from(row.index()).unwrap_or(0);
        let Some(key) = list.rows.borrow().get(index).map(|row| row.key.clone()) else { return };
        if let Key::Status(status) = key {
            let index = StatusFilter::ALL.iter().position(|known| *known == status).unwrap_or(0);
            self.settings.set(SELECTED_STATUS, &i32::try_from(index).unwrap_or(0));
        }
        *list.selected.borrow_mut() = key;
        self.report();
    }

    /// A closed section filters nothing. Without the sidebar only the status filters, as upstream does.
    fn filter(&self) -> TorrentFilter {
        let mut filter = TorrentFilter::default();
        let is_active = |list: &&List| match (self.is_hidden.get(), list.section) {
            (true, section) => section == Section::Status,
            // `is_visible` would also ask the parents.
            (false, _) => list.expander.get_visible() && list.expander.is_expanded(),
        };
        for list in self.lists.iter().filter(is_active) {
            list.selected.borrow().apply(&mut filter);
        }
        filter
    }

    fn report(&self) {
        let filter = self.filter();
        if *self.shown.borrow() != filter {
            self.shown.borrow_mut().clone_from(&filter);
            (self.on_change)(&filter);
        }
    }
}

fn show_icon(image: &Image, key: &Key, site_icons: &HashMap<String, gdk::Texture>) {
    let of_site = match key {
        Key::Tracker(Some(host)) => site_icons.get(site(host)),
        _ => None,
    };
    match of_site {
        Some(icon) => image.set_paintable(Some(icon)),
        None => image.set_icon_name(Some(&icons::name(key.icon()))),
    }
}

impl List {
    fn menu(&self) -> Menu {
        let menu = Menu::new();
        menu.append_section(None, &section(&self.section.entries(&self.selected.borrow())));
        menu.append_section(None, &section(&TORRENT_ENTRIES.map(|(label, action, icon)| (label.tr(), action, icon))));
        menu
    }

    fn update(&self, rows: Vec<Row>, site_icons: &HashMap<String, gdk::Texture>) {
        let is_same_list = {
            let shown = self.rows.borrow();
            shown.len() == rows.len() && shown.iter().zip(&rows).all(|(old, new)| old.key == new.key)
        };
        if is_same_list {
            for (index, (old, new)) in self.rows.borrow().iter().zip(&rows).enumerate() {
                if old.count != new.count
                    && let Some(label) = self.label(index)
                {
                    label.set_text(&new.text);
                    label.set_tooltip_text(Some(&new.text));
                }
            }
            *self.rows.borrow_mut() = rows;
            return;
        }
        self.list.remove_all();
        for row in &rows {
            let indent = INDENT * i32::try_from(row.depth).unwrap_or(0);
            let label = Label::builder()
                .label(&row.text)
                .tooltip_text(&row.text)
                .xalign(0.0)
                .ellipsize(pango::EllipsizeMode::End)
                .build();
            let content = gtk4::Box::builder().spacing(6).margin_start(indent).build();
            let image = Image::new();
            show_icon(&image, &row.key, site_icons);
            content.append(&image);
            content.append(&label);
            self.list.append(&content);
        }
        let selected = rows.iter().position(|row| row.key == *self.selected.borrow());
        if selected.is_none() {
            *self.selected.borrow_mut() = self.section.any();
        }
        let selected = i32::try_from(selected.unwrap_or(0)).unwrap_or(0);
        *self.rows.borrow_mut() = rows;
        self.list.select_row(self.list.row_at_index(selected).as_ref());
    }

    fn label(&self, index: usize) -> Option<Label> {
        self.list.row_at_index(i32::try_from(index).ok()?)?.child()?.last_child()?.downcast().ok()
    }
}
