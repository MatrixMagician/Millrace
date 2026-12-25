//! The tree of files, for the add dialog and for a torrent. Ported from upstream's `torrentcontentwidget.cpp`.

use std::borrow::Cow;
use std::cell::{Cell, Ref, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::gio::{ListStore, Menu, SimpleAction, SimpleActionGroup};
use gtk4::glib::{self, BoxedAnyObject, VariantTy};
use gtk4::prelude::*;
use gtk4::{
    AlertDialog, CheckButton, ColumnView, ColumnViewColumn, CustomSorter, GestureClick, Label, ListItem,
    MultiSelection, NamedAction, ProgressBar, ScrolledWindow, Shortcut, ShortcutController, ShortcutTrigger,
    SignalListItemFactory, SortListModel, SortType, SorterChange, TreeExpander, TreeListModel, TreeListRow,
    TreeListRowSorter, Window, gdk, pango,
};
use mr_config::{SettingsStore, Utf8PathBuf};
use mr_core::ContentLayout;
use mr_net::friendly_unit;
use pcre2::bytes::Regex;

use crate::batch_rename::{Failures, NewPaths, rename_files};
use crate::column_layout::{ColumnLayout, Hides};
use crate::columns::percent;
use crate::context_menu::pop_up;
use crate::dialogs::ask_for_name;
use crate::file_tree::{Check, Contents, Node, Priority, Progress};
use crate::menus::append;
use crate::row_style::stripe;
use crate::text_filter::{PatternFormat, compile};
use crate::texts::tr;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Column {
    Name,
    Size,
    Progress,
    Priority,
    Remaining,
    Availability,
}

impl Column {
    fn title(self) -> Cow<'static, str> {
        match self {
            Self::Name => tr("TorrentContentModel", "Name"),
            Self::Size => tr("TorrentContentModel", "Total Size"),
            Self::Progress => tr("TorrentContentModel", "Progress"),
            Self::Priority => tr("TorrentContentModel", "Download Priority"),
            Self::Remaining => tr("TorrentContentModel", "Remaining"),
            Self::Availability => tr("TorrentContentModel", "Availability"),
        }
    }

    fn is_number(self) -> bool {
        !matches!(self, Self::Name | Self::Priority)
    }
}

/// What the user wants of the files.
#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    /// Of all files.
    Prioritize(Vec<u8>),
    /// From the old path to the new one. This and the rest only come for a torrent.
    RenameFolder(Utf8PathBuf, Utf8PathBuf),
    RenameFiles(Vec<(Utf8PathBuf, Utf8PathBuf)>),
    Open(Rc<Node>),
    OpenFolder(Rc<Node>),
    CopyPath(Rc<Node>),
}

struct Inner {
    settings: Arc<SettingsStore>,
    contents: RefCell<Contents>,
    /// `Some(None)` is a pattern that is not valid.
    filter: RefCell<Option<Option<Regex>>>,
    top: ListStore,
    tree: TreeListModel,
    selection: MultiSelection,
    /// The cells on the screen.
    bound: RefCell<Vec<(Column, ListItem)>>,
    /// Tells a change by the program from a click.
    is_showing: Cell<bool>,
    /// The files of a torrent only change once the session has changed them.
    is_torrent: bool,
    /// Whether the files have a place on the disk.
    has_location: Cell<bool>,
    on_request: Box<dyn Fn(Request)>,
}

pub struct FileList {
    pub widget: ScrolledWindow,
    pub table: ColumnView,
    inner: Rc<Inner>,
}

fn node(object: &glib::Object) -> Rc<Node> {
    let object = object.downcast_ref::<BoxedAnyObject>().expect("every row is a file or a folder");
    Rc::clone(&object.borrow::<Rc<Node>>())
}

fn node_of_row(row: &TreeListRow) -> Option<Rc<Node>> {
    row.item().as_ref().map(node)
}

fn store(nodes: &[Rc<Node>]) -> ListStore {
    nodes.iter().filter(|node| node.is_shown).map(|node| BoxedAnyObject::new(Rc::clone(node))).collect()
}

fn as_item(item: &glib::Object) -> ListItem {
    item.downcast_ref::<ListItem>().expect("a cell of a table").clone()
}

