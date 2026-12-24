//! The tree of RSS folders and feeds. Ported from upstream's `feedlistwidget.cpp`.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};
use std::sync::Arc;

use gtk4::gdk::{ContentProvider, DragAction};
use gtk4::glib::{self, Propagation};
use gtk4::prelude::*;
use gtk4::{
    Button, DragSource, DropTarget, EventControllerKey, Image, Label, ListBox, ListBoxRow, Orientation, PolicyType,
    ScrolledWindow, SelectionMode, SizeGroup, SizeGroupMode, gdk, pango,
};
use mr_config::{SettingsStore, Utf8PathBuf};
use mr_rss::{ItemView, RssView};
use serde_json::{Value, json};

use crate::icons;

const OPEN_FOLDERS: &str = "GUI/RSSWidget/OpenedFolders";
/// JSON, because upstream stores a Qt type.
const LAYOUT: &str = "GUI/Layout/RssFeedList";
const SEPARATOR: char = '\\';
const INDENT: i32 = 16;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Key {
    All,
    Unread,
    /// The path of a folder or a feed.
    Item(String),
}

#[derive(Clone, Debug, PartialEq)]
enum Icon {
    Named(&'static str),
    /// Of the site. The file may not exist.
    Site(Utf8PathBuf),
}

#[derive(Clone, Debug, PartialEq)]
struct Row {
    key: Key,
    depth: i32,
    text: String,
    icon: Icon,
    /// `None` for what is not a folder.
    is_open: Option<bool>,
}

/// The rows that show, from top to bottom. The two for all feeds come first in any order.
fn rows(view: &RssView, open: &HashSet<String>, is_descending: bool) -> Vec<Row> {
    let sticky = |key, text| Row { key, depth: 0, text, icon: Icon::Named("mail-inbox"), is_open: None };
    let mut rows =
        vec![sticky(Key::All, "All".to_owned()), sticky(Key::Unread, format!("Unread  ({})", view.unread()))];
    let mut below: HashMap<&str, Vec<(String, &ItemView)>> = HashMap::new();
    for item in &view.items {
        let text = format!("{}  ({})", item.name(), item.unread);
        below.entry(item.parent()).or_default().push((text, item));
    }
    for items in below.values_mut() {
        items.sort_by(|left, right| if is_descending { right.0.cmp(&left.0) } else { left.0.cmp(&right.0) });
    }
    add_below("", 0, &mut below, open, &mut rows);
    rows
}

fn add_below(
    parent: &str,
    depth: i32,
    below: &mut HashMap<&str, Vec<(String, &ItemView)>>,
    open: &HashSet<String>,
    rows: &mut Vec<Row>,
) {
    for (text, item) in below.remove(parent).unwrap_or_default() {
        let icon = match &item.feed {
            None => Icon::Named("directory"),
            Some(feed) if feed.is_loading => Icon::Named("loading"),
            Some(feed) if feed.has_error => Icon::Named("task-reject"),
            Some(feed) => Icon::Site(feed.icon.clone()),
        };
        let is_open = item.feed.is_none().then(|| open.contains(&item.path));
        rows.push(Row { key: Key::Item(item.path.clone()), depth, text, icon, is_open });
        if is_open == Some(true) {
            add_below(&item.path, depth + 1, below, open, rows);
        }
    }
}

fn ancestors(path: &str) -> impl Iterator<Item = &str> {
    path.match_indices(SEPARATOR).map(|(index, _)| &path[..index])
}

/// As upstream saves them. A folder that is open implies those around it.
fn innermost(rows: &[Row]) -> Vec<String> {
    let open = |row: &Row| match &row.key {
        Key::Item(path) if row.is_open == Some(true) => Some(path.clone()),
        _ => None,
    };
    let all: Vec<_> = rows.iter().filter_map(open).collect();
    let is_implied = |path: &String| all.iter().any(|other| ancestors(other).any(|around| around == path));
    all.iter().filter(|path| !is_implied(path)).cloned().collect()
}

pub struct FeedList {
    pub widget: gtk4::Box,
    pub list: ListBox,
    settings: Arc<SettingsStore>,
    arrow: Image,
    /// Gives rows without an arrow the same space, so that the depth alone decides where the icons are.
    arrows: SizeGroup,
    view: RefCell<Arc<RssView>>,
    rows: RefCell<Vec<Row>>,
    open: RefCell<HashSet<String>>,
    is_descending: Cell<bool>,
    selected: RefCell<Vec<Key>>,
    /// The one whose articles show.
    current: RefCell<Option<Key>>,
    /// True while an update moves the selection, which is not a choice of the user.
    is_updating: Cell<bool>,
    is_dragging: Cell<bool>,
    site_icons: RefCell<HashMap<Utf8PathBuf, gdk::Texture>>,
    on_current: Box<dyn Fn()>,
    on_move: Box<dyn Fn(Vec<String>, String)>,
}

impl FeedList {
    /// `on_current` hears of another current item. `on_move` gets the paths that were dropped and the folder.
    pub fn new(
        settings: Arc<SettingsStore>,
        on_current: impl Fn() + 'static,
        on_move: impl Fn(Vec<String>, String) + 'static,
    ) -> Rc<Self> {
        let list = ListBox::builder().selection_mode(SelectionMode::Multiple).activate_on_single_click(false).build();
        list.add_css_class("navigation-sidebar");
        let title = gtk4::Box::new(Orientation::Horizontal, 6);
        let arrow = Image::new();
        title.append(&Label::new(Some("RSS feeds")));
        title.append(&arrow);
        let header = Button::builder().child(&title).has_frame(false).build();
        let widget = gtk4::Box::new(Orientation::Vertical, 0);
        widget.append(&header);
        let scroll = ScrolledWindow::builder().child(&list).hscrollbar_policy(PolicyType::Never).vexpand(true).build();
        widget.append(&scroll);

        let layout: Value = serde_json::from_str(&settings.get(LAYOUT, String::new())).unwrap_or_default();
        let mut open: HashSet<String> = settings.get(OPEN_FOLDERS, Vec::<String>::new()).into_iter().collect();
        let around: Vec<_> = open.iter().flat_map(|path| ancestors(path)).map(str::to_owned).collect();
        open.extend(around);
        let feeds = Rc::new(Self {
            widget,
            list,
            settings,
            arrow,
            arrows: SizeGroup::new(SizeGroupMode::Both),
            view: RefCell::default(),
            rows: RefCell::default(),
            open: RefCell::new(open),
            is_descending: Cell::new(layout["descending"] == true),
            selected: RefCell::new(vec![Key::Unread]),
            current: RefCell::new(Some(Key::Unread)),
            is_updating: Cell::default(),
            is_dragging: Cell::default(),
            site_icons: RefCell::default(),
            on_current: Box::new(on_current),
            on_move: Box::new(on_move),
        });
        feeds.show_arrow();
        let weak = Rc::downgrade(&feeds);
        header.connect_clicked(move |_| {
            let Some(feeds) = weak.upgrade() else { return };
            feeds.is_descending.set(!feeds.is_descending.get());
            feeds.settings.set(LAYOUT, &json!({ "descending": feeds.is_descending.get() }).to_string());
            feeds.show_arrow();
            feeds.refresh();
        });
        let weak = Rc::downgrade(&feeds);
        feeds.list.connect_selected_rows_changed(move |_| {
            weak.upgrade().filter(|feeds| !feeds.is_updating.get()).inspect(|feeds| feeds.selection_changed());
        });
        feeds.open_with_keys();
        feeds.accept_moves();
        feeds
    }

