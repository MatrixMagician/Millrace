//! The columns of a table: which ones show, their order and widths, and how they sort. A right click on a header opens a
//! menu for them. The layout is JSON under a key of its own, because upstream stores a Qt type.

use crate::texts::tr;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::gio::{ListModel, Menu, MenuItem, SimpleAction, SimpleActionGroup};
use gtk4::prelude::*;
use gtk4::{
    ColumnView, ColumnViewColumn, ColumnViewSorter, CustomSorter, MultiSorter, Orientation, SortType, Sorter, Widget,
    glib,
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

pub struct ColumnLayout {
    table: ColumnView,
    actions: SimpleActionGroup,
    main: String,
    second: Sorting,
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
        let owner = table.downgrade();
        resize.connect_activate(move |_, _| {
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
        follow(table, Arc::clone(settings), key, second.clone());
        Self { table: table.clone(), actions, main: main.to_owned(), second }
    }

    /// Sorts by the headers. GTK remembers the header that was clicked before, but forgets it when the program ends.
    pub fn sorter(&self) -> Sorter {
        let sorter = MultiSorter::new();
        if let Some(headers) = self.table.sorter() {
            sorter.append(headers);
        }
        let (id, is_descending) = &self.second;
        if let Some(second) = find(&self.table, id).and_then(|column| column.sorter()) {
            let is_descending = *is_descending;
            sorter.append(CustomSorter::new(move |left, right| {
                if is_descending { second.compare(right, left) } else { second.compare(left, right) }
            }));
        }
        sorter.upcast()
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

fn describe(table: &ColumnView, second: &Sorting) -> Value {
    let column = |column: ColumnViewColumn| {
        let id = column.id().map(String::from);
        json!({ "id": id, WIDTH: column.fixed_width(), IS_VISIBLE: column.is_visible() })
    };
    let sorter = table.sorter().and_downcast::<ColumnViewSorter>();
    let clicked =
        sorter.iter().flat_map(|sorter| (0..sorter.n_sort_columns()).map(|index| sorter.nth_sort_column(index)));
    let clicked = clicked.filter_map(|(column, order)| Some((column?.id()?.into(), order == SortType::Descending)));
    let sort = clicked.chain([second.clone()]).take(2);
    let sort = sort.map(|(id, is_descending)| json!({ "id": id, IS_DESCENDING: is_descending }));
    json!({ "columns": columns(table).map(column).collect::<Vec<_>>(), "sort": sort.collect::<Vec<_>>() })
}

/// Saves the layout after every change. A drag changes a width many times, so it waits until the program is idle.
fn follow(table: &ColumnView, settings: Arc<SettingsStore>, key: String, second: Sorting) {
    let is_waiting = Rc::new(Cell::new(false));
    let owner = table.downgrade();
    let save = move || {
        if is_waiting.replace(true) {
            return;
        }
        let (is_waiting, owner) = (Rc::clone(&is_waiting), owner.clone());
        let (settings, key, second) = (Arc::clone(&settings), key.clone(), second.clone());
        glib::idle_add_local_once(move || {
            is_waiting.set(false);
            owner.upgrade().inspect(|table| settings.set(&key, &describe(table, &second).to_string()));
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
        let turned = save.clone();
        sorter.connect_primary_sort_column_notify(move |_| save());
        sorter.connect_primary_sort_order_notify(move |_| turned());
    }
}