impl FileList {
    /// `on_change` runs after a change of priorities by the user.
    pub fn new(settings: Arc<SettingsStore>, on_change: impl Fn() + 'static) -> Self {
        Self::build(settings, false, move |_| on_change())
    }

    pub fn for_torrent(settings: Arc<SettingsStore>, on_request: impl Fn(Request) + 'static) -> Self {
        Self::build(settings, true, on_request)
    }

    fn build(settings: Arc<SettingsStore>, is_torrent: bool, on_request: impl Fn(Request) + 'static) -> Self {
        let top = ListStore::new::<BoxedAnyObject>();
        let tree = TreeListModel::new(top.clone(), false, false, |object| {
            let node = node(object);
            node.is_folder().then(|| store(&node.children).upcast())
        });
        let table = ColumnView::builder().show_column_separators(true).reorderable(true).build();
        let sorted = SortListModel::new(Some(tree.clone()), None::<TreeListRowSorter>);
        let selection = MultiSelection::new(Some(sorted.clone()));
        let inner = Rc::new(Inner {
            settings: Arc::clone(&settings),
            contents: RefCell::default(),
            filter: RefCell::default(),
            top,
            tree,
            selection: selection.clone(),
            bound: RefCell::default(),
            is_showing: Cell::new(false),
            is_torrent,
            has_location: Cell::new(false),
            on_request: Box::new(on_request),
        });
        let columns: &[Column] = if is_torrent {
            use Column::{Availability, Name, Priority, Progress, Remaining, Size};
            &[Name, Size, Progress, Priority, Remaining, Availability]
        } else {
            &[Column::Name, Column::Size, Column::Priority]
        };
        for column in columns {
            table.append_column(&new_column(*column, &inner, &table));
        }
        let (name, hides) =
            if is_torrent { ("TorrentContent", Hides::AnyButMain) } else { ("AddDialogContent", Hides::None) };
        let layout = ColumnLayout::with_menu(&table, &settings, name, "Name", SortType::Ascending, hides);
        sorted.set_sorter(Some(&TreeListRowSorter::new(Some(layout.sorter()))));
        table.set_model(Some(&selection));
        add_actions(&table, &inner);
        let weak = Rc::downgrade(&inner);
        table.connect_activate(move |table, _| {
            let Some(inner) = weak.upgrade() else { return };
            if inner.is_torrent {
                inner.request_for_selected(Request::Open);
            } else {
                inner.rename_selected(table);
            }
        });
        let widget = ScrolledWindow::builder().child(&table).hexpand(true).vexpand(true).build();
        Self { widget, table, inner }
    }

    /// Only files with a place on the disk can be opened.
    pub fn set_has_location(&self, has_location: bool) {
        self.inner.has_location.set(has_location);
    }

    pub fn contents(&self) -> Ref<'_, Contents> {
        self.inner.contents.borrow()
    }

    pub fn set_contents(&self, contents: Contents) {
        *self.inner.contents.borrow_mut() = contents;
        self.inner.rebuild();
        self.inner.expand_only_children();
    }

    /// Takes over news about the same files, which may have other paths now.
    pub fn update_contents(&self, contents: Contents) {
        let inner = &self.inner;
        if *inner.contents.borrow() == contents {
            return;
        }
        let has_same_tree = inner.contents.borrow().has_same_tree(&contents);
        *inner.contents.borrow_mut() = contents;
        if has_same_tree {
            if let Some(sorter) = self.table.sorter() {
                sorter.emit_by_name::<()>("changed", &[&SorterChange::Different]);
            }
            inner.show_all();
        } else {
            let open = inner.open_folders();
            inner.rebuild();
            // The paths of the open folders may be gone, so what is new opens as well.
            let known: HashSet<_> = open.iter().filter_map(|path| path.parent()).map(ToOwned::to_owned).collect();
            inner.expand(|node| {
                open.contains(&node.path) || node.path.parent().is_some_and(|parent| known.contains(parent))
            });
        }
    }

    pub fn selected(&self) -> Vec<Rc<Node>> {
        self.inner.selected()
    }

    pub fn apply_layout(&self, layout: ContentLayout) {
        self.inner.contents.borrow_mut().apply_layout(layout);
        self.inner.rebuild();
        self.inner.expand(|_| true);
    }

    pub fn set_filter(&self, text: &str, format: PatternFormat) {
        *self.inner.filter.borrow_mut() = (!text.is_empty()).then(|| compile(text, format));
        self.inner.rebuild();
        if text.is_empty() {
            self.inner.tree.row(0).inspect(|row| row.set_expanded(true));
        } else {
            self.inner.expand(|_| true);
        }
    }

    /// Of everything that the filter shows.
    pub fn set_all(&self, priority: Priority) {
        let top = self.inner.top.iter::<glib::Object>().flatten();
        let files: Vec<_> = top.flat_map(|object| node(&object).files()).collect();
        self.inner.set_priority(&files, priority);
    }

    /// The paths of the rows, from top to bottom.
    pub fn shown(&self) -> Vec<String> {
        let rows = self.inner.selection.iter::<glib::Object>().flatten();
        let rows = rows.filter_map(|row| node_of_row(row.downcast_ref()?));
        rows.map(|node| node.path.to_string()).collect()
    }
}

