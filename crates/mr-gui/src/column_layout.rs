//! The columns of a table: which ones show, their order and widths, and how they sort. A right click on a header opens a
//! menu for them. The layout is JSON under a key of its own, because upstream stores a Qt type.

use crate::scroll_place::keep_place;
use crate::texts::tr;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use gtk4::gio::{ListModel, Menu, MenuItem, SimpleAction, SimpleActionGroup};
use gtk4::prelude::*;
use gtk4::{
    ColumnView, ColumnViewColumn, ColumnViewSorter, CustomSorter, Ordering, Orientation, SortType, Sorter,
    SorterChange, Widget, glib,
};
use mr_config::SettingsStore;
use serde_json::{Value, json};

const WIDTH: &str = "width";
const IS_VISIBLE: &str = "visible";
const IS_DESCENDING: &str = "descending";

/// Which columns the menu of the headers can hide. It always offers to fit them to what they show.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Hides {
    /// All but the last one that shows.
    Any,
    AnyButMain,
    None,
}

/// The ID of a column, and whether it sorts in descending order.
type Sorting = (String, bool);

/// Hears of a new column that sorts what is equal.
type OnSecond = Box<dyn Fn(&str, bool)>;

pub struct ColumnLayout {
    table: ColumnView,
    actions: SimpleActionGroup,
    main: String,
    second: Rc<Second>,
    sorter: CustomSorter,
    cells: Rc<CellHooks>,
}

/// What a table does that sets the texts of its cells only once they are on the screen.
#[derive(Default)]
struct CellHooks {
    show_visible: RefCell<Option<Box<dyn Fn()>>>,
    show_all: RefCell<Option<Box<dyn Fn()>>>,
}

fn call(hook: &RefCell<Option<Box<dyn Fn()>>>) {
    if let Some(hook) = &*hook.borrow() {
        hook();
    }
}

/// The column that sorts what is equal. As in upstream, it is the one that sorted before the current one.
#[derive(Default)]
struct Second {
    sorting: RefCell<Sorting>,
    /// The sorter of that column, and whether it is turned around.
    by: RefCell<(Option<Sorter>, bool)>,
    on_change: RefCell<Option<OnSecond>>,
}

impl Second {
    /// The list has to be sorted again after this.
    fn set(&self, table: &ColumnView, sorting: Sorting) {
        let sorter = find(table, &sorting.0).and_then(|column| column.sorter());
        self.by.replace((sorter, sorting.1));
        self.sorting.replace(sorting);
    }

    fn compare(&self, left: &glib::Object, right: &glib::Object) -> Ordering {
        match &*self.by.borrow() {
            (Some(sorter), false) => sorter.compare(left, right),
            (Some(sorter), true) => sorter.compare(right, left),
            (None, _) => Ordering::Equal,
        }
    }
}

/// Sorts by the headers and then by the second column. A click on a header changes both, but sorts only once.
fn new_sorter(table: &ColumnView, second: &Rc<Second>) -> CustomSorter {
    let (headers, second) = (table.sorter(), Rc::clone(second));
    CustomSorter::new(move |left, right| {
        let order = headers.as_ref().map_or(Ordering::Equal, |headers| headers.compare(left, right));
        if order == Ordering::Equal { second.compare(left, right) } else { order }
    })
}

impl ColumnLayout {
    /// Every column needs an ID. Call this once the table has all of them. The main column shows if no other does, and
    /// sorts what is equal in a new profile. There the first column sorts, in the given `order`.
    pub fn new(table: &ColumnView, settings: &Arc<SettingsStore>, name: &str, main: &str, order: SortType) -> Self {
        Self::with_menu(table, settings, name, main, order, Hides::Any)
    }

