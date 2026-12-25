//! A table whose rows change while the user works with them. Selected and open rows stay so.

use std::borrow::Cow;
use std::cell::{Ref, RefCell};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fmt::Debug;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::gio::{ListStore, Menu, SimpleAction, SimpleActionGroup};
use gtk4::glib::{self, BoxedAnyObject};
use gtk4::prelude::*;
use gtk4::{
    ColumnView, ColumnViewColumn, CustomSorter, GestureClick, Image, Label, ListItem, MultiSelection, MultiSorter,
    PickFlags, ScrolledWindow, ShortcutScope, SignalListItemFactory, SortListModel, SortType, SorterChange,
    TreeExpander, TreeListModel, TreeListRow, TreeListRowSorter, gdk, pango,
};
use mr_config::SettingsStore;

use crate::column_layout::ColumnLayout;
use crate::context_menu::{pop_up, select_row_at};
use crate::main_window::shortcuts;
use crate::row_style::stripe;

pub trait Row: PartialEq + 'static {
    type Column: Copy + Debug + 'static;
    const COLUMNS: &'static [Self::Column];
    /// Whether a row can have others below it.
    const IS_TREE: bool = false;
    const IS_OPEN_AT_FIRST: bool = false;

    fn title(column: Self::Column) -> Cow<'static, str>;

    fn is_number(_column: Self::Column) -> bool {
        false
    }

    fn is_shown_at_first(_column: Self::Column) -> bool {
        true
    }

    fn width(_column: Self::Column) -> i32 {
        100
    }

    /// Such a column shows no text.
    fn has_icons(_column: Self::Column) -> bool {
        false
    }

    /// The same for two versions of a row.
    fn key(&self) -> String;

    fn text(&self, column: Self::Column, is_open: bool) -> String;

    fn tooltip(&self, column: Self::Column) -> String;

    fn icon(&self, _column: Self::Column) -> Option<String> {
        None
    }

    fn compare(&self, other: &Self, column: Self::Column) -> Ordering;

    /// Rows with a place come first in any order.
    fn place(&self) -> Option<u8> {
        None
    }

    /// The class in the style sheet that colors the row.
    fn class(&self) -> Option<&'static str> {
        None
    }
}

struct Entry<R> {
    row: R,
    below: ListStore,
}

/// The cells on the screen.
type Bound<R> = Rc<RefCell<Vec<(<R as Row>::Column, ListItem)>>>;

/// Where the layout is saved, the column that always has something to show, and the order at first.
pub type SavedLayout<'a, R> = (&'a Arc<SettingsStore>, &'a str, <R as Row>::Column, SortType);

pub struct RowTable<R: Row> {
    /// Its actions are in the group `table`.
    pub widget: ScrolledWindow,
    pub layout: Option<ColumnLayout>,
    pub table: ColumnView,
    store: ListStore,
    bound: Bound<R>,
    actions: SimpleActionGroup,
}

fn entry<R: Row>(object: &glib::Object) -> Ref<'_, Entry<R>> {
    object.downcast_ref::<BoxedAnyObject>().expect("every row is boxed").borrow()
}

impl<R: Row> RowTable<R> {
    /// Without a layout there are no headers, and the rows keep the order in which they came.
    pub fn new(layout: Option<SavedLayout<R>>) -> Self {
        let bound: Bound<R> = Rc::default();
        let store = ListStore::new::<BoxedAnyObject>();
        let tree = TreeListModel::new(store.clone(), false, R::IS_OPEN_AT_FIRST, |object| {
            R::IS_TREE.then(|| entry::<R>(object).below.clone().upcast())
        });
        let table = ColumnView::builder().reorderable(true).show_column_separators(layout.is_some()).build();
        for column in R::COLUMNS {
            table.append_column(&new_column::<R>(*column, &bound, layout.is_none()));
        }
        let layout = layout.map(|(settings, name, main, order)| {
            ColumnLayout::new(&table, settings, name, &format!("{main:?}"), order)
        });
        let sorter = layout.as_ref().map(|layout| {
            let sorter = MultiSorter::new();
            sorter.append(CustomSorter::new(|left, right| {
                let place = |object| entry::<R>(object).row.place().unwrap_or(u8::MAX);
                place(left).cmp(&place(right)).into()
            }));
            sorter.append(layout.sorter());
            TreeListRowSorter::new(Some(sorter))
        });
        if layout.is_none() {
            table.first_child().inspect(|header| header.set_visible(false));
        }
        table.set_model(Some(&MultiSelection::new(Some(SortListModel::new(Some(tree.clone()), sorter)))));
        let cells = Rc::downgrade(&bound);
        tree.connect_items_changed(move |_, _, _, _| {
            let cells = cells.clone();
            // An open row shows less. It is only marked as open after this signal.
            glib::idle_add_local_once(move || {
                cells.upgrade().inspect(show_all::<R>);
            });
        });
        let widget = ScrolledWindow::builder().child(&table).hexpand(true).vexpand(true).build();
        let actions = SimpleActionGroup::new();
        widget.insert_action_group("table", Some(&actions));
        Self { widget, layout, table, store, bound, actions }
    }