impl Inner {
    fn rebuild(&self) {
        let filter = self.filter.borrow();
        let is_match = |name: &str| match &*filter {
            None => true,
            Some(pattern) => pattern.as_ref().is_some_and(|pattern| pattern.is_match(name.as_bytes()).unwrap_or(false)),
        };
        let nodes = store(&self.contents.borrow().tree(&is_match));
        let rows: Vec<_> = nodes.iter::<BoxedAnyObject>().flatten().collect();
        self.top.splice(0, self.top.n_items(), &rows);
    }

    fn rows(&self) -> impl Iterator<Item = TreeListRow> + '_ {
        // The tree grows while its rows open.
        (0..).map_while(|position| self.tree.row(position))
    }

    fn expand(&self, is_wanted: impl Fn(&Node) -> bool) {
        for row in self.rows() {
            if node_of_row(&row).is_some_and(|node| node.is_folder() && is_wanted(&node)) {
                row.set_expanded(true);
            }
        }
    }

    /// Opens folders from the top, as long as there is nothing beside them.
    fn expand_only_children(&self) {
        let mut siblings = self.top.n_items();
        let mut position = 0;
        while siblings == 1 {
            let Some(row) = self.tree.row(position) else { return };
            row.set_expanded(true);
            siblings = row.children().map_or(0, |children| children.n_items());
            position += 1;
        }
    }

    fn selected(&self) -> Vec<Rc<Node>> {
        let selection = self.selection.selection();
        let count = u32::try_from(selection.size()).unwrap_or(u32::MAX);
        let rows = (0..count).filter_map(|index| self.selection.item(selection.nth(index)));
        rows.filter_map(|row| node_of_row(row.downcast_ref()?)).collect()
    }

    fn set_priority(&self, files: &[usize], priority: Priority) {
        self.contents.borrow_mut().set_priority(files, priority);
        self.show_all();
        let priorities = self.contents.borrow().priorities();
        (self.on_request)(Request::Prioritize(priorities));
    }

    fn show_all(&self) {
        for (column, item) in &*self.bound.borrow() {
            self.show(*column, item);
        }
    }

    fn request_for_selected(&self, request: fn(Rc<Node>) -> Request) {
        if let [node] = &self.selected()[..] {
            (self.on_request)(request(Rc::clone(node)));
        }
    }

    /// Ported from `TorrentContentWidget::applyPrioritiesByOrder`.
    fn set_priorities_by_order(&self) {
        let nodes = self.selected();
        let group = (nodes.len() / 3).max(1);
        for (index, node) in nodes.iter().enumerate() {
            let priority = match index / group {
                0 => Priority::Maximum,
                1 => Priority::High,
                _ => Priority::Normal,
            };
            self.set_priority(&node.files(), priority);
        }
    }

    /// Everything selected follows the first row.
    fn toggle_selected(&self) {
        let nodes = self.selected();
        let Some(first) = nodes.first() else { return };
        let priority = self.opposite(first);
        let files: Vec<_> = nodes.iter().flat_map(|node| node.files()).collect();
        self.set_priority(&files, priority);
    }

    /// What a click on the box of a row makes of it.
    fn opposite(&self, node: &Node) -> Priority {
        let (_, check) = self.contents.borrow().state(node);
        if check == Check::On { Priority::Ignored } else { Priority::Normal }
    }

    fn rename_selected(self: &Rc<Self>, table: &ColumnView) {
        let nodes = self.selected();
        let ([node], Some(window)) = (&nodes[..], table.root().and_downcast::<Window>()) else { return };
        let (inner, node, parent) = (Rc::downgrade(self), Rc::clone(node), window.downgrade());
        ask_for_name(&window, &node.name.clone(), !node.is_folder(), move |name| {
            let Some(inner) = inner.upgrade() else { return };
            if let Err(message) = inner.rename(&node, name) {
                let alert = AlertDialog::builder()
                    .message(tr("TorrentContentWidget", "Rename error"))
                    .detail(message)
                    .modal(true)
                    .build();
                alert.show(parent.upgrade().as_ref());
            }
        });
    }

    fn rename(&self, node: &Node, name: &str) -> Result<(), String> {
        if self.is_torrent {
            // Tells what is wrong with the name.
            self.contents.borrow().clone().rename(node, name)?;
            let new = node.path.with_file_name(name.trim());
            if new != node.path {
                (self.on_request)(match node.file {
                    Some(_) => Request::RenameFiles(vec![(node.path.clone(), new)]),
                    None => Request::RenameFolder(node.path.clone(), new),
                });
            }
            return Ok(());
        }
        self.contents.borrow_mut().rename(node, name)?;
        let open = self.open_folders();
        let renamed = node.path.with_file_name(name.trim());
        self.rebuild();
        // As in upstream, a folder opens when it gets a new name.
        self.expand(|node| open.contains(&node.path) || node.path.starts_with(&renamed));
        Ok(())
    }

    fn open_folders(&self) -> HashSet<Utf8PathBuf> {
        let open = self.rows().filter(TreeListRow::is_expanded).filter_map(|row| node_of_row(&row));
        open.map(|node| node.path.clone()).collect()
    }

    fn rename_many(self: &Rc<Self>, table: &ColumnView) {
        let Some(window) = table.root().and_downcast::<Window>() else { return };
        let files = self.selected().iter().flat_map(|node| node.files()).collect();
        let paths = self.contents.borrow().paths().to_vec();
        let weak = Rc::downgrade(self);
        rename_files(&window, &self.settings, paths, &files, move |new| {
            weak.upgrade().map(|inner| inner.move_files(new)).unwrap_or_default()
        });
    }

    fn move_files(&self, new: &NewPaths) -> Failures {
        let mut failures = Failures::new();
        if self.is_torrent {
            let (mut contents, mut renames) = (self.contents.borrow().clone(), Vec::new());
            for (file, path) in new {
                let old = contents.paths()[*file].clone();
                match contents.move_file(*file, path) {
                    Ok(()) => renames.push((old, contents.paths()[*file].clone())),
                    Err(message) => failures.push((*file, message)),
                }
            }
            if !renames.is_empty() {
                (self.on_request)(Request::RenameFiles(renames));
            }
            return failures;
        }
        for (file, path) in new {
            if let Err(message) = self.contents.borrow_mut().move_file(*file, path) {
                failures.push((*file, message));
            }
        }
        let open = self.open_folders();
        self.rebuild();
        self.expand(|node| open.contains(&node.path));
        failures
    }

    fn show(&self, column: Column, item: &ListItem) {
        let Some(row) = item.item().and_downcast::<TreeListRow>() else { return };
        let (Some(node), Some(cell)) = (node_of_row(&row), item.child()) else { return };
        let contents = self.contents.borrow();
        let (priority, check) = contents.state(&node);
        if let Some(expander) = cell.downcast_ref::<TreeExpander>() {
            expander.set_list_row(Some(&row));
            let Some(content) = expander.child() else { return };
            if let Some(button) = content.first_child().and_downcast::<CheckButton>() {
                self.is_showing.set(true);
                button.set_active(check == Check::On);
                button.set_inconsistent(check == Check::Partial);
                self.is_showing.set(false);
            }
            content.last_child().and_downcast::<Label>().inspect(|label| label.set_text(&node.name));
        } else if let Some(bar) = cell.downcast_ref::<ProgressBar>() {
            let done = contents.progress(&node).done;
            bar.set_text(Some(&percent(done)));
            bar.set_fraction(done);
            bar.set_sensitive(priority != Priority::Ignored);
        } else if let Some(label) = cell.downcast_ref::<Label>() {
            let text = match column {
                Column::Size => friendly_unit(u64::try_from(node.size).ok()),
                Column::Remaining => friendly_unit(Some(contents.progress(&node).remaining as u64)),
                Column::Availability => match contents.progress(&node).availability {
                    ..0.0 => tr("TorrentContentModelItem", "N/A").into_owned(),
                    availability => percent(availability),
                },
                _ => priority.text().into_owned(),
            };
            if label.text() != text {
                label.set_text(&text);
            }
        }
    }
}

