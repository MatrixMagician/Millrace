//! Shows a torrent and asks how to add it. Ported from upstream's `addnewtorrentdialog.cpp`.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::fs;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::gio::{File, Menu, SimpleAction, SimpleActionGroup};
use gtk4::glib::{self, Propagation, VariantTy};
use gtk4::prelude::*;
use gtk4::{
    AlertDialog, Align, Button, CheckButton, DropDown, Entry, FileDialog, Frame, Grid, Label, MenuButton, Orientation,
    Paned, PolicyType, ScrolledWindow, Spinner, StringList, Window, pango,
};
use mr_config::{SettingsStore, Utf8Path, Utf8PathBuf};
use mr_core::{AddOptions, ContentLayout, LoadedTorrent, SessionSettings, SessionView, StopCondition, Tag, free_space};
use mr_engine::TorrentInfo;
use mr_net::friendly_unit;

use crate::columns::{date, hash};
use crate::compare::natural;
use crate::dialogs::{choose_tags, close_on_escape};
use crate::file_list::FileList;
use crate::file_tree::{Contents, Priority};
use crate::saved_size::keep_size;
use crate::text_filter::PatternFormat;

pub const ENABLED: &str = "AddNewTorrentDialog/Enabled";
const SAVE_PATHS: &str = "AddNewTorrentDialog/SavePathHistory";
const DOWNLOAD_PATHS: &str = "AddNewTorrentDialog/DownloadPathHistory";
const HISTORY_LENGTH: &str = "AddNewTorrentDialog/SavePathHistoryLength";
const REMEMBERS_PATH: &str = "AddNewTorrentDialog/RememberLastSavePath";
const DEFAULT_CATEGORY: &str = "AddNewTorrentDialog/DefaultCategory";
const SPLITTER: &str = "GUI/Layout/AddNewTorrentDialogSplitter";
const FILTER_FORMAT: &str = "GUI/AddNewTorrentDialog/FilterPatternFormat";
const AUTOMATIC: u32 = 1;

/// Gets the torrent back, with the options unless the user rejected it.
type OnDone = Box<dyn Fn(LoadedTorrent, Option<AddOptions>)>;

/// A folder with the ones used before.
struct PathField {
    widget: gtk4::Box,
    entry: Entry,
    history: Menu,
}

impl PathField {
    fn new() -> Self {
        let entry = Entry::builder().hexpand(true).build();
        let history = Menu::new();
        let widget = gtk4::Box::new(Orientation::Horizontal, 4);
        widget.append(&entry);
        widget.append(&MenuButton::builder().menu_model(&history).build());
        let browse = Button::with_label("...");
        widget.append(&browse);

        let actions = SimpleActionGroup::new();
        let pick = SimpleAction::new("pick", Some(VariantTy::STRING));
        let picked = entry.downgrade();
        pick.connect_activate(move |_, path| {
            if let (Some(entry), Some(path)) = (picked.upgrade(), path.and_then(glib::Variant::str)) {
                entry.set_text(path);
            }
        });
        actions.add_action(&pick);
        widget.insert_action_group("path", Some(&actions));

        let chosen = entry.downgrade();
        browse.connect_clicked(move |button| {
            let Some(entry) = chosen.upgrade() else { return };
            let dialog = FileDialog::builder().title("Choose save path").build();
            dialog.set_initial_folder(Some(&File::for_path(entry.text())));
            let window = button.root().and_downcast::<Window>();
            glib::spawn_future_local(async move {
                // An error means that the user chose nothing.
                let Ok(folder) = dialog.select_folder_future(window.as_ref()).await else { return };
                if let Some(path) = folder.path().as_deref().and_then(|path| path.to_str()) {
                    entry.set_text(path);
                }
            });
        });
        Self { widget, entry, history }
    }

    fn path(&self) -> Utf8PathBuf {
        self.entry.text().trim().into()
    }