    pub fn with_menu(
        table: &ColumnView,
        settings: &Arc<SettingsStore>,
        name: &str,
        main: &str,
        order: SortType,
        hides: Hides,
    ) -> Self {
        let cells = Rc::<CellHooks>::default();
        let shown = Rc::clone(&cells);
        keep_place(table, move || call(&shown.show_visible));
        let key = format!("GUI/Layout/{name}");
        let layout: Value = serde_json::from_str(&settings.get(&key, String::new())).unwrap_or_default();
        restore(table, &layout, order);
        ensure_visible(table, main);
        let stays = |id: &str| hides == Hides::None || (hides == Hides::AnyButMain && id == main);
        for column in columns(table).filter(|column| column.id().is_some_and(|id| stays(&id))) {
            column.set_visible(true);
        }
        let second = sorting(table, &layout["sort"][1]).unwrap_or_else(|| (main.to_owned(), false));

        let actions = SimpleActionGroup::new();
        let (menu, entries) = (Menu::new(), Menu::new());
        for column in columns(table) {
            let Some(id) = column.id() else { continue };
            let action = SimpleAction::new_stateful(&id, None, &column.is_visible().to_variant());
            let (toggled, owner) = (column.downgrade(), table.downgrade());
            action.connect_activate(move |_, _| {
                let (Some(column), Some(table)) = (toggled.upgrade(), owner.upgrade()) else { return };
                // One has to stay, or there is no header left to click.
                if !column.is_visible() || columns(&table).filter(ColumnViewColumn::is_visible).count() > 1 {
                    column.set_visible(!column.is_visible());
                }
            });
            let shown = action.downgrade();
            column.connect_visible_notify(move |column| {
                shown.upgrade().inspect(|action| action.set_state(&column.is_visible().to_variant()));
            });
            if hides == Hides::None {
                continue;
            }
            actions.add_action(&action);
            let item = MenuItem::new(column.title().as_deref(), Some(&format!("columns.{id}")));
            if stays(&id) {
                action.set_enabled(false);
            } else {
                item.set_attribute_value("hidden-when", Some(&"action-disabled".to_variant()));
            }
            entries.append_item(&item);
        }
        menu.append_section(None, &entries);
        let resize = SimpleAction::new("resize", None);
        let (owner, hooks) = (table.downgrade(), Rc::clone(&cells));
        resize.connect_activate(move |_, _| {
            call(&hooks.show_all);
            owner.upgrade().inspect(fit_to_contents);
        });
        actions.add_action(&resize);
        let last = Menu::new();
        last.append(Some(&tr("TransferListWidget", "Resize columns")), Some("columns.resize"));
        menu.append_section(None, &last);
        table.insert_action_group("columns", Some(&actions));
        for column in columns(table) {
            column.set_header_menu(Some(&menu));
        }
        let sorting = second;
        let second = Rc::<Second>::default();
        second.set(table, sorting);
        let sorter = new_sorter(table, &second);
        follow(table, Arc::clone(settings), key, Rc::clone(&second), &sorter);
        Self { table: table.clone(), actions, main: main.to_owned(), second, sorter, cells }
    }

    /// For a table that leaves out the cells that are not on the screen. `show_visible` runs after each layout and before
    /// the painting, and `show_all` before the columns are fitted to what the cells show.
    pub fn show_cells(&self, show_visible: impl Fn() + 'static, show_all: impl Fn() + 'static) {
        self.cells.show_visible.replace(Some(Box::new(show_visible)));
        self.cells.show_all.replace(Some(Box::new(show_all)));
    }

    /// Replaces the column that sorts what is equal. `on_change` hears when the user gets another one.
    pub fn keep_second(&self, id: String, is_descending: bool, on_change: impl Fn(&str, bool) + 'static) {
        self.second.set(&self.table, (id, is_descending));
        self.sorter.changed(SorterChange::Different);
        self.second.on_change.replace(Some(Box::new(on_change)));
    }

    /// Sorts by the headers. GTK remembers the header that was clicked before, but forgets it when the program ends.
    pub fn sorter(&self) -> Sorter {
        self.sorter.clone().upcast()
    }

    /// A column that is not available has no entry in the menu either.
    pub fn set_available(&self, id: &str, is_available: bool) {
        let Some(action) = self.actions.lookup_action(id).and_downcast::<SimpleAction>() else { return };
        if action.is_enabled() != is_available {
            action.set_enabled(is_available);
            find(&self.table, id).inspect(|column| column.set_visible(is_available));
            ensure_visible(&self.table, &self.main);
        }
    }
}

fn columns(table: &ColumnView) -> impl Iterator<Item = ColumnViewColumn> + use<> {
    let columns: Vec<_> = table.columns().iter::<ColumnViewColumn>().flatten().collect();
    columns.into_iter()
}

fn find(table: &ColumnView, id: &str) -> Option<ColumnViewColumn> {
    columns(table).find(|column| column.id().as_deref() == Some(id))
}

fn direction(is_descending: bool) -> SortType {
    if is_descending { SortType::Descending } else { SortType::Ascending }
}

fn ensure_visible(table: &ColumnView, main: &str) {
    if !columns(table).any(|column| column.is_visible()) {
        find(table, main).inspect(|column| column.set_visible(true));
    }
}

fn sorting(table: &ColumnView, saved: &Value) -> Option<Sorting> {
    let id = saved["id"].as_str().filter(|id| find(table, id).is_some())?;
    Some((id.to_owned(), saved[IS_DESCENDING] == true))
}

fn children(widget: &Widget) -> impl Iterator<Item = Widget> + use<> {
    std::iter::successors(widget.first_child(), Widget::next_sibling).filter(Widget::is_visible)
}