fn new_column(column: Column, inner: &Rc<Inner>, table: &ColumnView) -> ColumnViewColumn {
    let factory = SignalListItemFactory::new();
    let (weak, menu_table) = (Rc::downgrade(inner), table.downgrade());
    factory.connect_setup(move |_, item| {
        let item = as_item(item);
        let label = Label::builder().xalign(0.0).ellipsize(pango::EllipsizeMode::End).single_line_mode(true).build();
        if column == Column::Name {
            let button = CheckButton::builder().focusable(false).build();
            let (weak, clicked) = (weak.clone(), item.downgrade());
            button.connect_toggled(move |_| {
                let (Some(inner), Some(item)) = (weak.upgrade(), clicked.upgrade()) else { return };
                let row = item.item().and_downcast::<TreeListRow>();
                if let Some(node) = row.as_ref().and_then(node_of_row).filter(|_| !inner.is_showing.get()) {
                    inner.set_priority(&node.files(), inner.opposite(&node));
                }
            });
            label.set_hexpand(true);
            let content = gtk4::Box::builder().spacing(4).build();
            content.append(&button);
            content.append(&label);
            item.set_child(Some(&TreeExpander::builder().child(&content).build()));
        } else if column == Column::Progress {
            item.set_child(Some(&ProgressBar::builder().show_text(true).build()));
        } else {
            label.set_xalign(if column.is_number() { 1.0 } else { 0.0 });
            item.set_child(Some(&label));
        }
        stripe(&item);
        if let Some(cell) = item.child() {
            add_menu(&cell, &item, &weak, &menu_table);
        }
    });
    let cells = Rc::downgrade(inner);
    factory.connect_bind(move |_, item| {
        let (Some(inner), item) = (cells.upgrade(), as_item(item)) else { return };
        inner.show(column, &item);
        inner.bound.borrow_mut().push((column, item));
    });
    let cells = Rc::downgrade(inner);
    factory.connect_unbind(move |_, item| {
        let (Some(inner), item) = (cells.upgrade(), as_item(item)) else { return };
        inner.bound.borrow_mut().retain(|(_, known)| *known != item);
    });
    let weak = Rc::downgrade(inner);
    let sorter = CustomSorter::new(move |left, right| {
        let (left, right) = (node(left), node(right));
        let order = match column {
            Column::Name => left.by_name(&right),
            Column::Size => left.size.cmp(&right.size),
            _ => weak.upgrade().map_or(std::cmp::Ordering::Equal, |inner| {
                let contents = inner.contents.borrow();
                let compare = |value: fn(&Progress) -> f64| {
                    value(&contents.progress(&left)).total_cmp(&value(&contents.progress(&right)))
                };
                match column {
                    Column::Progress => compare(|progress| progress.done),
                    Column::Remaining => compare(|progress| progress.remaining),
                    Column::Availability => compare(|progress| progress.availability),
                    _ => contents.state(&left).0.cmp(&contents.state(&right).0),
                }
            }),
        };
        order.into()
    });
    let id = format!("{column:?}");
    let builder =
        ColumnViewColumn::builder().id(id).title(column.title()).factory(&factory).sorter(&sorter).resizable(true);
    match column {
        Column::Name if inner.is_torrent => builder.fixed_width(400).build(),
        Column::Name => builder.expand(true).build(),
        Column::Priority => builder.fixed_width(150).build(),
        _ => builder.fixed_width(100).build(),
    }
}