    pub fn clear(&self) {
        self.store.remove_all();
    }

    /// Takes over new versions of the rows, each with those below it.
    pub fn update(&self, rows: Vec<(R, Vec<R>)>) {
        if !merge(&self.store, rows) {
            return;
        }
        if let Some(sorter) = self.table.sorter().filter(|_| self.layout.is_some()) {
            sorter.emit_by_name::<()>("changed", &[&SorterChange::Different]);
        }
        show_all::<R>(&self.bound);
    }

    /// What `pick` takes of the selected rows, from top to bottom.
    pub fn selected<T>(&self, pick: impl Fn(&R) -> Option<T>) -> Vec<T> {
        let Some(model) = self.table.model() else { return Vec::new() };
        let selection = model.selection();
        let count = u32::try_from(selection.size()).unwrap_or(u32::MAX);
        let rows = (0..count).filter_map(|index| model.item(selection.nth(index)).and_downcast::<TreeListRow>());
        rows.filter_map(|row| pick(&entry::<R>(&row.item()?).row)).collect()
    }

    pub fn on(&self, name: &str, run: impl Fn() + 'static) {
        let action = SimpleAction::new(name, None);
        action.connect_activate(move |_, _| run());
        self.actions.add_action(&action);
    }

    pub fn enable(&self, name: &str, is_enabled: bool) {
        let action = self.actions.lookup_action(name).and_downcast::<SimpleAction>();
        action.inspect(|action| action.set_enabled(is_enabled));
    }

    pub fn add_keys(&self, keys: &[(&str, &str)]) {
        self.table.add_controller(shortcuts(keys, ShortcutScope::Local));
    }

    /// Runs on a double click on a row, and on the enter key.
    pub fn on_activate(&self, run: impl Fn() + 'static) {
        self.table.connect_activate(move |_, _| run());
    }

    /// Runs when the user selects other rows.
    pub fn on_select(&self, run: impl Fn() + 'static) {
        if let Some(model) = self.table.model() {
            model.connect_selection_changed(move |_, _, _| run());
        }
    }

    /// Opens the menu on a right click, also below the last row. A row that is not selected gets selected first.
    pub fn set_menu(&self, menu: impl Fn() -> Menu + 'static) {
        let click = GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
        let (table, cells, owner) = (self.table.downgrade(), Rc::downgrade(&self.bound), self.widget.downgrade());
        click.connect_pressed(move |_, _, x, y| {
            let (Some(table), Some(cells), Some(owner)) = (table.upgrade(), cells.upgrade(), owner.upgrade()) else {
                return;
            };
            let hit = table.pick(x, y, PickFlags::DEFAULT);
            let header = table.first_child();
            if hit.zip(header).is_some_and(|(hit, header)| hit == header || hit.is_ancestor(&header)) {
                return;
            }
            let cells: Vec<ListItem> = cells.borrow().iter().map(|(_, item)| item.clone()).collect();
            select_row_at(&table, &cells, x, y);
            pop_up(&menu(), &owner, &table, x, y);
        });
        self.table.add_controller(click);
    }
}

