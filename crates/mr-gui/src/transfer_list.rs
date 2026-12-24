//! The table of torrents. Ported from upstream's `transferlistwidget.cpp`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::glib::BoxedAnyObject;
use gtk4::prelude::*;
use gtk4::{
    ColumnView, ColumnViewColumn, CssProvider, CustomFilter, CustomSorter, FilterChange, FilterListModel, Label,
    ListItem, MultiSelection, ProgressBar, STYLE_PROVIDER_PRIORITY_APPLICATION, ScrolledWindow, SignalListItemFactory,
    SortListModel, SortType, SorterChange, gdk, gio, pango, style_context_add_provider_for_display,
};
use mr_config::SettingsStore;
use mr_core::{SessionView, TorrentFilter, TorrentId, TorrentView};

use crate::column_layout::ColumnLayout;
use crate::columns::Column;
use crate::context_menu::select_row_at;
use crate::text_filter::TextFilter;

/// A bar is at least 150 pixels wide by default, so a narrow column would cut it off and show too much progress.
/// The rows of the sidebar are made for few entries, and leave no room for the counts.
const STYLE: &str = "columnview progressbar > trough, columnview progressbar > trough > progress { min-width: 0; } \
    .navigation-sidebar > row { min-height: 0; margin: 0; padding: 2px 6px; } \
    .pieces { color: @theme_selected_bg_color; background: @theme_base_color; border: 1px solid @borders; } \
    editablelabel.changed { font-style: italic; } \
    .log > row:not(:selected) .time { color: #6e7781; } .log.dark > row:not(:selected) .time { color: #6e7681; } \
    .log > row:not(:selected) .info { color: #0969da; } .log.dark > row:not(:selected) .info { color: #58a6ff; } \
    .log > row:not(:selected) .warning { color: #bc4c00; } \
    .log.dark > row:not(:selected) .warning { color: #db6d28; } \
    .log > row:not(:selected) .critical { color: #cf222e; } \
    .log.dark > row:not(:selected) .critical { color: #f85149; } \
    .enabled-plugin { color: green; } .disabled-plugin { color: red; } \
    .article-title { background: @theme_selected_bg_color; color: @theme_selected_fg_color; padding: 2px 5px; } \
    .article-line { padding: 1px 5px; } \
    row:not(:selected) .unread-article { color: #3584e4; } \
    window.splash { background: #2f67ba; color: white; } \
    window.splash .title { font-size: 300%; font-weight: bold; }";

/// The cells on the screen. Only these are compared with a new view of the session.
type Bound = Rc<RefCell<Vec<(Column, ListItem)>>>;

pub struct TransferList {
    pub widget: ScrolledWindow,
    pub table: ColumnView,
    store: gio::ListStore,
    rows: RefCell<HashMap<TorrentId, BoxedAnyObject>>,
    bound: Bound,
    filter: Rc<RefCell<TorrentFilter>>,
    text_filter: Rc<RefCell<Option<TextFilter>>>,
    row_filter: CustomFilter,
    layout: ColumnLayout,
}

fn as_row(row: &gtk4::glib::Object) -> &BoxedAnyObject {
    row.downcast_ref().expect("every row is a torrent")
}

fn torrent(row: &gtk4::glib::Object) -> Arc<TorrentView> {
    Arc::clone(&as_row(row).borrow::<Arc<TorrentView>>())
}

fn show(column: Column, item: &ListItem) {
    let (Some(row), Some(cell)) = (item.item(), item.child()) else { return };
    let torrent = torrent(&row);
    let text = column.text(&torrent);
    if let Some(label) = cell.downcast_ref::<Label>() {
        // Setting a text always lays the label out again.
        if label.text() != text {
            label.set_text(&text);
        }
    } else if let Some(bar) = cell.downcast_ref::<ProgressBar>() {
        if bar.text().as_deref() != Some(text.as_str()) {
            bar.set_text(Some(&text));
        }
        bar.set_fraction(torrent.progress);
    }
}

fn new_column(column: Column, bound: &Bound) -> ColumnViewColumn {
    let factory = SignalListItemFactory::new();
    let as_item = |item: &gtk4::glib::Object| item.downcast_ref::<ListItem>().expect("a cell of a table").clone();
    factory.connect_setup(move |_, item| {
        let item = as_item(item);
        if column == Column::Progress {
            item.set_child(Some(&ProgressBar::builder().show_text(true).build()));
        } else {
            let alignment = if column.is_number() { 1.0 } else { 0.0 };
            let label = Label::builder().xalign(alignment).ellipsize(pango::EllipsizeMode::End).single_line_mode(true);
            item.set_child(Some(&label.build()));
        }
    });
    let cells = Rc::clone(bound);
    factory.connect_bind(move |_, item| {
        let item = as_item(item);
        show(column, &item);
        cells.borrow_mut().push((column, item));
    });
    let cells = Rc::clone(bound);
    factory.connect_unbind(move |_, item| {
        let item = as_item(item);
        cells.borrow_mut().retain(|(_, known)| *known != item);
    });
    let sorter = CustomSorter::new(move |left, right| {
        let [left, right] = [left, right].map(|row| as_row(row).borrow::<Arc<TorrentView>>());
        column.compare(&left, &right).into()
    });
    ColumnViewColumn::builder()
        .id(column.id())
        .title(column.title())
        .factory(&factory)
        .sorter(&sorter)
        .resizable(true)
        .visible(column.is_shown_at_first())
        .fixed_width(if column == Column::Name { 300 } else { 100 })
        .build()
}