/// Opens the menu on a right click, and selects the row first unless it is selected already.
fn add_menu(cell: &gtk4::Widget, item: &ListItem, inner: &std::rc::Weak<Inner>, table: &glib::WeakRef<ColumnView>) {
    let click = GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
    let (item, inner, table, source) = (item.downgrade(), inner.clone(), table.clone(), cell.downgrade());
    click.connect_pressed(move |_, _, x, y| {
        let (Some(item), Some(inner), Some(table)) = (item.upgrade(), inner.upgrade(), table.upgrade()) else { return };
        if !item.is_selected() {
            inner.selection.select_item(item.position(), true);
        }
        let Some(cell) = source.upgrade() else { return };
        pop_up(&menu(inner.selected().len() == 1, inner.has_location.get()), &table, &cell, x, y);
    });
    cell.add_controller(click);
}

fn menu(is_single: bool, has_location: bool) -> Menu {
    let menu = Menu::new();
    if is_single && has_location {
        append(&menu, &tr("TorrentContentWidget", "Open"), "files.open", "folder-documents");
        append(&menu, &tr("TorrentContentWidget", "Open containing folder"), "files.open-folder", "directory");
        append(&menu, &tr("TorrentContentWidget", "Copy path"), "files.copy-path", "edit-copy");
    }
    if is_single {
        append(&menu, &tr("TorrentContentWidget", "Rename..."), "files.rename", "edit-rename");
    }
    append(&menu, &tr("TorrentContentWidget", "Batch rename..."), "files.batch-rename", "edit-rename");
    let (priorities, by_order) = (Menu::new(), Menu::new());
    for priority in [Priority::Ignored, Priority::Normal, Priority::High, Priority::Maximum] {
        let number = priority.number().unwrap_or_default();
        priorities.append(Some(&priority.text()), Some(&format!("files.priority(byte {number})")));
    }
    by_order.append(Some(&tr("TorrentContentWidget", "By shown file order")), Some("files.priorities-by-order"));
    priorities.append_section(None, &by_order);
    menu.append_submenu(Some(&tr("TorrentContentWidget", "Priority")), &priorities);
    menu
}