    fn set_history(&self, paths: &[String]) {
        self.history.remove_all();
        for path in paths {
            let item = gtk4::gio::MenuItem::new(Some(&path.replace('_', "__")), None);
            item.set_action_and_target_value(Some("path.pick"), Some(&path.to_variant()));
            self.history.append_item(&item);
        }
    }
}

/// What the user chose while the paths did not follow the category.
#[derive(Clone)]
struct ManualPaths {
    save: String,
    download: String,
    uses_download: bool,
}

struct Inner {
    window: Window,
    settings: Arc<SettingsStore>,
    session: SessionSettings,
    view: Arc<SessionView>,
    torrent: RefCell<Option<LoadedTorrent>>,
    has_metadata: Cell<bool>,
    manual: RefCell<ManualPaths>,
    tags: RefCell<BTreeSet<Tag>>,
    /// The options that the dialog started with.
    given: AddOptions,
    categories: Vec<String>,
    mode: DropDown,
    paths: gtk4::Box,
    save_path: PathField,
    uses_download_path: CheckButton,
    download_path: PathField,
    remembers_path: CheckButton,
    category: DropDown,
    is_default_category: CheckButton,
    tags_text: Entry,
    starts: CheckButton,
    stop_condition: DropDown,
    to_queue_top: CheckButton,
    seed_mode: CheckButton,
    sequential: CheckButton,
    first_last: CheckButton,
    keeps_file: CheckButton,
    layout: DropDown,
    size: Label,
    date: Label,
    comment: Label,
    files: FileList,
    filter: Entry,
    never_again: CheckButton,
    progress: gtk4::Box,
    save_file: Button,
    on_done: OnDone,
}

pub struct AddDialog {
    pub window: Window,
    inner: Rc<Inner>,
}

fn layout(index: u32) -> ContentLayout {
    match index {
        1 => ContentLayout::Subfolder,
        2 => ContentLayout::NoSubfolder,
        _ => ContentLayout::Original,
    }
}

/// The conditions offered. The metadata of a torrent cannot arrive twice.
fn conditions(has_metadata: bool) -> &'static [(StopCondition, &'static str)] {
    const ALL: [(StopCondition, &str); 3] = [
        (StopCondition::MetadataReceived, "Metadata received"),
        (StopCondition::None, "None"),
        (StopCondition::FilesChecked, "Files checked"),
    ];
    if has_metadata { &ALL[1..] } else { &ALL }
}

/// The newest first. Ported from `updatePathHistory`.
fn remember(mut history: Vec<String>, path: &str, length: usize) -> Vec<String> {
    history.retain(|known| known != path);
    history.insert(0, path.to_owned());
    history.truncate(length);
    history
}

/// The first one is selected.
fn offered_categories(given: &str, default: String, view: &SessionView) -> Vec<String> {
    let mut names: Vec<_> = view.categories.iter().map(|(name, _)| name.clone()).collect();
    names.sort_by(|a, b| natural(a, b));
    let mut offered: Vec<_> = [given.to_owned(), default].into_iter().filter(|name| !name.is_empty()).collect();
    offered.dedup();
    names.retain(|name| !offered.contains(name));
    offered.push(String::new());
    offered.extend(names);
    offered
}

fn framed(title: &str, content: &impl IsA<gtk4::Widget>) -> Frame {
    for set in [
        gtk4::Widget::set_margin_top,
        gtk4::Widget::set_margin_bottom,
        gtk4::Widget::set_margin_start,
        gtk4::Widget::set_margin_end,
    ] {
        set(content.as_ref(), 6);
    }
    Frame::builder().label(title).child(content).build()
}

fn row(children: &[&gtk4::Widget]) -> gtk4::Box {
    let row = gtk4::Box::new(Orientation::Horizontal, 6);
    children.iter().for_each(|child| row.append(*child));
    row
}

fn check(label: &str, is_active: bool) -> CheckButton {
    CheckButton::builder().label(label).active(is_active).build()
}