    fn show_arrow(&self) {
        let name = if self.is_descending.get() { "pan-down-symbolic" } else { "pan-up-symbolic" };
        self.arrow.set_icon_name(Some(name));
    }

    pub fn update(self: &Rc<Self>, view: Arc<RssView>) {
        let old = self.view.replace(Arc::clone(&view));
        // A feed takes its title as its name once it was read.
        let feeds = view.items.iter().filter_map(|item| Some((item.feed.as_ref()?.uid.as_str(), &item.path)));
        let paths: HashMap<_, _> = feeds.collect();
        for item in &old.items {
            let new = item.feed.as_ref().and_then(|feed| paths.get(feed.uid.as_str()));
            new.filter(|new| ***new != item.path).inspect(|new| self.follow_move(&item.path, new));
        }
        self.refresh();
    }

    pub fn current(&self) -> Option<Key> {
        self.current.borrow().clone()
    }

    pub fn selected(&self) -> Vec<Key> {
        self.selected.borrow().clone()
    }

    /// Selects one item, and opens the folders around it.
    pub fn select(self: &Rc<Self>, key: Key) {
        if let Key::Item(path) = &key {
            self.open.borrow_mut().extend(ancestors(path).map(str::to_owned));
        }
        self.selected.replace(vec![key.clone()]);
        self.refresh();
        self.set_current(Some(key));
    }