impl TransferList {
    pub fn new(settings: &Arc<SettingsStore>) -> Self {
        if let Some(display) = gdk::Display::default() {
            let style = CssProvider::new();
            style.load_from_string(STYLE);
            style_context_add_provider_for_display(&display, &style, STYLE_PROVIDER_PRIORITY_APPLICATION);
        }
        let bound = Bound::default();
        let store = gio::ListStore::new::<BoxedAnyObject>();
        let table = ColumnView::builder().reorderable(true).show_column_separators(true).build();
        for column in Column::ALL {
            table.append_column(&new_column(column, &bound));
        }
        // Qt starts in descending order.
        let layout = ColumnLayout::new(&table, settings, "TransferList", &Column::Name.id(), SortType::Descending);
        let filter: Rc<RefCell<TorrentFilter>> = Rc::default();
        let text_filter: Rc<RefCell<Option<TextFilter>>> = Rc::default();
        let (shown, text) = (Rc::clone(&filter), Rc::clone(&text_filter));
        let row_filter = CustomFilter::new(move |row| {
            let torrent = torrent(row);
            shown.borrow().matches(&torrent) && text.borrow().as_ref().is_none_or(|text| text.matches(&torrent))
        });
        let filtered = FilterListModel::new(Some(store.clone()), Some(row_filter.clone()));
        let sorted = SortListModel::new(Some(filtered), Some(layout.sorter()));
        table.set_model(Some(&MultiSelection::new(Some(sorted))));
        let widget = ScrolledWindow::builder().child(&table).hexpand(true).vexpand(true).build();
        Self { widget, table, store, rows: RefCell::default(), bound, filter, text_filter, row_filter, layout }
    }

    pub fn set_filter(&self, filter: TorrentFilter) {
        *self.filter.borrow_mut() = filter;
        self.row_filter.changed(FilterChange::Different);
    }

    /// Shows only torrents that also match `filter`.
    pub fn set_text_filter(&self, filter: Option<TextFilter>) {
        *self.text_filter.borrow_mut() = filter;
        self.row_filter.changed(FilterChange::Different);
    }

    /// Takes over a new view of the session.
    pub fn update(&self, view: &SessionView) {
        let mut rows = self.rows.borrow_mut();
        let mut has_changed = false;
        if rows.keys().any(|id| !view.torrents.contains_key(id)) {
            rows.retain(|id, _| view.torrents.contains_key(id));
            self.store.retain(|row| view.torrents.contains_key(&torrent(row).id));
        }
        let mut new = Vec::new();
        for (id, latest) in &view.torrents {
            match rows.get(id) {
                Some(row) => {
                    let mut shown = row.borrow_mut::<Arc<TorrentView>>();
                    if !Arc::ptr_eq(&shown, latest) {
                        *shown = Arc::clone(latest);
                        has_changed = true;
                    }
                }
                None => {
                    let row = BoxedAnyObject::new(Arc::clone(latest));
                    rows.insert(*id, row.clone());
                    new.push(row);
                }
            }
        }
        if !new.is_empty() {
            self.store.extend_from_slice(&new);
        }
        if has_changed {
            if *self.filter.borrow() != TorrentFilter::default() || self.text_filter.borrow().is_some() {
                self.row_filter.changed(FilterChange::Different);
            }
            if let Some(sorter) = self.table.sorter() {
                sorter.emit_by_name::<()>("changed", &[&SorterChange::Different]);
            }
            for (column, item) in self.bound.borrow().iter() {
                show(*column, item);
            }
        }
    }

    /// Without a queue there is no column for the place in it.
    pub fn set_queueing(&self, is_queueing: bool) {
        self.layout.set_available(&Column::QueuePosition.id(), is_queueing);
    }

    /// The selected torrents, in the order of the list.
    pub fn selected(&self) -> Vec<TorrentId> {
        let Some(model) = self.table.model() else { return Vec::new() };
        let selection = model.selection();
        let count = u32::try_from(selection.size()).unwrap_or(u32::MAX);
        (0..count).filter_map(|index| model.item(selection.nth(index))).map(|row| torrent(&row).id).collect()
    }

    pub fn selected_torrents(&self) -> Vec<Arc<TorrentView>> {
        let rows = self.rows.borrow();
        self.selected().iter().filter_map(|id| Some(torrent(rows.get(id)?.upcast_ref()))).collect()
    }

    /// Selects the row at a point of the table, unless it is selected already. Returns false if there is none.
    pub fn select_at(&self, x: f64, y: f64) -> bool {
        select_row_at(&self.table, self.bound.borrow().iter().map(|(_, item)| item), x, y)
    }

    /// Those that pass the filters, from top to bottom.
    pub fn shown(&self) -> Vec<TorrentId> {
        let model = self.table.model();
        let rows = model.iter().flat_map(|model| model.iter::<gtk4::glib::Object>().flatten());
        rows.map(|row| torrent(&row).id).collect()
    }

    pub fn name(&self, id: TorrentId) -> Option<String> {
        self.rows.borrow().get(&id).map(|row| row.borrow::<Arc<TorrentView>>().name.clone())
    }
}