/// Returns whether anything is different now.
fn merge<R: Row>(store: &ListStore, rows: Vec<(R, Vec<R>)>) -> bool {
    let objects = store.iter::<glib::Object>().flatten();
    let mut known: HashMap<_, _> = objects.map(|object| (entry::<R>(&object).row.key(), object.clone())).collect();
    let (mut kept, mut order, mut has_changed) = (HashSet::new(), Vec::new(), false);
    for (row, below) in rows {
        let (object, is_new) = match known.remove(&row.key()) {
            Some(object) => {
                if entry::<R>(&object).row != row {
                    let boxed = object.downcast_ref::<BoxedAnyObject>().expect("every row is boxed");
                    boxed.borrow_mut::<Entry<R>>().row = row;
                    has_changed = true;
                }
                (object, false)
            }
            None => {
                let below = ListStore::new::<BoxedAnyObject>();
                (BoxedAnyObject::new(Entry { row, below }).upcast::<glib::Object>(), true)
            }
        };
        let store_below = entry::<R>(&object).below.clone();
        has_changed |= merge(&store_below, below.into_iter().map(|row| (row, Vec::new())).collect());
        kept.insert(object.clone());
        order.push((object, is_new));
    }
    let count = store.n_items();
    store.retain(|object| kept.contains(object));
    has_changed |= store.n_items() != count;
    // New rows go where they are in the given order, together with those next to them.
    let mut index = 0;
    for run in order.chunk_by(|left, right| left.1 == right.1) {
        if run[0].1 {
            store.splice(index, 0, &run.iter().map(|(object, _)| object.clone()).collect::<Vec<_>>());
            has_changed = true;
        }
        index += u32::try_from(run.len()).unwrap_or(u32::MAX);
    }
    has_changed
}

fn show_all<R: Row>(bound: &Bound<R>) {
    for (column, item) in &*bound.borrow() {
        show::<R>(*column, item);
    }
}

fn show<R: Row>(column: R::Column, item: &ListItem) {
    let Some(tree_row) = item.item().and_downcast::<TreeListRow>() else { return };
    let (Some(object), Some(cell)) = (tree_row.item(), item.child()) else { return };
    let entry = entry::<R>(&object);
    let tooltip = entry.row.tooltip(column);
    if cell.tooltip_text().unwrap_or_default() != tooltip {
        cell.set_tooltip_text(Some(tooltip.as_str()).filter(|text| !text.is_empty()));
    }
    if let Some(image) = cell.downcast_ref::<Image>() {
        return image.set_icon_name(entry.row.icon(column).as_deref());
    }
    let label = match cell.downcast_ref::<TreeExpander>() {
        Some(expander) => {
            expander.set_list_row(Some(&tree_row));
            expander.set_hide_expander(entry.below.n_items() == 0);
            expander.child()
        }
        None => Some(cell),
    };
    let Some(label) = label.and_downcast::<Label>() else { return };
    let text = entry.row.text(column, tree_row.is_expanded());
    // Setting a text always lays the label out again.
    if label.text() != text {
        label.set_text(&text);
    }
    let classes: Vec<_> = entry.row.class().into_iter().collect();
    if label.css_classes() != classes {
        label.set_css_classes(&classes);
    }
}

fn new_column<R: Row>(column: R::Column, bound: &Bound<R>, fills_table: bool) -> ColumnViewColumn {
    let factory = SignalListItemFactory::new();
    let as_item = |item: &glib::Object| item.downcast_ref::<ListItem>().expect("a cell of a table").clone();
    let id = format!("{column:?}");
    let is_first = R::COLUMNS.first().is_some_and(|first| format!("{first:?}") == id);
    factory.connect_setup(move |_, item| {
        if R::has_icons(column) {
            as_item(item).set_child(Some(&Image::new()));
            return stripe(&as_item(item));
        }
        let alignment = if R::is_number(column) { 1.0 } else { 0.0 };
        let label = Label::builder().xalign(alignment).ellipsize(pango::EllipsizeMode::End).single_line_mode(true);
        let label = label.build();
        if R::IS_TREE && is_first {
            as_item(item).set_child(Some(&TreeExpander::builder().child(&label).build()));
        } else {
            as_item(item).set_child(Some(&label));
        }
        stripe(&as_item(item));
    });
    let cells = Rc::clone(bound);
    factory.connect_bind(move |_, item| {
        let item = as_item(item);
        show::<R>(column, &item);
        cells.borrow_mut().push((column, item));
    });
    let cells = Rc::clone(bound);
    factory.connect_unbind(move |_, item| {
        let item = as_item(item);
        cells.borrow_mut().retain(|(_, known)| *known != item);
    });
    let sorter =
        CustomSorter::new(move |left, right| entry::<R>(left).row.compare(&entry::<R>(right).row, column).into());
    ColumnViewColumn::builder()
        .id(id)
        .title(R::title(column))
        .factory(&factory)
        .sorter(&sorter)
        .resizable(true)
        .visible(R::is_shown_at_first(column))
        .fixed_width(if fills_table { -1 } else { R::width(column) })
        .expand(fills_table && !R::has_icons(column))
        .build()
}