impl AddDialog {
    pub fn new(
        parent: Option<&Window>,
        settings: Arc<SettingsStore>,
        session: SessionSettings,
        view: Arc<SessionView>,
        torrent: LoadedTorrent,
        given: AddOptions,
        on_done: impl Fn(LoadedTorrent, Option<AddOptions>) + 'static,
    ) -> Self {
        let categories = offered_categories(&given.category, settings.get(DEFAULT_CATEGORY, String::new()), &view);
        let texts: Vec<_> = categories.iter().map(String::as_str).collect();

        let is_automatic = given.auto_tmm.unwrap_or_else(|| session.auto_tmm_by_default());
        let mode = DropDown::from_strings(&["Manual", "Automatic"]);
        mode.set_selected(u32::from(is_automatic));
        mode.set_tooltip_text(Some(
            "Automatic mode means that various torrent properties(eg save path) will be decided by the associated category",
        ));
        let (save_path, download_path) = (PathField::new(), PathField::new());
        let uses_download_path = check("Use another path for incomplete torrent", false);
        let remembers_path = check("Remember last used save path", settings.get(REMEMBERS_PATH, false));
        let paths = gtk4::Box::new(Orientation::Vertical, 6);
        paths.append(&save_path.widget);
        paths.append(&uses_download_path);
        paths.append(&download_path.widget);
        paths.append(&remembers_path);

        let category = DropDown::builder().model(&StringList::new(&texts)).hexpand(true).build();
        let tags_text = Entry::builder()
            .editable(false)
            .hexpand(true)
            .placeholder_text("Click [...] button to add/remove tags.")
            .build();
        let edit_tags = Button::builder().label("...").tooltip_text("Add/remove tags").build();
        let starts = check("Start torrent", !given.stopped.unwrap_or_else(|| session.add_stopped()));
        let stop_condition = DropDown::from_strings(&[]);
        let layout_choice = DropDown::from_strings(&["Original", "Create subfolder", "Don't create subfolder"]);
        layout_choice.set_selected(match given.content_layout.unwrap_or_else(|| session.content_layout()) {
            ContentLayout::Original => 0,
            ContentLayout::Subfolder => 1,
            ContentLayout::NoSubfolder => 2,
        });
        let is_default_category = check("Set as default category", false);
        let to_queue_top =
            check("Add to top of queue", given.to_queue_top.unwrap_or_else(|| session.add_to_queue_top()));
        let seed_mode = check("Seed mode", given.seed_mode);
        let sequential = check("Download in sequential order", given.sequential);
        let first_last = check("Download first and last pieces first", given.first_last_piece_priority);
        let keeps_file = check("Do not delete .torrent file", false);
        keeps_file.set_visible(session.deletes_torrent_files());
        let options = gtk4::Box::new(Orientation::Vertical, 6);
        options.append(&row(&[Label::new(Some("Category:")).upcast_ref(), category.upcast_ref()]));
        options.append(&is_default_category);
        options.append(&row(&[Label::new(Some("Tags:")).upcast_ref(), tags_text.upcast_ref(), edit_tags.upcast_ref()]));
        options.append(&row(&[
            starts.upcast_ref(),
            Label::new(Some("Stop condition:")).upcast_ref(),
            stop_condition.upcast_ref(),
        ]));
        let checks = Grid::builder().row_spacing(6).column_spacing(12).build();
        for (place, option) in (0..).zip([&to_queue_top, &seed_mode, &sequential, &first_last, &keeps_file]) {
            checks.attach(option, place % 2, place / 2, 1, 1);
        }
        options.append(&checks);
        options.append(&row(&[Label::new(Some("Content layout:")).upcast_ref(), layout_choice.upcast_ref()]));

        let hashes = torrent.params.info().info_hashes;
        let value = || Label::builder().xalign(0.0).wrap(true).wrap_mode(pango::WrapMode::WordChar).selectable(true);
        let (size, date, comment) = (value().build(), value().build(), value().build());
        let (v1, v2) = (value().build(), value().build());
        v1.set_text(&hash(hashes.has_v1, &hashes.v1));
        v2.set_text(&hash(hashes.has_v2, &hashes.v2));
        let information = Grid::builder().row_spacing(4).column_spacing(8).build();
        let lines = [
            ("Size:", &size),
            ("Date:", &date),
            ("Info hash v1:", &v1),
            ("Info hash v2:", &v2),
            ("Comment:", &comment),
        ];
        for (line, (title, value)) in (0..).zip(lines) {
            information.attach(&Label::builder().label(title).xalign(0.0).yalign(0.0).build(), 0, line, 1, 1);
            information.attach(value, 1, line, 1, 1);
        }

        let left = gtk4::Box::new(Orientation::Vertical, 8);
        left.append(&row(&[Label::new(Some("Torrent Management Mode:")).upcast_ref(), mode.upcast_ref()]));
        left.append(&framed("Save at", &paths));
        left.append(&framed("Torrent options", &options));
        left.append(&framed("Torrent information", &information));

        let format_menu = Menu::new();
        for (title, format) in
            [("Plain text", "PlainText"), ("Wildcards", "Wildcards"), ("Regular expression", "Regex")]
        {
            format_menu.append(Some(title), Some(&format!("dialog.format::{format}")));
        }
        let extra_menu = Menu::new();
        extra_menu.append_submenu(Some("Pattern Format"), &format_menu);
        let filter = Entry::builder().placeholder_text("Filter files...").hexpand(true).extra_menu(&extra_menu).build();
        let (select_all, select_none) = (Button::with_label("Select All"), Button::with_label("Select None"));
        let right = gtk4::Box::new(Orientation::Vertical, 6);
        right.append(&row(&[select_all.upcast_ref(), select_none.upcast_ref(), filter.upcast_ref()]));

        let never_again = check("Never show again", false);
        // Keeps the buttons on the right.
        never_again.set_hexpand(true);
        let progress = row(&[
            Spinner::builder().spinning(true).build().upcast_ref(),
            Label::new(Some("Retrieving metadata...")).upcast_ref(),
        ]);
        let save_file = Button::builder().label("Save as .torrent file...").visible(false).build();
        let (accept, cancel) = (Button::with_label("OK"), Button::with_label("Cancel"));
        let buttons = row(&[
            never_again.upcast_ref(),
            progress.upcast_ref(),
            save_file.upcast_ref(),
            accept.upcast_ref(),
            cancel.upcast_ref(),
        ]);
        buttons.set_halign(Align::Fill);

        // Without a scroll bar below, the options are never cut off.
        let scrolled = ScrolledWindow::builder().child(&left).hscrollbar_policy(PolicyType::Never).build();
        let halves = Paned::builder()
            .start_child(&scrolled)
            .end_child(&right)
            .shrink_start_child(false)
            .resize_start_child(false)
            .vexpand(true)
            .build();
        let content = gtk4::Box::new(Orientation::Vertical, 8);
        content.append(&halves);
        content.append(&buttons);
        content.set_margin_top(8);
        content.set_margin_bottom(8);
        content.set_margin_start(8);
        content.set_margin_end(8);
        let window = Window::builder().child(&content).build();
        keep_size(&window, &settings, "AddNewTorrentDialog", (1000, 740));
        let position = settings.get(SPLITTER, 0);
        if position > 0 {
            halves.set_position(position);
        }
        let saved = Arc::clone(&settings);
        window.connect_close_request(move |_| {
            saved.set(SPLITTER, &halves.position());
            Propagation::Proceed
        });
        window.set_transient_for(parent);
        window.set_default_widget(Some(&accept));
        close_on_escape(&window);

        let manual = RefCell::new(first_paths(&settings, &session, &given));
        let inner = Rc::new_cyclic(|weak: &std::rc::Weak<Inner>| {
            let changed = weak.clone();
            let files = FileList::new(Arc::clone(&settings), move || {
                changed.upgrade().inspect(|inner| inner.show_size());
            });
            right.append(&files.widget);
            Inner {
                window: window.clone(),
                settings,
                session,
                view,
                torrent: RefCell::new(Some(torrent)),
                has_metadata: Cell::new(false),
                manual,
                tags: RefCell::new(given.tags.clone()),
                given,
                categories,
                mode,
                paths,
                save_path,
                uses_download_path,
                download_path,
                remembers_path,
                category,
                is_default_category,
                tags_text,
                starts,
                stop_condition,
                to_queue_top,
                seed_mode,
                sequential,
                first_last,
                keeps_file,
                layout: layout_choice,
                size,
                date,
                comment,
                files,
                filter,
                never_again,
                progress,
                save_file,
                on_done: Box::new(on_done),
            }
        });
        inner.connect(&edit_tags, &select_all, &select_none, &accept);
        let closed = window.downgrade();
        cancel.connect_clicked(move |_| {
            closed.upgrade().inspect(Window::close);
        });
        inner.show_conditions(inner.given.stop_condition.unwrap_or_else(|| inner.session.stop_condition()));
        inner.show_tags();
        inner.show_paths();
        inner.show_torrent();
        Self { window, inner }
    }