type Run = Box<dyn Fn(&Rc<Inner>)>;

fn add_actions(table: &ColumnView, inner: &Rc<Inner>) {
    let actions = SimpleActionGroup::new();
    let add = |name: &str, run: Run| {
        let (action, weak) = (SimpleAction::new(name, None), Rc::downgrade(inner));
        action.connect_activate(move |_, _| {
            weak.upgrade().as_ref().inspect(|inner| run(inner));
        });
        actions.add_action(&action);
    };
    let window = table.downgrade();
    add(
        "rename",
        Box::new(move |inner| {
            window.upgrade().inspect(|table| inner.rename_selected(table));
        }),
    );
    let window = table.downgrade();
    add(
        "batch-rename",
        Box::new(move |inner| {
            window.upgrade().inspect(|table| inner.rename_many(table));
        }),
    );
    add("toggle", Box::new(|inner| inner.toggle_selected()));
    add("open", Box::new(|inner| inner.request_for_selected(Request::Open)));
    add("open-folder", Box::new(|inner| inner.request_for_selected(Request::OpenFolder)));
    add("copy-path", Box::new(|inner| inner.request_for_selected(Request::CopyPath)));
    add("priorities-by-order", Box::new(|inner| inner.set_priorities_by_order()));
    let (action, weak) = (SimpleAction::new("priority", Some(VariantTy::BYTE)), Rc::downgrade(inner));
    action.connect_activate(move |_, number| {
        let number = number.and_then(glib::Variant::get::<u8>);
        if let (Some(inner), Some(number)) = (weak.upgrade(), number) {
            let files: Vec<_> = inner.selected().iter().flat_map(|node| node.files()).collect();
            inner.set_priority(&files, Priority::from_number(number));
        }
    });
    actions.add_action(&action);
    table.insert_action_group("files", Some(&actions));

    let keys = ShortcutController::new();
    // Before the table, which would only change the selection on a space.
    keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
    for (key, action) in [("F2", "files.rename"), ("space", "files.toggle")] {
        keys.add_shortcut(Shortcut::new(ShortcutTrigger::parse_string(key), Some(NamedAction::new(action))));
    }
    table.add_controller(keys);
}