    /// Open folders stay open under their new path.
    pub fn follow_move(&self, from: &str, to: &str) {
        let moved = |path: &str| {
            let rest = path.strip_prefix(from).filter(|rest| rest.is_empty() || rest.starts_with(SEPARATOR))?;
            Some(format!("{to}{rest}"))
        };
        let open = self.open.take().into_iter().map(|path| moved(&path).unwrap_or(path)).collect();
        self.open.replace(open);
        let follow = |key: &mut Key| {
            if let Key::Item(path) = key
                && let Some(new) = moved(path)
            {
                *path = new;
            }
        };
        self.selected.borrow_mut().iter_mut().for_each(follow);
        self.current.borrow_mut().iter_mut().for_each(follow);
    }

    /// Selects the row at a height, unless it is selected already. Below the last one, nothing stays selected.
    pub fn select_at(&self, y: f64) {
        match self.list.row_at_y(y as i32) {
            None => self.list.unselect_all(),
            Some(row) if !row.is_selected() => {
                self.list.unselect_all();
                self.list.select_row(Some(&row));
            }
            Some(_) => {}
        }
    }

    fn set_current(&self, key: Option<Key>) {
        if *self.current.borrow() != key {
            self.current.replace(key);
            (self.on_current)();
        }
    }

    fn selection_changed(&self) {
        let keys: Vec<_> = {
            let rows = self.rows.borrow();
            let index = |row: &ListBoxRow| usize::try_from(row.index()).ok();
            self.list.selected_rows().iter().filter_map(|row| Some(rows.get(index(row)?)?.key.clone())).collect()
        };
        let before = self.selected.replace(keys.clone());
        let current = self.current();
        let new = keys.iter().find(|key| !before.contains(key));
        let kept = current.clone().filter(|current| keys.contains(current));
        // As in upstream, the articles stay when nothing is selected any more.
        self.set_current(new.cloned().or(kept).or_else(|| keys.first().cloned()).or(current));
    }

    pub fn set_open(self: &Rc<Self>, path: &str, is_open: bool) {
        if is_open {
            self.open.borrow_mut().insert(path.to_owned());
        } else {
            self.open.borrow_mut().remove(path);
        }
        self.refresh();
    }

    fn refresh(self: &Rc<Self>) {
        let new = rows(&self.view.borrow(), &self.open.borrow(), self.is_descending.get());
        let shape = |rows: &[Row]| rows.iter().map(|row| (row.key.clone(), row.depth, row.is_open)).collect::<Vec<_>>();
        let old = self.rows.replace(new.clone());
        let is_same_list = shape(&old) == shape(&new);
        if is_same_list {
            for (index, (old, new)) in (0..).zip(old.iter().zip(&new)) {
                let content = self.list.row_at_index(index).and_then(|row| row.child());
                let Some(content) = content.filter(|_| old != new || matches!(new.icon, Icon::Site(_))) else {
                    continue;
                };
                if let Some(label) = content.last_child().and_downcast::<Label>() {
                    label.set_text(&new.text);
                    if let Some(image) = label.prev_sibling().and_downcast::<Image>() {
                        self.show_icon(&image, &new.icon);
                    }
                }
            }
        } else {
            self.is_updating.set(true);
            self.list.remove_all();
            new.iter().for_each(|row| self.list.append(&self.widget_for(row)));
            // The folders of a view that is still empty are not gone.
            if !self.view.borrow().items.is_empty() {
                self.settings.set(OPEN_FOLDERS, &innermost(&new));
            }
        }
        self.restore_selection(&old, &new, is_same_list);
        self.is_updating.set(false);
    }

    fn restore_selection(&self, old: &[Row], new: &[Row], is_same_list: bool) {
        let place = |rows: &[Row], key: &Key| rows.iter().position(|row| row.key == *key);
        let mut selected = self.selected();
        let last = selected.iter().find_map(|key| place(old, key));
        let had_any = !selected.is_empty();
        selected.retain(|key| place(new, key).is_some());
        if had_any && selected.is_empty() {
            // What took the place of the item that went.
            let next = last.map_or(1, |last| last.min(new.len() - 1));
            selected.push(new[next].key.clone());
        }
        self.is_updating.set(true);
        let is_shown = |(index, row): (i32, &Row)| {
            let is_selected = self.list.row_at_index(index).is_some_and(|row| row.is_selected());
            is_selected == selected.contains(&row.key)
        };
        if !is_same_list || !(0..).zip(new).all(is_shown) {
            self.list.unselect_all();
            for (index, _) in (0..).zip(new).filter(|(_, row)| selected.contains(&row.key)) {
                self.list.select_row(self.list.row_at_index(index).as_ref());
            }
        }
        self.is_updating.set(false);
        let is_gone = self.current.borrow().as_ref().is_some_and(|current| place(new, current).is_none());
        let first = selected.first().cloned();
        self.selected.replace(selected);
        if is_gone {
            self.set_current(first);
        }
    }