    /// Takes over the metadata of a magnet link.
    pub fn set_metadata(&self, metadata: &TorrentInfo) {
        let inner = &self.inner;
        if inner.has_metadata.get() {
            return;
        }
        if let Some(torrent) = &mut *inner.torrent.borrow_mut() {
            torrent.params.set_metadata(metadata);
            if torrent.params.info().info_hashes.has_v2 {
                inner.save_file.set_sensitive(false);
                let reason = "Cannot create v2 torrent until its data is fully downloaded.";
                inner.save_file.set_tooltip_text(Some(reason));
            }
        }
        inner.show_torrent();
    }

    pub fn files(&self) -> &FileList {
        &self.inner.files
    }
}

/// Ported from `AddNewTorrentDialog::populateSavePaths`.
fn first_paths(settings: &SettingsStore, session: &SessionSettings, given: &AddOptions) -> ManualPaths {
    let defaults = session.default_paths();
    let choose = |key: &str, given: &Utf8Path, default: &Utf8Path| {
        if !given.as_str().is_empty() {
            return given.to_string();
        }
        let last = settings.get(key, Vec::<String>::new()).into_iter().next();
        last.filter(|_| settings.get(REMEMBERS_PATH, false)).unwrap_or_else(|| default.to_string())
    };
    ManualPaths {
        save: choose(SAVE_PATHS, &given.save_path, &defaults.save),
        download: choose(DOWNLOAD_PATHS, &given.download_path, &defaults.download),
        uses_download: given.use_download_path.unwrap_or(defaults.download_enabled),
    }
}