/// Fits the visible columns to their titles and to the rows that GTK has built, which are those near the screen.
fn fit_to_contents(table: &ColumnView) {
    let shown: Vec<_> = columns(table).filter(ColumnViewColumn::is_visible).collect();
    let header = table.first_child();
    let rows = header.iter().filter_map(Widget::next_sibling).flat_map(|list| children(&list));
    let mut rows: Vec<Vec<_>> = header.iter().cloned().chain(rows).map(|row| children(&row).collect()).collect();
    let measure = |cell: &Widget| {
        // GTK may keep the size from before a change of the fixed width.
        cell.queue_resize();
        cell.measure(Orientation::Horizontal, -1).1
    };
    // The cells of a row are not always in the order of the columns. A cell asks for the fixed width of its column, so
    // rising widths tell the order.
    for (column, width) in shown.iter().zip(1000..) {
        column.set_fixed_width(width);
    }
    for row in &mut rows {
        row.sort_by_cached_key(measure);
    }
    for column in &shown {
        column.set_fixed_width(-1);
    }
    let mut widths = vec![1; shown.len()];
    for row in &rows {
        for (cell, width) in row.iter().zip(&mut widths) {
            *width = measure(cell).max(*width);
        }
    }
    for (column, width) in shown.iter().zip(widths) {
        column.set_fixed_width(width);
    }
}

/// Columns that the layout does not name keep their places after the others.
fn restore(table: &ColumnView, layout: &Value, order: SortType) {
    let saved = layout["columns"].as_array().into_iter().flatten();
    let known = saved.filter_map(|saved| Some((find(table, saved["id"].as_str()?)?, saved)));
    for ((column, saved), position) in known.collect::<Vec<_>>().into_iter().zip(0..) {
        if columns(table).position(|other| other == column) != usize::try_from(position).ok() {
            // This moves a column that the table has already.
            table.insert_column(position, &column);
        }
        if let Some(width) = saved[WIDTH].as_i64().and_then(|width| i32::try_from(width).ok()) {
            column.set_fixed_width(if width > 0 { width } else { -1 });
        }
        if let Some(is_visible) = saved[IS_VISIBLE].as_bool() {
            column.set_visible(is_visible);
        }
    }
    let first = || Some((columns(table).next()?.id()?.into(), order == SortType::Descending));
    if let Some((id, is_descending)) = sorting(table, &layout["sort"][0]).or_else(first) {
        table.sort_by_column(find(table, &id).as_ref(), direction(is_descending));
    }
}

/// What sorts now.
fn first(table: &ColumnView) -> Option<Sorting> {
    let sorter = table.sorter().and_downcast::<ColumnViewSorter>()?;
    let id = sorter.primary_sort_column()?.id()?;
    Some((id.into(), sorter.primary_sort_order() == SortType::Descending))
}

fn describe(table: &ColumnView, second: &Sorting) -> Value {
    let column = |column: ColumnViewColumn| {
        let id = column.id().map(String::from);
        json!({ "id": id, WIDTH: column.fixed_width(), IS_VISIBLE: column.is_visible() })
    };
    let sort = first(table).into_iter().chain([second.clone()]);
    let sort = sort.map(|(id, is_descending)| json!({ "id": id, IS_DESCENDING: is_descending }));
    json!({ "columns": columns(table).map(column).collect::<Vec<_>>(), "sort": sort.collect::<Vec<_>>() })
}

/// Saves the layout after every change. A drag changes a width many times, so it waits until the program is idle.
fn follow(
    table: &ColumnView,
    settings: Arc<SettingsStore>,
    key: String,
    second: Rc<Second>,
    list_sorter: &CustomSorter,
) {
    let is_waiting = Rc::new(Cell::new(false));
    let owner = table.downgrade();
    let noted = Rc::clone(&second);
    let save = move || {
        if is_waiting.replace(true) {
            return;
        }
        let (is_waiting, owner) = (Rc::clone(&is_waiting), owner.clone());
        let (settings, key, second) = (Arc::clone(&settings), key.clone(), Rc::clone(&second));
        glib::idle_add_local_once(move || {
            is_waiting.set(false);
            owner.upgrade().inspect(|table| settings.set(&key, &describe(table, &second.sorting.borrow()).to_string()));
        });
    };
    for column in columns(table) {
        let (resized, shown) = (save.clone(), save.clone());
        column.connect_fixed_width_notify(move |_| resized());
        column.connect_visible_notify(move |_| shown());
    }
    let moved = save.clone();
    table.columns().connect_items_changed(move |_: &ListModel, _, _, _| moved());
    if let Some(sorter) = table.sorter().and_downcast::<ColumnViewSorter>() {
        let (last, owner) = (RefCell::new(first(table)), table.downgrade());
        // The sorter of the list knows the headers, so this must not keep it.
        let list_sorter = list_sorter.downgrade();
        sorter.connect_changed(move |_, change| {
            if let Some((table, now)) = owner.upgrade().and_then(|table| Some((table.clone(), first(&table)?))) {
                let before = last.replace(Some(now.clone())).filter(|before| before.0 != now.0);
                if let Some(before) = before {
                    noted.on_change.borrow().as_ref().inspect(|on_change| on_change(&before.0, before.1));
                    noted.set(&table, before);
                }
            }
            list_sorter.upgrade().inspect(|sorter| sorter.changed(change));
        });
        let turned = save.clone();
        sorter.connect_primary_sort_column_notify(move |_| save());
        sorter.connect_primary_sort_order_notify(move |_| turned());
    }
}