    fn widget_for(self: &Rc<Self>, row: &Row) -> gtk4::Box {
        let content = gtk4::Box::builder().spacing(4).margin_start(INDENT * row.depth).build();
        if let (Key::Item(path), Some(is_open)) = (&row.key, row.is_open) {
            let icon = if is_open { "pan-down-symbolic" } else { "pan-end-symbolic" };
            let arrow = Button::builder().icon_name(icon).has_frame(false).focusable(false).build();
            let (weak, path): (Weak<Self>, _) = (Rc::downgrade(self), path.clone());
            arrow.connect_clicked(move |_| {
                let (weak, path) = (weak.clone(), path.clone());
                // This replaces the button, which still handles the click.
                glib::idle_add_local_once(move || {
                    weak.upgrade().inspect(|feeds| feeds.set_open(&path, !is_open));
                });
            });
            self.arrows.add_widget(&arrow);
            content.append(&arrow);
        } else {
            let space = gtk4::Box::default();
            self.arrows.add_widget(&space);
            content.append(&space);
        }
        let image = Image::new();
        self.show_icon(&image, &row.icon);
        content.append(&image);
        let label = Label::builder().label(&row.text).xalign(0.0).ellipsize(pango::EllipsizeMode::End).build();
        content.append(&label);
        content
    }

    fn show_icon(&self, image: &Image, icon: &Icon) {
        let name = match icon {
            Icon::Named(name) => name,
            Icon::Site(file) => {
                let known = self.site_icons.borrow().get(file).cloned();
                let texture = known.or_else(|| gdk::Texture::from_filename(file).ok());
                if let Some(texture) = texture {
                    image.set_paintable(Some(&texture));
                    self.site_icons.borrow_mut().insert(file.clone(), texture);
                    return;
                }
                "application-rss"
            }
        };
        image.set_icon_name(Some(&icons::name(name)));
    }

    fn open_with_keys(self: &Rc<Self>) {
        let keys = EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| {
            let is_open = match key {
                gdk::Key::Right => true,
                gdk::Key::Left => false,
                _ => return Propagation::Proceed,
            };
            let Some(feeds) = weak.upgrade() else { return Propagation::Proceed };
            if let [Key::Item(path)] = &feeds.selected()[..] {
                let is_folder = feeds.view.borrow().item(path).is_some_and(|item| item.feed.is_none());
                if is_folder && feeds.open.borrow().contains(path) != is_open {
                    feeds.set_open(path, is_open);
                    let row = feeds.list.selected_rows().into_iter().next();
                    row.inspect(|row| {
                        row.grab_focus();
                    });
                }
            }
            Propagation::Stop
        });
        self.list.add_controller(keys);
    }

    /// The selected paths, if all of them can move.
    fn movable(&self) -> Option<Vec<String>> {
        let paths = self.selected().into_iter().map(|key| match key {
            Key::Item(path) => Some(path),
            Key::All | Key::Unread => None,
        });
        paths.collect::<Option<Vec<_>>>().filter(|paths| !paths.is_empty())
    }

    /// The folder at a height. `None` where nothing can be dropped.
    fn folder_at(&self, y: f64) -> Option<String> {
        let Some(row) = self.list.row_at_y(y as i32) else { return Some(String::new()) };
        let rows = self.rows.borrow();
        match rows.get(usize::try_from(row.index()).ok()?)? {
            Row { key: Key::Item(path), is_open: Some(_), .. } => Some(path.clone()),
            _ => None,
        }
    }