impl Inner {
    fn connect(self: &Rc<Self>, edit_tags: &Button, select_all: &Button, select_none: &Button, accept: &Button) {
        macro_rules! on {
            ($widget:expr, $signal:ident, $run:expr) => {{
                let weak = Rc::downgrade(self);
                $widget.$signal(move |_| {
                    let run: fn(&Rc<Self>) = $run;
                    weak.upgrade().as_ref().inspect(|inner| run(inner));
                });
            }};
        }
        on!(self.mode, connect_selected_notify, |inner| {
            if inner.is_automatic() {
                *inner.manual.borrow_mut() = inner.typed_paths();
            }
            inner.show_paths();
        });
        on!(self.category, connect_selected_notify, |inner| {
            if inner.is_automatic() {
                inner.show_paths();
            }
        });
        on!(self.save_path.entry, connect_changed, |inner| inner.show_size());
        on!(self.uses_download_path, connect_toggled, |inner| {
            inner.download_path.widget.set_sensitive(inner.uses_download_path.is_active());
        });
        on!(self.starts, connect_toggled, |inner| inner.stop_condition.set_sensitive(inner.starts.is_active()));
        on!(self.layout, connect_selected_notify, |inner| {
            if inner.has_metadata.get() {
                inner.files.apply_layout(layout(inner.layout.selected()));
            }
        });
        on!(self.filter, connect_changed, |inner| inner.apply_filter());
        on!(self.save_file, connect_clicked, |inner| inner.save_torrent_file());
        on!(edit_tags, connect_clicked, |inner| inner.edit_tags());
        on!(select_all, connect_clicked, |inner| inner.files.set_all(Priority::Normal));
        on!(select_none, connect_clicked, |inner| inner.files.set_all(Priority::Ignored));
        on!(accept, connect_clicked, |inner| inner.accept());

        let format: String = self.settings.get(FILTER_FORMAT, "Wildcards".to_owned());
        let action = SimpleAction::new_stateful("format", Some(VariantTy::STRING), &format.to_variant());
        let weak = Rc::downgrade(self);
        action.connect_activate(move |action, format| {
            let (Some(inner), Some(format)) = (weak.upgrade(), format) else { return };
            action.set_state(format);
            inner.settings.set(FILTER_FORMAT, &format.str().unwrap_or_default().to_owned());
            inner.apply_filter();
        });
        let actions = SimpleActionGroup::new();
        actions.add_action(&action);
        self.window.insert_action_group("dialog", Some(&actions));

        let weak = Rc::downgrade(self);
        self.window.connect_close_request(move |_| {
            let Some(inner) = weak.upgrade() else { return Propagation::Proceed };
            // An accepted torrent is gone already.
            let torrent = inner.torrent.take();
            if let Some(mut torrent) = torrent {
                torrent.keeps_file = inner.keeps_file.is_active();
                (inner.on_done)(torrent, None);
            }
            Propagation::Proceed
        });
    }

