//! The table of torrents. Ported from upstream's `transferlistwidget.cpp`.

use std::cell::{Cell, RefCell};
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
use mr_core::{SessionView, TorrentFilter, TorrentId, TorrentState, TorrentView};

use crate::column_layout::ColumnLayout;
use crate::columns::Column;
use crate::context_menu::select_row_at;
use crate::peers_tab::{HIDES_ZEROS, HIDES_ZEROS_OF};
use crate::row_style::{self, configure_stripes, follow_darkness, set_class, state_class, stripe};
use crate::text_filter::TextFilter;

/// Upstream's keys for the column that sorts what is equal, by its number, and for its order. 1 is descending.
const SECOND_COLUMN: &str = "TransferList/SubSortColumn";
const SECOND_ORDER: &str = "TransferList/SubSortOrder";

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
    .log > row:not(:selected) .banned { color: #cf222e; } \
    .log.dark > row:not(:selected) .banned { color: #f85149; } \
    row:not(:selected) .enabled-plugin { color: green; } row:not(:selected) .disabled-plugin { color: red; } \
    .article-title { background: @theme_selected_bg_color; color: @theme_selected_fg_color; padding: 2px 5px; } \
    .article-line { padding: 1px 5px; } \
    row:not(:selected) .unread-article { color: #3584e4; } \
    .read-article { opacity: 0.55; } \
    window.splash { background: #2f67ba; color: white; } \
    window.splash .title { font-size: 300%; font-weight: bold; }";

/// For which torrents zero and infinity are left out.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum HidesZeros {
    #[default]
    Never,
    OfStopped,
    Always,
}

/// A cell that GTK has given a row.
struct Bound {
    column: Column,
    /// Whether it may show something old.
    is_stale: Cell<bool>,
}

/// GTK builds about 200 rows around the screen and gives each a new torrent when the order changes. Laying out all of
/// their texts takes longer than a frame, so a cell gets its text only once it is on the screen.
#[derive(Default)]
struct Cells {
    bound: RefCell<HashMap<ListItem, Bound>>,
    hides_zeros: Cell<HidesZeros>,
}

pub struct TransferList {
    pub widget: ScrolledWindow,
    pub table: ColumnView,
    store: gio::ListStore,
    rows: RefCell<HashMap<TorrentId, BoxedAnyObject>>,
    cells: Rc<Cells>,
    settings: Arc<SettingsStore>,
    filter: Rc<RefCell<TorrentFilter>>,
    text_filter: Rc<RefCell<Option<TextFilter>>>,
    row_filter: CustomFilter,
    filtered: FilterListModel,
    layout: ColumnLayout,
}

fn as_row(row: &gtk4::glib::Object) -> &BoxedAnyObject {
    row.downcast_ref().expect("every row is a torrent")
}

fn torrent(row: &gtk4::glib::Object) -> Arc<TorrentView> {
    Arc::clone(&as_row(row).borrow::<Arc<TorrentView>>())
}

impl Cells {
    fn text(&self, column: Column, torrent: &TorrentView) -> String {
        let hides = match self.hides_zeros.get() {
            HidesZeros::Never => false,
            HidesZeros::OfStopped => torrent.state == TorrentState::StoppedDownloading,
            HidesZeros::Always => true,
        };
        if hides && column.is_empty_value(torrent) { String::new() } else { column.text(torrent) }
    }

    /// Has to run when what the cells show may have changed. Those on the screen change at once.
    fn refresh(&self) {
        self.bound.borrow().values().for_each(|cell| cell.is_stale.set(true));
        self.show_stale(|item| item.child().is_some_and(|child| child.is_mapped()));
    }

    fn show_visible(&self) {
        self.show_stale(|item| item.child().is_some_and(|child| child.is_mapped()));
    }

    fn show_stale(&self, is_wanted: impl Fn(&ListItem) -> bool) {
        for (item, cell) in self.bound.borrow().iter() {
            if cell.is_stale.get() && is_wanted(item) {
                cell.is_stale.set(false);
                self.show(cell.column, item);
            }
        }
    }

    fn show(&self, column: Column, item: &ListItem) {
        let (Some(row), Some(cell)) = (item.item(), item.child()) else { return };
        let torrent = torrent(&row);
        let class = state_class(torrent.state);
        if !cell.has_css_class(&class) {
            let is_inactive = matches!(torrent.state, TorrentState::Error | TorrentState::StoppedDownloading);
            let is_bar = cell.is::<ProgressBar>();
            let kept = if is_bar { ["horizontal"].as_slice() } else { &[] };
            let inactive = if is_bar && is_inactive { ["inactive"].as_slice() } else { &[] };
            cell.set_css_classes(&[kept, inactive, &[class.as_str()]].concat());
        }
        show_text(&cell, &self.text(column, &torrent), torrent.progress);
    }
}

fn show_text(cell: &gtk4::Widget, text: &str, progress: f64) {
    if let Some(label) = cell.downcast_ref::<Label>() {
        // Setting a text always lays the label out again.
        if label.text() != text {
            label.set_text(text);
        }
    } else if let Some(bar) = cell.downcast_ref::<ProgressBar>() {
        if bar.text().as_deref() != Some(text) {
            bar.set_text(Some(text));
        }
        bar.set_fraction(progress);
    }
}

fn new_column(column: Column, cells: &Rc<Cells>) -> ColumnViewColumn {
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
        stripe(&item);
    });
    let shown = Rc::clone(cells);
    factory.connect_bind(move |_, item| {
        shown.bound.borrow_mut().insert(as_item(item), Bound { column, is_stale: Cell::new(true) });
    });
    let cells = Rc::clone(cells);
    factory.connect_unbind(move |_, item| {
        cells.bound.borrow_mut().remove(&as_item(item));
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
            style.load_from_string(&format!("{STYLE} {}", row_style::style()));
            style_context_add_provider_for_display(&display, &style, STYLE_PROVIDER_PRIORITY_APPLICATION);
        }
        let cells = Rc::<Cells>::default();
        let store = gio::ListStore::new::<BoxedAnyObject>();
        let table = ColumnView::builder().reorderable(true).show_column_separators(true).build();
        for column in Column::ALL {
            table.append_column(&new_column(column, &cells));
        }
        follow_darkness(&table);
        // Qt starts in descending order.
        let layout = ColumnLayout::new(&table, settings, "TransferList", &Column::Name.id(), SortType::Descending);
        let second = usize::try_from(settings.get(SECOND_COLUMN, Column::Name as i32)).ok();
        let second = second.and_then(|number| Column::ALL.get(number)).unwrap_or(&Column::Name);
        let store_second = Arc::clone(settings);
        layout.keep_second(second.id(), settings.get(SECOND_ORDER, 0) != 0, move |id, is_descending| {
            if let Some(column) = Column::ALL.into_iter().find(|column| column.id() == id) {
                store_second.set(SECOND_COLUMN, &(column as i32));
                store_second.set(SECOND_ORDER, &i32::from(is_descending));
            }
        });
        let (visible, all) = (Rc::clone(&cells), Rc::clone(&cells));
        layout.show_cells(move || visible.show_visible(), move || all.show_stale(|_| true));
        let filter: Rc<RefCell<TorrentFilter>> = Rc::default();
        let text_filter: Rc<RefCell<Option<TextFilter>>> = Rc::default();
        let (shown, text) = (Rc::clone(&filter), Rc::clone(&text_filter));
        let row_filter = CustomFilter::new(move |row| {
            let torrent = torrent(row);
            shown.borrow().matches(&torrent) && text.borrow().as_ref().is_none_or(|text| text.matches(&torrent))
        });
        let filtered = FilterListModel::new(Some(store.clone()), None::<CustomFilter>);
        let sorted = SortListModel::new(Some(filtered.clone()), Some(layout.sorter()));
        table.set_model(Some(&MultiSelection::new(Some(sorted))));
        let widget = ScrolledWindow::builder().child(&table).hexpand(true).vexpand(true).build();
        let (rows, settings) = (RefCell::default(), Arc::clone(settings));
        let list =
            Self { widget, table, store, rows, cells, settings, filter, text_filter, row_filter, filtered, layout };
        list.configure();
        list
    }

    /// Follows the settings for the look of the rows.
    pub fn configure(&self) {
        let is_on = |key, default| self.settings.get(key, default);
        configure_stripes(&self.table, &self.settings);
        let has_colors = is_on("GUI/TransferList/UseTorrentStatesColors", true);
        set_class(&self.table, "state-colors", has_colors);
        // Without colors for the text the bars have none to follow.
        set_class(
            &self.table,
            "bar-colors",
            has_colors && is_on("GUI/TransferList/ProgressBarFollowsTextColor", false),
        );
        let hides = match (is_on(HIDES_ZEROS, false), self.settings.get(HIDES_ZEROS_OF, 0)) {
            (false, _) => HidesZeros::Never,
            (true, 1) => HidesZeros::OfStopped,
            (true, _) => HidesZeros::Always,
        };
        if self.cells.hides_zeros.replace(hides) != hides {
            self.cells.refresh();
        }
    }

    pub fn set_filter(&self, filter: TorrentFilter) {
        *self.filter.borrow_mut() = filter;
        self.filter_again();
    }

    /// Shows only torrents that also match `filter`.
    pub fn set_text_filter(&self, filter: Option<TextFilter>) {
        *self.text_filter.borrow_mut() = filter;
        self.filter_again();
    }

    fn filter_again(&self) {
        let is_needed = *self.filter.borrow() != TorrentFilter::default() || self.text_filter.borrow().is_some();
        if !is_needed {
            // Looking a row up takes longer with a filter, even if every row passes it.
            self.filtered.set_filter(None::<&CustomFilter>);
        } else if self.filtered.filter().is_none() {
            self.filtered.set_filter(Some(&self.row_filter));
        } else {
            self.row_filter.changed(FilterChange::Different);
        }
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
            self.filter_again();
            if let Some(sorter) = self.table.sorter() {
                sorter.emit_by_name::<()>("changed", &[&SorterChange::Different]);
            }
            self.cells.refresh();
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
        let cells: Vec<ListItem> = self.cells.bound.borrow().keys().cloned().collect();
        select_row_at(&self.table, &cells, x, y)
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