    fn accept_moves(self: &Rc<Self>) {
        let drag = DragSource::builder().actions(DragAction::MOVE).build();
        let weak = Rc::downgrade(self);
        drag.connect_prepare(move |_, _, y| {
            let feeds = weak.upgrade()?;
            feeds.list.row_at_y(y as i32)?;
            feeds.select_at(y);
            Some(ContentProvider::for_value(&feeds.movable()?.join("\n").to_value()))
        });
        let weak = Rc::downgrade(self);
        drag.connect_drag_begin(move |_, _| {
            weak.upgrade().inspect(|feeds| feeds.is_dragging.set(true));
        });
        let weak = Rc::downgrade(self);
        drag.connect_drag_end(move |_, _, _| {
            weak.upgrade().inspect(|feeds| feeds.is_dragging.set(false));
        });
        self.list.add_controller(drag);

        let target = DropTarget::new(String::static_type(), DragAction::MOVE);
        let weak = Rc::downgrade(self);
        target.connect_motion(move |_, _, y| {
            let feeds = weak.upgrade().filter(|feeds| feeds.is_dragging.get());
            feeds.and_then(|feeds| feeds.folder_at(y)).map_or(DragAction::empty(), |_| DragAction::MOVE)
        });
        let weak = Rc::downgrade(self);
        target.connect_drop(move |_, _, _, y| {
            // Texts from elsewhere are no feeds.
            let Some(feeds) = weak.upgrade().filter(|feeds| feeds.is_dragging.get()) else { return false };
            let (Some(paths), Some(folder)) = (feeds.movable(), feeds.folder_at(y)) else { return false };
            (feeds.on_move)(paths, folder);
            true
        });
        self.list.add_controller(target);
    }
}

#[cfg(test)]
mod tests {
    use mr_rss::FeedView;

    use super::*;

    fn view() -> RssView {
        let folder = |path: &str| ItemView { path: path.to_owned(), unread: 1, feed: None };
        let feed = |path: &str, is_loading, has_error| {
            let feed = FeedView {
                uid: path.to_owned(),
                url: String::new(),
                title: String::new(),
                refresh_interval: 0,
                is_loading,
                has_error,
                icon: "a.ico".into(),
                articles: Vec::new(),
            };
            ItemView { path: path.to_owned(), unread: 1, feed: Some(feed) }
        };
        let items = vec![
            folder("b"),
            folder("b\\c"),
            feed("a", false, false),
            feed("b\\c\\d", true, true),
            feed("b\\e", false, true),
        ];
        RssView { items, ..RssView::default() }
    }

    fn texts(open: &[&str], is_descending: bool) -> Vec<(i32, String)> {
        let open = open.iter().map(|path| (*path).to_owned()).collect();
        rows(&view(), &open, is_descending).into_iter().map(|row| (row.depth, row.text)).collect()
    }

    fn expected(rows: &[(i32, &str)]) -> Vec<(i32, String)> {
        rows.iter().map(|(depth, text)| (*depth, (*text).to_owned())).collect()
    }

    #[test]
    fn only_open_folders_show_what_is_in_them() {
        let closed = expected(&[(0, "All"), (0, "Unread  (3)"), (0, "a  (1)"), (0, "b  (1)")]);
        assert_eq!(texts(&[], false), closed);
        // An open folder in a closed one does not show.
        assert_eq!(texts(&["b\\c"], false), closed);
        let all =
            [(0, "All"), (0, "Unread  (3)"), (0, "b  (1)"), (1, "e  (1)"), (1, "c  (1)"), (2, "d  (1)"), (0, "a  (1)")];
        assert_eq!(texts(&["b", "b\\c"], true), expected(&all));
    }

    #[test]
    fn icons_tell_the_state_of_a_feed() {
        let open = ["b".to_owned(), "b\\c".to_owned()].into();
        let icons: Vec<_> = rows(&view(), &open, false).into_iter().skip(2).map(|row| row.icon).collect();
        let [folder, loading, error] = ["directory", "loading", "task-reject"].map(Icon::Named);
        assert_eq!(icons, [Icon::Site("a.ico".into()), folder.clone(), folder, loading, error]);
    }

    #[test]
    fn open_folders_are_saved_as_in_upstream() {
        let saved = |open: &[&str]| {
            let open = open.iter().map(|path| (*path).to_owned()).collect();
            innermost(&rows(&view(), &open, false))
        };
        assert_eq!(saved(&["b", "b\\c"]), ["b\\c"]);
        assert_eq!(saved(&["b"]), ["b"]);
        assert!(saved(&["b\\c"]).is_empty());
        assert_eq!(ancestors("a\\b\\c").collect::<Vec<_>>(), ["a", "a\\b"]);
    }
}