    fn is_automatic(&self) -> bool {
        self.mode.selected() == AUTOMATIC
    }

    fn category_name(&self) -> &str {
        self.categories.get(self.category.selected() as usize).map_or("", String::as_str)
    }

    fn typed_paths(&self) -> ManualPaths {
        ManualPaths {
            save: self.save_path.entry.text().into(),
            download: self.download_path.entry.text().into(),
            uses_download: self.uses_download_path.is_active(),
        }
    }

    /// Ported from `AddNewTorrentDialog::TMMChanged` and `categoryChanged`.
    fn show_paths(&self) {
        let is_automatic = self.is_automatic();
        let defaults = self.session.default_paths();
        let paths = if is_automatic {
            let (categories, name) = (&self.view.categories, self.category_name());
            let download = categories.download_path(name, &defaults);
            ManualPaths {
                save: categories.save_path(name, &defaults).into(),
                uses_download: download.is_some(),
                download: download.unwrap_or_default().into(),
            }
        } else {
            self.manual.borrow().clone()
        };
        self.save_path.entry.set_text(&paths.save);
        self.download_path.entry.set_text(&paths.download);
        self.uses_download_path.set_active(paths.uses_download);
        self.download_path.widget.set_sensitive(paths.uses_download);
        self.paths.set_sensitive(!is_automatic);
        let history = |key: &str, default: &Utf8Path| {
            let known: Vec<String> = self.settings.get(key, Vec::new());
            if known.is_empty() { vec![default.to_string()] } else { known }
        };
        self.save_path.set_history(&history(SAVE_PATHS, &defaults.save));
        self.download_path.set_history(&history(DOWNLOAD_PATHS, &defaults.download));
        self.show_size();
    }

    fn show_size(&self) {
        let wanted = u64::try_from(self.files.contents().wanted_size()).ok().filter(|size| *size > 0);
        let size = wanted.map_or_else(|| "Not available".to_owned(), |size| friendly_unit(Some(size)));
        let free = friendly_unit(u64::try_from(free_space(&self.save_path.path())).ok());
        self.size.set_text(&format!("{size} (Free space on disk: {free})"));
    }

    fn show_conditions(&self, chosen: StopCondition) {
        let offered = conditions(self.has_metadata.get());
        let texts: Vec<_> = offered.iter().map(|(_, text)| *text).collect();
        self.stop_condition.set_model(Some(&StringList::new(&texts)));
        let position = |wanted| offered.iter().position(|(condition, _)| *condition == wanted);
        let index = position(chosen).or_else(|| position(StopCondition::None)).unwrap_or_default();
        self.stop_condition.set_selected(u32::try_from(index).unwrap_or_default());
        self.stop_condition.set_sensitive(self.starts.is_active());
    }

    fn condition(&self) -> StopCondition {
        let offered = conditions(self.has_metadata.get());
        offered.get(self.stop_condition.selected() as usize).map_or(StopCondition::None, |(condition, _)| *condition)
    }

    /// Ported from `AddNewTorrentDialog::setupTreeview`.
    fn show_torrent(&self) {
        let torrent = self.torrent.borrow();
        let Some(params) = torrent.as_ref().map(|torrent| &torrent.params) else { return };
        let (fields, info) = (params.fields(), params.info());
        let metadata = params.metadata().and_then(|metadata| metadata.describe().ok());
        let Some(metadata) = metadata else {
            let title = if fields.name.is_empty() { "Magnet link" } else { &fields.name };
            self.window.set_title(Some(title));
            self.date.set_text("Not Available");
            self.comment.set_text("Not Available");
            return;
        };
        self.window.set_title(Some(&metadata.name));
        self.comment.set_text(&info.comment);
        let created = date(info.creation_date);
        self.date.set_text(if created.is_empty() { "Not available" } else { &created });

        let priority = |index: usize| match fields.file_priorities.get(index) {
            Some(priority) => Priority::from_number(*priority),
            None if fields.file_priorities.is_empty() => Priority::Normal,
            None => Priority::Ignored,
        };
        let files = metadata.files.iter().enumerate().filter(|(_, file)| !file.is_pad);
        let files = files.map(|(index, file)| (Utf8PathBuf::from(&file.path), file.size, priority(index)));
        let mut contents = Contents::new(files);
        contents.apply_layout(layout(self.layout.selected()));
        if let Some(excluded) = self.session.excluded_names() {
            let paths = contents.paths().iter().enumerate();
            let hits: Vec<_> = paths.filter(|(_, path)| excluded.matches(path)).map(|(index, _)| index).collect();
            contents.set_priority(&hits, Priority::Ignored);
        }
        self.files.set_contents(contents);

        // The torrent has already got what it would stop for.
        let condition = self.condition();
        self.has_metadata.set(true);
        if condition == StopCondition::MetadataReceived {
            self.starts.set_active(false);
        }
        self.show_conditions(condition);
        self.progress.set_visible(false);
        self.save_file.set_visible(true);
        self.show_size();
    }

    fn apply_filter(&self) {
        let format: String = self.settings.get(FILTER_FORMAT, String::new());
        let format = match format.as_str() {
            "PlainText" => PatternFormat::PlainText,
            "Regex" => PatternFormat::Regex,
            _ => PatternFormat::Wildcards,
        };
        self.files.set_filter(&self.filter.text(), format);
    }

    fn edit_tags(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        choose_tags(&self.window, &self.settings, &self.view.tags, &self.tags.borrow(), move |tags| {
            let Some(inner) = weak.upgrade() else { return };
            *inner.tags.borrow_mut() = tags;
            inner.show_tags();
        });
    }

    fn show_tags(&self) {
        let tags = self.tags.borrow();
        let texts: Vec<_> = tags.iter().map(Tag::as_str).collect();
        self.tags_text.set_text(&texts.join(", "));
    }

    fn save_torrent_file(self: &Rc<Self>) {
        let data = self.torrent.borrow().as_ref().map(|torrent| torrent.params.to_torrent_file());
        let Some(data) = data else { return };
        let name = format!("{}.torrent", self.window.title().unwrap_or_default());
        let dialog = FileDialog::builder().title("Save as torrent file").initial_name(name).build();
        dialog.set_initial_folder(Some(&File::for_path(glib::home_dir())));
        let window = self.window.clone();
        glib::spawn_future_local(async move {
            // An error means that the user chose nothing.
            let Ok(file) = dialog.save_future(Some(&window)).await else { return };
            let Some(mut path) = file.path() else { return };
            if path.extension().is_none_or(|extension| extension != "torrent") {
                path.as_mut_os_string().push(".torrent");
            }
            let written = data.map_err(|error| error.to_string());
            let written = written.and_then(|data| fs::write(&path, data).map_err(|error| error.to_string()));
            if let Err(reason) = written {
                let text = format!("Couldn't export torrent metadata file '{}'. Reason: {reason}.", path.display());
                AlertDialog::builder().message("I/O Error").detail(text).modal(true).build().show(Some(&window));
            }
        });
    }

    fn accept(&self) {
        let path = self.save_path.path();
        if !self.is_automatic() && (path.as_str().is_empty() || path.as_str().contains(|c: char| c.is_ascii_control()))
        {
            let alert = AlertDialog::builder().message("Invalid save path");
            let alert = alert.detail("The \"Save at\" path contains invalid characters.").modal(true);
            alert.build().show(Some(&self.window));
            return;
        }
        let Some(mut torrent) = self.torrent.take() else { return };
        torrent.keeps_file = self.keeps_file.is_active();
        let options = self.options();
        self.save_choices(&options);
        (self.on_done)(torrent, Some(options));
        self.window.close();
    }

    /// Ported from `AddNewTorrentDialog::updateCurrentContext`.
    fn options(&self) -> AddOptions {
        let mut options = AddOptions {
            category: self.category_name().to_owned(),
            tags: self.tags.borrow().clone(),
            sequential: self.sequential.is_active(),
            first_last_piece_priority: self.first_last.is_active(),
            to_queue_top: Some(self.to_queue_top.is_active()),
            stopped: Some(!self.starts.is_active()),
            stop_condition: Some(self.condition()),
            seed_mode: self.seed_mode.is_active(),
            content_layout: Some(layout(self.layout.selected())),
            auto_tmm: Some(self.is_automatic()),
            save_path: Utf8PathBuf::new(),
            use_download_path: None,
            download_path: Utf8PathBuf::new(),
            ..self.given.clone()
        };
        if self.has_metadata.get() {
            let contents = self.files.contents();
            options.file_paths = contents.paths().to_vec();
            options.file_priorities = contents.priorities();
        }
        if !self.is_automatic() {
            options.save_path = self.save_path.path();
            options.use_download_path = Some(self.uses_download_path.is_active());
            if self.uses_download_path.is_active() {
                options.download_path = self.download_path.path();
            }
        }
        options
    }

    fn save_choices(&self, options: &AddOptions) {
        let settings = &self.settings;
        if self.is_default_category.is_active() {
            settings.set(DEFAULT_CATEGORY, &options.category);
        }
        settings.set(REMEMBERS_PATH, &self.remembers_path.is_active());
        let length = usize::try_from(settings.get(HISTORY_LENGTH, 8_i32).clamp(0, 99)).unwrap_or_default();
        for (key, path) in [(SAVE_PATHS, &options.save_path), (DOWNLOAD_PATHS, &options.download_path)] {
            if !path.as_str().is_empty() {
                settings.set(key, &remember(settings.get(key, Vec::new()), path.as_str(), length));
            }
        }
        if self.never_again.is_active() {
            settings.set(ENABLED, &false);
        }
    }
}

#[cfg(test)]
mod tests {
    use mr_core::SessionView;

    use super::{offered_categories, remember};

    #[test]
    fn the_given_category_comes_first() {
        let offered = |given, default: &str| offered_categories(given, default.to_owned(), &SessionView::default());
        assert_eq!(offered("a", "b"), ["a", "b", ""]);
        assert_eq!(offered("a", "a"), ["a", ""]);
        assert_eq!(offered("", "b"), ["b", ""]);
        assert_eq!(offered("", ""), [""]);
    }

    #[test]
    fn the_last_path_comes_first() {
        let history = |paths: &[&str]| paths.iter().map(ToString::to_string).collect::<Vec<_>>();
        assert_eq!(remember(history(&["/a", "/b"]), "/b", 8), ["/b", "/a"]);
        assert_eq!(remember(history(&["/a", "/b"]), "/c", 2), ["/c", "/a"]);
        assert!(remember(history(&["/a"]), "/b", 0).is_empty());
    }
}
