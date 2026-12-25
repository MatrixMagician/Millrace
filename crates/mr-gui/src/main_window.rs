//! The window with the menus, the toolbar and the list of torrents. Ported from upstream's `mainwindow.cpp`.

use std::borrow::Cow;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::BTreeSet;
use std::net::IpAddr;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::gio::{Cancellable, File, ListStore, Menu, MenuItem, SimpleAction, SimpleActionGroup};
use gtk4::glib::{self, Propagation};
use gtk4::prelude::*;
use gtk4::{
    Align, Button, DropDown, Entry, FileDialog, FileFilter, GestureClick, Image, Label, MenuButton, NamedAction,
    Notebook, Orientation, Paned, PolicyType, PopoverMenuBar, ScrolledWindow, Separator, Shortcut, ShortcutController,
    ShortcutScope, ShortcutTrigger, UriLauncher, Widget, Window, gdk,
};
use mr_config::{SettingsStore, Utf8PathBuf};
use mr_core::{
    Categories, CategoryOptions, Log, LogKind, OperatingMode, QueueStep, SessionSettings, SessionStatus, SessionView,
    Tag, TorrentId, TorrentView,
};
use mr_net::{Downloader, friendly_speed};

use crate::about_dialog::show_about;
use crate::add_options_form::AddOptionsForm;
use crate::after_download::CHOICES;
use crate::category_dialog::{create_category, edit_category};
use crate::compare::natural;
use crate::context_menu::pop_up;
use crate::cookies_dialog::edit_cookies;
use crate::creator_dialog::CreatorDialog;
use crate::dialogs::{ask_for_links, ask_for_tag, confirm_exit, confirm_removal, confirm_tracker_removal};
use crate::drops::accept_drops;
use crate::icons::titled;
use crate::log_tab::LogTab;
use crate::lua_plugins_dialog::{PluginEngine, manage_plugins};
use crate::menus::append_submenu;
use crate::options_dialog::{Links, OptionsEngine, Target, open_options};
use crate::properties::{Answer, Properties, Question, TABS};
use crate::rss_engine::RssEngine;
use crate::rss_tab::RssTab;
use crate::rules_dialog::open_rules;
use crate::saved_size::follow_size;
use crate::search_page::SearchEngine;
use crate::search_tab::SearchTab;
use crate::sidebar_rows::Section;
use crate::speed_limits_dialog::{SpeedLimits, edit_speed_limits};
use crate::statistics_dialog::Statistics;
use crate::texts::{Phrase, fill, phrase, plain, tr, tr_as};
use crate::torrent_actions::{self, Edit};
use crate::torrent_menu::torrent_menu;
use crate::torrent_offer::Offer;
use crate::visibility::Visibility;
use crate::{FILTER_COLUMNS, Sidebar, StatusBar, TextFilter, TransferList, icons, menus};

const TITLE: &str = concat!("Millrace ", env!("CARGO_PKG_VERSION"));
const SIDEBAR_WIDTH: &str = "GUI/MainWindow/FiltersSidebarWidth";
const USES_REGEX: &str = "TransferList/UseRegexAsFilteringPattern";
const CONFIRMS_REMOVAL: &str = "Preferences/Advanced/confirmTorrentDeletion";
const LAST_FOLDER: &str = "MainWindow/LastDir";
const TOOLBAR: (&str, &str) = ("toolbar", "Preferences/General/ToolbarDisplayed");
const STATUS_BAR: (&str, &str) = ("status-bar", "Preferences/General/StatusbarDisplayed");
const SIDEBAR: (&str, &str) = ("sidebar", "GUI/MainWindow/FiltersSidebarVisible");
const SPEED_IN_TITLE: (&str, &str) = ("speed-in-title", "Preferences/General/SpeedInTitleBar");
const INSTANCE_NAME: &str = "Application/InstanceName";
const SEARCH: (&str, &str) = ("search", "Preferences/Search/SearchEnabled");
const RSS: (&str, &str) = ("rss", "GUI/RSSWidget/Enabled");
const LOG: (&str, &str) = ("log", "GUI/Log/Enabled");
/// The bits of the kinds of messages that the log shows. All are set at first.
const LOG_KINDS: &str = "GUI/Log/Types";
const KINDS: [(Phrase, &str, LogKind); 4] = [
    (phrase("MainWindow", "Normal Messages", ""), "log-normal", LogKind::Normal),
    (phrase("MainWindow", "Information Messages", ""), "log-info", LogKind::Info),
    (phrase("MainWindow", "Warning Messages", ""), "log-warning", LogKind::Warning),
    (phrase("MainWindow", "Critical Messages", ""), "log-critical", LogKind::Critical),
];

/// What the user asks of the session.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Start(Vec<TorrentId>, OperatingMode),
    Stop(Vec<TorrentId>),
    MoveInQueue(Vec<TorrentId>, QueueStep),
    Edit(Vec<TorrentId>, Edit),
    /// Writes a `.torrent` file for each into the folder.
    Export(Vec<TorrentId>, Utf8PathBuf),
    /// The files go too if the second value is true.
    Remove(Vec<TorrentId>, bool),
    /// Paths and links.
    Add(Vec<String>),
    /// A path or link that a search found, and whether to skip the dialog. `None` follows the settings.
    AddFound(String, Option<bool>),
    AddCategory(String, CategoryOptions),
    EditCategory(String, CategoryOptions),
    RemoveCategories(Vec<String>),
    AddTag(Tag),
    RemoveTags(Vec<Tag>),
    /// From every torrent, by its host.
    RemoveTracker(String),
    Ban(Vec<IpAddr>),
    PauseSession,
    ResumeSession,
    UseAlternativeLimits(bool),
    LimitSpeed(SpeedLimits),
    /// The answer goes to `MainWindow::answer`.
    Ask(Question),
    /// A title and a text for a notification of the desktop.
    Notify(Cow<'static, str>, Cow<'static, str>),
    /// Selects the item in the file manager, or at least opens the folder it is in.
    ShowInFolder(Utf8PathBuf),
    Quit,
}

#[derive(Clone)]
pub struct MainWindow {
    pub window: Window,
    inner: Rc<Inner>,
}

pub struct Inner {
    pub window: Window,
    pub settings: Arc<SettingsStore>,
    pub session: SessionSettings,
    pub categories: RefCell<Arc<Categories>>,
    tags: RefCell<Arc<BTreeSet<Tag>>>,
    is_queueing: Cell<bool>,
    is_transferring: Cell<bool>,
    is_asking_to_quit: Cell<bool>,
    pub list: Rc<TransferList>,
    tabs: Notebook,
    transfers_title: Label,
    log: RefCell<Option<LogTab>>,
    search: RefCell<Option<Rc<SearchTab>>>,
    search_engine: OnceCell<SearchEngine>,
    rss: RefCell<Option<Rc<RssTab>>>,
    rss_engine: OnceCell<RssEngine>,
    options_engine: OnceCell<OptionsEngine>,
    plugin_engine: OnceCell<PluginEngine>,
    plugin_menu: Menu,
    /// The settings are read before the options show, and the user may ask again in the meantime.
    is_opening_options: Cell<bool>,
    status: RefCell<SessionStatus>,
    /// While it is open.
    statistics: RefCell<Option<Statistics>>,
    creator: RefCell<Option<Rc<CreatorDialog>>>,
    sidebar: Sidebar,
    properties: Rc<Properties>,
    status_bar: StatusBar,
    toolbar: gtk4::Box,
    toolbar_buttons: gtk4::Box,
    /// The parts of the toolbar that only make sense with a queue.
    queue_buttons: gtk4::Box,
    filter_text: Entry,
    filter_column: DropDown,
    /// Locks the window. It only shows if the window can come back.
    lock_button: gtk4::Box,
    lock_menu: Menu,
    visibility: Rc<Visibility>,
    actions: SimpleActionGroup,
    /// Those of the menu of the selected torrents.
    pub torrent_actions: SimpleActionGroup,
    on_command: Rc<dyn Fn(Command)>,
}

impl MainWindow {
    pub fn new(settings: Arc<SettingsStore>, session: SessionSettings, on_command: impl Fn(Command) + 'static) -> Self {
        let on_command: Rc<dyn Fn(Command)> = Rc::new(on_command);
        let list = Rc::new(TransferList::new(&settings));
        let filtered = Rc::clone(&list);
        let sidebar = Sidebar::new(Arc::clone(&settings), move |filter| filtered.set_filter(filter.clone()));
        list.set_filter(sidebar.filter());
        let send = Rc::clone(&on_command);
        let status_bar =
            StatusBar::new(Arc::clone(&settings), move |enabled| send(Command::UseAlternativeLimits(enabled)));

        let queue_buttons = gtk4::Box::new(Orientation::Horizontal, 0);
        queue_buttons.append(&Separator::new(Orientation::Vertical));
        for (action, icon, text, tooltip) in [
            (
                "win.queue-top",
                "go-top",
                tr("MainWindow", "Top of Queue"),
                tr("MainWindow", "Move to the top of the queue"),
            ),
            ("win.queue-up", "go-up", tr("MainWindow", "Move Up Queue"), tr("MainWindow", "Move up in the queue")),
            (
                "win.queue-down",
                "go-down",
                tr("MainWindow", "Move Down Queue"),
                tr("MainWindow", "Move down in the queue"),
            ),
            (
                "win.queue-bottom",
                "go-bottom",
                tr("MainWindow", "Bottom of Queue"),
                tr("MainWindow", "Move to the bottom of the queue"),
            ),
        ] {
            queue_buttons.append(&button(action, icon, &text, &tooltip));
        }
        let toolbar_buttons = gtk4::Box::new(Orientation::Horizontal, 0);
        let plugin_menu = Menu::new();
        toolbar_buttons.append(&button(
            "win.open",
            "list-add",
            &tr("MainWindow", "Open"),
            &plain(&tr("MainWindow", "&Add Torrent File...")),
        ));
        toolbar_buttons.append(&button(
            "win.open-links",
            "insert-link",
            &tr("MainWindow", "Open URL"),
            &plain(&tr("MainWindow", "Add Torrent &Link...")),
        ));
        let remove = plain(&tr("MainWindow", "&Remove"));
        toolbar_buttons.append(&button("win.remove", "list-remove", &remove, &remove));
        toolbar_buttons.append(&Separator::new(Orientation::Vertical));
        let (start, stop) = (plain(&tr("MainWindow", "Sta&rt")), plain(&tr("MainWindow", "Sto&p")));
        toolbar_buttons.append(&button("win.start", "torrent-start", &start, &start));
        toolbar_buttons.append(&button("win.stop", "torrent-stop", &stop, &stop));
        toolbar_buttons.append(&button(
            "torrent.open-folder",
            "directory",
            &tr("MainWindow", "Open Folder"),
            &tr("MainWindow", "Open Destination Folder"),
        ));
        toolbar_buttons.append(&queue_buttons);
        toolbar_buttons.append(&Separator::new(Orientation::Vertical));
        let creator = plain(&tr("MainWindow", "Torrent &Creator"));
        toolbar_buttons.append(&button("win.create-torrent", "torrent-creator", &creator, &creator));
        toolbar_buttons.append(&Separator::new(Orientation::Vertical));
        toolbar_buttons.append(&button(
            "win.options",
            "configure",
            &tr("MainWindow", "Preferences"),
            &tr("MainWindow", "Preferences"),
        ));
        // With text they can need more room than the screen has.
        let scrolled = ScrolledWindow::builder().child(&toolbar_buttons).vscrollbar_policy(PolicyType::Never);
        let toolbar = gtk4::Box::new(Orientation::Horizontal, 0);
        toolbar.append(&scrolled.hexpand(true).build());
        let regex_menu = Menu::new();
        regex_menu.append(Some(&tr("MainWindow", "Use regular expressions")), Some("win.regex"));
        let filter_text = Entry::builder()
            .placeholder_text(tr("MainWindow", "Filter torrents..."))
            .width_chars(24)
            .extra_menu(&regex_menu)
            .build();
        let titles = FILTER_COLUMNS.map(|column| column.title());
        let filter_column = DropDown::from_strings(&titles.each_ref().map(|title| title.as_ref()));
        let filter = gtk4::Box::new(Orientation::Horizontal, 0);
        filter.append(&filter_text);
        filter.append(&Label::builder().label(tr("MainWindow", "Filter by:")).margin_start(6).margin_end(6).build());
        filter.append(&filter_column);
        toolbar.append(&filter);
        let lock_menu = Menu::new();
        let lock_choices = Menu::new();
        lock_choices.append(Some(&tr("MainWindow", "&Set Password")), Some("win.set-lock-password"));
        lock_choices.append(Some(&tr("MainWindow", "&Clear Password")), Some("win.clear-lock-password"));
        let lock_button = gtk4::Box::builder().visible(false).build();
        lock_button.append(&button(
            "win.lock",
            "object-locked",
            &tr("MainWindow", "Lock"),
            &plain(&tr("MainWindow", "L&ock qBittorrent")),
        ));
        lock_button.append(&MenuButton::builder().menu_model(&lock_choices).has_frame(false).build());
        toolbar.append(&lock_button);

        let properties = Properties::new(Arc::clone(&settings), &list.widget, Rc::clone(&on_command));
        let (selected, panel) = (Rc::downgrade(&list), Rc::downgrade(&properties));
        if let Some(model) = list.table.model() {
            model.connect_selection_changed(move |_, _, _| {
                let (Some(list), Some(panel)) = (selected.upgrade(), panel.upgrade()) else { return };
                panel.select(&list.selected_torrents());
            });
        }
        let right = gtk4::Box::new(Orientation::Vertical, 0);
        right.append(&properties.paned);
        right.append(&properties.tab_bar);
        let content = Paned::builder()
            .start_child(&sidebar.widget)
            .end_child(&right)
            .resize_start_child(false)
            .position(settings.get(SIDEBAR_WIDTH, 120))
            .vexpand(true)
            .build();
        let tabs = Notebook::new();
        let (title, transfers_title) = titled("folder-remote", &tr("MainWindow", "Transfers"));
        tabs.append_page(&content, Some(&title));
        // The filter is for the list of torrents, which is always the first tab.
        tabs.connect_switch_page(move |_, _, tab| filter.set_visible(tab == 0));
        let column = gtk4::Box::new(Orientation::Vertical, 0);
        menus::read_option(&settings);
        let menu_bar = PopoverMenuBar::from_model(Some(&menu_bar(&plugin_menu, &lock_menu)));
        menus::show_icons(&menu_bar);
        column.append(&menu_bar);
        column.append(&toolbar);
        column.append(&tabs);
        column.append(&status_bar.widget);
        let window = Window::builder().title(TITLE).child(&column).build();
        follow_size(&window, &settings, "MainWindow", (1100, 700));

        let widths = Arc::clone(&settings);
        content.connect_position_notify(move |content| widths.set(SIDEBAR_WIDTH, &content.position()));

        let actions = SimpleActionGroup::new();
        window.insert_action_group("win", Some(&actions));
        let visibility = Visibility::new(&window, Arc::clone(&settings), Rc::clone(&on_command));
        let inner = Rc::new(Inner {
            window: window.clone(),
            settings,
            session,
            categories: RefCell::default(),
            tags: RefCell::default(),
            is_queueing: Cell::default(),
            is_transferring: Cell::default(),
            is_asking_to_quit: Cell::default(),
            list,
            tabs,
            transfers_title,
            log: RefCell::default(),
            search: RefCell::default(),
            search_engine: OnceCell::new(),
            rss: RefCell::default(),
            rss_engine: OnceCell::new(),
            options_engine: OnceCell::new(),
            plugin_engine: OnceCell::new(),
            plugin_menu,
            is_opening_options: Cell::default(),
            status: RefCell::default(),
            statistics: RefCell::default(),
            creator: RefCell::default(),
            sidebar,
            properties,
            status_bar,
            toolbar,
            toolbar_buttons,
            queue_buttons,
            filter_text,
            filter_column,
            lock_button,
            lock_menu,
            visibility,
            actions,
            torrent_actions: SimpleActionGroup::new(),
            on_command,
        });
        window.insert_action_group("torrent", Some(&inner.torrent_actions));
        inner.add_actions();
        torrent_actions::add_actions(&inner);
        inner.open_menu_on_click();
        let weak = Rc::downgrade(&inner);
        accept_drops(&inner.list.widget, move |sources| {
            weak.upgrade().inspect(|inner| inner.take_drop(sources));
        });
        let weak = Rc::downgrade(&inner);
        inner.tabs.connect_switch_page(move |_, page, _| {
            let search = weak.upgrade().and_then(|inner| inner.search.borrow().clone());
            if let Some(search) = search.filter(|search| search.widget == *page) {
                // The page only shows after this signal.
                glib::idle_add_local_once(move || search.focus_pattern());
            }
        });
        window.add_controller(shortcuts(SHORTCUTS, ShortcutScope::Global));
        // Elsewhere these keys delete text.
        inner.list.table.add_controller(shortcuts(LIST_SHORTCUTS, ShortcutScope::Local));
        let weak = Rc::downgrade(&inner);
        window.connect_close_request(move |_| {
            weak.upgrade().filter(|inner| !inner.visibility.close_to_tray()).as_ref().inspect(|inner| inner.quit());
            // The window goes when the session has ended.
            Propagation::Stop
        });
        Self { window, inner }
    }

    /// Takes over a new view of the session, and settings that changed.
    pub fn update(&self, view: &SessionView) {
        let inner = &self.inner;
        *inner.categories.borrow_mut() = Arc::clone(&view.categories);
        *inner.tags.borrow_mut() = Arc::clone(&view.tags);
        inner.is_queueing.set(view.status.is_queueing);
        let is_active = |torrent: &Arc<TorrentView>| {
            torrent.status.upload_payload_rate > 0 || torrent.status.download_payload_rate > 0
        };
        inner.is_transferring.set(view.torrents.values().any(is_active));
        // The first view comes before the session has started, and does not know of the queue.
        inner.list.set_queueing(inner.session.queueing());
        inner.list.update(view);
        inner.transfers_title.set_text(&fill(&tr("MainWindow", "Transfers (%1)"), &[&view.torrents.len().to_string()]));
        inner.properties.update(view);
        inner.sidebar.update(view);
        inner.status_bar.update(&view.status);
        inner.status.replace(view.status.clone());
        inner.statistics.borrow().as_ref().inspect(|statistics| statistics.update(&view.status));
        inner.queue_buttons.set_visible(view.status.is_queueing);
        for action in ["queue-top", "queue-up", "queue-down", "queue-bottom"] {
            inner.enable(action, view.status.is_queueing);
        }
        inner.enable("pause-session", !view.status.is_paused);
        inner.enable("resume-session", view.status.is_paused);
        inner.show_title();
    }

    /// Shows the window for the first time, unless it starts hidden.
    pub fn start(&self) {
        self.inner.visibility.start();
    }

    /// Brings the window to the user.
    pub fn activate(&self) {
        self.inner.visibility.activate();
    }

    /// Whether an icon in the notification area shows. Only then can the window hide or be locked.
    pub fn set_tray(&self, has_tray: bool) {
        let inner = &self.inner;
        if inner.visibility.has_tray() == has_tray {
            return;
        }
        inner.visibility.set_tray(has_tray);
        inner.enable("lock", has_tray);
        inner.lock_button.set_visible(has_tray);
        inner.lock_menu.remove_all();
        if has_tray {
            let choices = Menu::new();
            choices.append(Some(&tr("MainWindow", "&Set Password")), Some("win.set-lock-password"));
            choices.append(Some(&tr("MainWindow", "&Clear Password")), Some("win.clear-lock-password"));
            append_submenu(&inner.lock_menu, &tr("MainWindow", "L&ock qBittorrent"), "object-locked", &choices);
        }
    }

    pub fn is_locked(&self) -> bool {
        self.inner.visibility.is_locked()
    }

    pub fn status(&self) -> SessionStatus {
        self.inner.status.borrow().clone()
    }

    /// Runs an action of the window, such as `open`.
    pub fn run(&self, action: &str) {
        self.inner.run(action);
    }

    /// Makes the search tab possible, and shows it if the user had it open.
    pub fn offer_search(&self, engine: SearchEngine) {
        if self.inner.search_engine.set(engine).is_ok() {
            self.inner.toggle(SEARCH, false, Inner::set_search_visible);
        }
    }

    /// The same for the RSS reader.
    pub fn offer_rss(&self, engine: RssEngine) {
        if self.inner.rss_engine.set(engine).is_ok() {
            self.inner.toggle(RSS, false, Inner::set_rss_visible);
        }
    }

    /// The same for the options.
    pub fn offer_options(&self, engine: OptionsEngine) {
        // The first one stays.
        let _ = self.inner.options_engine.set(engine);
    }

    /// The same for the Lua plugins.
    pub fn offer_plugins(&self, engine: PluginEngine) {
        let (mut plugins, menu) = (engine.plugins.subscribe(), self.inner.plugin_menu.clone());
        if self.inner.plugin_engine.set(engine).is_err() {
            return;
        }
        // This ends with the plugins.
        glib::spawn_future_local(async move {
            loop {
                menu.remove_all();
                for plugin in
                    plugins.borrow_and_update().iter().filter(|plugin| plugin.is_enabled && plugin.is_invocable)
                {
                    let item = MenuItem::new(Some(&plugin.name.replace('_', "__")), None);
                    item.set_action_and_target_value(Some("win.invoke-plugin"), Some(&plugin.id.to_variant()));
                    menu.append_item(&item);
                }
                if plugins.changed().await.is_err() {
                    return;
                }
            }
        });
    }

    /// Follows settings that can change elsewhere.
    pub fn configure(&self) {
        self.inner.show_title();
        self.inner.list.configure();
        self.inner.properties.configure();
        self.inner.search.borrow().as_ref().inspect(|tab| tab.configure());
    }

    /// Takes over new messages, if the user wants to see the log.
    pub fn update_log(&self, log: &Log) {
        self.inner.log.borrow().as_ref().inspect(|tab| tab.update(log));
    }

    pub fn answer(&self, answer: Answer) {
        self.inner.properties.answer(answer);
    }

    pub fn list(&self) -> &TransferList {
        &self.inner.list
    }

    pub fn sidebar(&self) -> &Sidebar {
        &self.inner.sidebar
    }
}

impl Inner {
    fn show_title(&self) {
        let shows_speed = self.settings.get(SPEED_IN_TITLE.1, false);
        let instance = self.settings.get(INSTANCE_NAME, String::new());
        self.window.set_title(Some(&title(&self.status.borrow(), shows_speed, &instance)));
    }

    fn add_actions(self: &Rc<Self>) {
        self.on("start", |inner| inner.send(Command::Start(inner.list.selected(), OperatingMode::AutoManaged)));
        self.on("force-start", |inner| inner.send(Command::Start(inner.list.selected(), OperatingMode::Forced)));
        self.on("stop", |inner| inner.send(Command::Stop(inner.list.selected())));
        self.on("queue-top", |inner| inner.send(Command::MoveInQueue(inner.list.selected(), QueueStep::Top)));
        self.on("queue-up", |inner| inner.send(Command::MoveInQueue(inner.list.selected(), QueueStep::Up)));
        self.on("queue-down", |inner| inner.send(Command::MoveInQueue(inner.list.selected(), QueueStep::Down)));
        self.on("queue-bottom", |inner| inner.send(Command::MoveInQueue(inner.list.selected(), QueueStep::Bottom)));
        self.on("pause-session", |inner| inner.send(Command::PauseSession));
        self.on("resume-session", |inner| inner.send(Command::ResumeSession));
        self.on("quit", |inner| {
            // Nobody should end a program that is locked.
            let weak = Rc::downgrade(inner);
            let quit = move |_: &Rc<Visibility>| {
                weak.upgrade().as_ref().inspect(|inner| inner.quit());
            };
            if inner.window.is_visible() { inner.quit() } else { inner.visibility.unlocked(quit) }
        });
        self.on("toggle-visibility", |inner| inner.visibility.toggle());
        self.on("lock", |inner| inner.visibility.lock());
        self.on("set-lock-password", |inner| inner.visibility.set_password(|_| ()));
        self.on("clear-lock-password", |inner| inner.visibility.clear_password());
        self.enable("lock", false);
        self.on("alternative-limits", |inner| {
            let is_alternative = inner.status.borrow().uses_alternative_limits;
            inner.send(Command::UseAlternativeLimits(!is_alternative));
        });
        self.on("remove", |inner| inner.remove(inner.list.selected(), false));
        self.on("remove-with-content", |inner| inner.remove(inner.list.selected(), true));
        self.on("start-shown", |inner| inner.send(Command::Start(inner.list.shown(), OperatingMode::AutoManaged)));
        self.on("force-start-shown", |inner| inner.send(Command::Start(inner.list.shown(), OperatingMode::Forced)));
        self.on("stop-shown", |inner| inner.send(Command::Stop(inner.list.shown())));
        self.on("remove-shown", |inner| inner.remove(inner.list.shown(), false));
        self.on("add-category", |inner| inner.add_category(""));
        self.on("add-subcategory", |inner| {
            inner.sidebar.selected(Section::Categories).inspect(|parent| inner.add_category(parent));
        });
        self.on("edit-category", |inner| {
            let Some(name) = inner.sidebar.selected(Section::Categories) else { return };
            let (categories, weak) = (inner.categories.borrow().clone(), Rc::downgrade(inner));
            edit_category(&inner.window, inner.session.clone(), categories, &name, move |name, options| {
                weak.upgrade().inspect(|inner| inner.send(Command::EditCategory(name, options)));
            });
        });
        self.on("remove-category", |inner| {
            let category = inner.sidebar.selected(Section::Categories);
            inner.send(Command::RemoveCategories(category.into_iter().collect()));
        });
        self.on("remove-unused-categories", |inner| {
            inner.send(Command::RemoveCategories(inner.unused(Section::Categories)));
        });
        self.on("add-tag", |inner| {
            let known = inner.sidebar.names(Section::Tags).into_iter().map(|(name, _)| name).collect();
            let weak = Rc::downgrade(inner);
            ask_for_tag(&inner.window, known, move |tag| {
                weak.upgrade().inspect(|inner| inner.send(Command::AddTag(tag.clone())));
            });
        });
        self.on("remove-tag", |inner| {
            let tag = inner.sidebar.selected(Section::Tags).and_then(|name| Tag::new(&name));
            inner.send(Command::RemoveTags(tag.into_iter().collect()));
        });
        self.on("remove-unused-tags", |inner| {
            let tags = inner.unused(Section::Tags);
            inner.send(Command::RemoveTags(tags.iter().filter_map(|name| Tag::new(name)).collect()));
        });
        self.on("remove-tracker", |inner| {
            let Some(host) = inner.sidebar.selected(Section::Trackers) else { return };
            let (weak, removed) = (Rc::downgrade(inner), host.clone());
            confirm_tracker_removal(&inner.window, &inner.settings, &host, move || {
                weak.upgrade().inspect(|inner| inner.send(Command::RemoveTracker(removed.clone())));
            });
        });
        for (tab, _, _, key) in TABS {
            let action = SimpleAction::new(&format!("tab-{tab}"), None);
            let weak = Rc::downgrade(&self.properties);
            action.connect_activate(move |_, _| {
                weak.upgrade().inspect(|panel| panel.choose(tab));
            });
            self.actions.add_action(&action);
            let name = format!("win.tab-{tab}");
            self.window.add_controller(shortcuts(&[(key, &name)], ShortcutScope::Global));
        }
        self.on("open", Self::open_files);
        self.on("open-links", |inner| {
            let weak = Rc::downgrade(inner);
            ask_for_links(&inner.window, &inner.settings, move |links| {
                weak.upgrade().inspect(|inner| inner.send(Command::Add(links.clone())));
            });
        });
        self.on("find", |inner| {
            if inner.tabs.current_page() != Some(0) {
                let search = inner.search.borrow().clone();
                search.filter(|search| search.widget.is_mapped()).inspect(|search| search.toggle_focus());
                return;
            }
            let is_in_filter = inner.filter_text.focus_child().is_some();
            if !(is_in_filter && inner.properties.focus_file_filter()) {
                inner.filter_text.grab_focus();
            }
        });
        self.on("show-transfers", |inner| inner.tabs.set_current_page(Some(0)));
        self.on("show-search", |inner| {
            if inner.search.borrow().is_none() {
                inner.run(SEARCH.0);
            }
            let page = inner.search.borrow().as_ref().and_then(|tab| inner.tabs.page_num(&tab.widget));
            if page.is_some() {
                inner.tabs.set_current_page(page);
            }
        });
        self.on("show-rss", |inner| {
            if inner.rss.borrow().is_none() {
                inner.run(RSS.0);
            }
            let page = inner.rss.borrow().as_ref().and_then(|tab| inner.tabs.page_num(&tab.widget));
            if page.is_some() {
                inner.tabs.set_current_page(page);
            }
        });
        self.on("rss-rules", |inner| inner.open_rules(&inner.window));
        self.on("options", |inner| inner.open_options(None));
        self.on("statistics", Self::open_statistics);
        self.on("plugins", |inner| {
            inner.plugin_engine.get().inspect(|engine| manage_plugins(&inner.window, &inner.settings, engine));
        });
        let invoke = SimpleAction::new("invoke-plugin", Some(glib::VariantTy::STRING));
        let weak = Rc::downgrade(self);
        invoke.connect_activate(move |_, id| {
            let (Some(inner), Some(id)) = (weak.upgrade(), id.and_then(|id| id.get::<String>())) else { return };
            let Some(PluginEngine { plugins, runtime }) = inner.plugin_engine.get().cloned() else { return };
            runtime.spawn(async move { plugins.invoke(id).await });
        });
        self.actions.add_action(&invoke);
        self.on("create-torrent", |inner| inner.open_creator(None));
        self.on("about", |inner| show_about(&inner.window, &inner.settings));
        self.on("cookies", |inner| {
            let Some(engine) = inner.options_engine.get() else { return };
            edit_cookies(&inner.window, &inner.settings, engine.core.downloader().clone());
        });
        self.on("documentation", |inner| inner.open_page("https://wiki.qbittorrent.org"));
        self.on("donate", |inner| inner.open_page("https://www.qbittorrent.org/donate"));
        self.on("speed-limits", |inner| {
            let weak = Rc::downgrade(inner);
            edit_speed_limits(&inner.window, &inner.settings, &inner.session, move |limits| {
                weak.upgrade().inspect(|inner| inner.send(Command::LimitSpeed(limits)));
            });
        });
        self.on("connection-options", |inner| inner.open_options(Some(Target::Connection)));
        self.on("rss-options", |inner| inner.open_options(Some(Target::Rss)));
        self.on("speed-options", |inner| inner.open_options(Some(Target::SpeedGraphs)));
        self.add_exit_choice();
        self.add_toolbar_styles();
        self.on("show-log", |inner| {
            if inner.log.borrow().is_none() {
                inner.run(LOG.0);
            }
            let page = inner.log.borrow().as_ref().and_then(|tab| inner.tabs.page_num(&tab.widget));
            inner.tabs.set_current_page(page);
        });

        self.toggle(TOOLBAR, true, |inner, is_on| {
            if !is_on {
                // Otherwise a filter that nobody can see would hide torrents.
                inner.filter_text.set_text("");
            }
            inner.toolbar.set_visible(is_on);
        });
        self.toggle(STATUS_BAR, true, |inner, is_on| inner.status_bar.widget.set_visible(is_on));
        self.toggle(SIDEBAR, true, |inner, is_on| inner.sidebar.set_visible(is_on));
        // The next view of the session changes the title.
        self.toggle(SPEED_IN_TITLE, false, |_, _| ());
        self.toggle(("regex", USES_REGEX), false, |inner, _| inner.apply_text_filter());
        for (_, name, kind) in KINDS {
            let is_on = self.settings.get(LOG_KINDS, -1) & kind as i32 != 0;
            let action = SimpleAction::new_stateful(name, None, &is_on.to_variant());
            let weak = Rc::downgrade(self);
            action.connect_activate(move |action, _| {
                let Some(inner) = weak.upgrade() else { return };
                let kinds = inner.settings.get(LOG_KINDS, -1) ^ kind as i32;
                action.set_state(&(kinds & kind as i32 != 0).to_variant());
                inner.settings.set(LOG_KINDS, &kinds);
                inner.log.borrow().as_ref().inspect(|tab| tab.set_kinds(kinds));
            });
            self.actions.add_action(&action);
        }
        self.toggle(LOG, false, Self::set_log_visible);

        let weak = Rc::downgrade(self);
        self.filter_text.connect_changed(move |_| {
            weak.upgrade().inspect(|inner| inner.apply_text_filter());
        });
        let weak = Rc::downgrade(self);
        self.filter_column.connect_selected_notify(move |_| {
            weak.upgrade().inspect(|inner| inner.apply_text_filter());
        });
    }

    fn set_search_visible(&self, is_visible: bool) {
        let Some(engine) = self.search_engine.get().filter(|_| is_visible) else {
            // This stops its searches.
            if let Some(old) = self.search.take() {
                self.tabs.remove_page(self.tabs.page_num(&old.widget));
            }
            return;
        };
        let (tabs, send, visibility) =
            (self.tabs.downgrade(), Rc::clone(&self.on_command), Rc::downgrade(&self.visibility));
        let on_end = move |tab: &SearchTab, has_failed| {
            let (Some(tabs), Some(visibility)) = (tabs.upgrade(), visibility.upgrade()) else { return };
            if tabs.current_page() != tabs.page_num(&tab.widget) || !visibility.is_in_sight() {
                let text = if has_failed {
                    tr("MainWindow", "Search has failed")
                } else {
                    tr("MainWindow", "Search has finished")
                };
                send(Command::Notify(tr("MainWindow", "Search Engine"), text));
            }
        };
        let tab = SearchTab::new(Arc::clone(&self.settings), engine.clone(), Rc::clone(&self.on_command), on_end);
        self.tabs.insert_page(&tab.widget, Some(&titled("edit-find", &tr("MainWindow", "Search")).0), Some(1));
        self.search.replace(Some(tab));
    }

    /// A form for the options of torrents that are added later.
    fn new_form(&self) -> AddOptionsForm {
        let (categories, tags) = (self.categories.borrow().clone(), self.tags.borrow().clone());
        AddOptionsForm::new(Arc::clone(&self.settings), self.session.clone(), categories, tags)
    }

    fn open_rules(&self, parent: &Window) {
        if let Some(engine) = self.rss_engine.get() {
            open_rules(parent, &self.settings, engine.clone(), self.new_form());
        }
    }

    fn open_page(&self, url: &str) {
        UriLauncher::new(url).launch(Some(&self.window), None::<&Cancellable>, |_| ());
    }

    fn open_statistics(self: &Rc<Self>) {
        if let Some(statistics) = self.statistics.borrow().as_ref() {
            return statistics.window.present();
        }
        let statistics = Statistics::new(&self.window, &self.settings);
        statistics.update(&self.status.borrow());
        let weak = Rc::downgrade(self);
        statistics.window.connect_close_request(move |_| {
            weak.upgrade().inspect(|inner| drop(inner.statistics.take()));
            Propagation::Proceed
        });
        statistics.window.present();
        self.statistics.replace(Some(statistics));
    }

    fn open_creator(self: &Rc<Self>, source: Option<&str>) {
        let Some(engine) = self.options_engine.get() else { return };
        let open = self.creator.borrow().clone();
        let dialog = open.unwrap_or_else(|| {
            let (core, runtime) = (engine.core.clone(), engine.runtime.clone());
            let dialog = CreatorDialog::new(&self.window, &self.settings, core, runtime);
            let weak = Rc::downgrade(self);
            dialog.window.connect_close_request(move |_| {
                weak.upgrade().inspect(|inner| drop(inner.creator.take()));
                Propagation::Proceed
            });
            self.creator.replace(Some(Rc::clone(&dialog)));
            dialog
        });
        source.inspect(|source| dialog.set_source(source));
        dialog.window.present();
    }

    /// Adds the torrents among what was dropped. Without any, the first file is to become one.
    fn take_drop(self: &Rc<Self>, sources: Vec<String>) {
        let (torrents, others): (Vec<_>, Vec<_>) = sources.into_iter().partition(|source| is_torrent(source));
        if !torrents.is_empty() {
            self.send(Command::Add(torrents));
        } else if let Some(source) = others.first() {
            self.open_creator(Some(source));
        }
    }

    fn open_options(self: &Rc<Self>, target: Option<Target>) {
        let Some(engine) = self.options_engine.get().cloned() else { return };
        if self.is_opening_options.replace(true) {
            return;
        }
        let (form, rules, inner) = (Rc::clone(self), Rc::clone(self), Rc::clone(self));
        let links = Links {
            new_form: Rc::new(move || form.new_form()),
            open_rules: Rc::new(move |parent| rules.open_rules(parent)),
        };
        glib::spawn_future_local(async move {
            open_options(&inner.window, &inner.settings, engine, links, target).await;
            inner.is_opening_options.set(false);
        });
    }

    fn set_rss_visible(&self, is_visible: bool) {
        let Some(engine) = self.rss_engine.get().filter(|_| is_visible) else {
            if let Some(old) = self.rss.take() {
                self.tabs.remove_page(self.tabs.page_num(&old.widget));
            }
            return;
        };
        let (title, text) = titled("application-rss", "RSS");
        let show_unread = move |count| text.set_text(&format!("RSS ({count})"));
        let tab = RssTab::new(&self.settings, engine.clone(), Rc::clone(&self.on_command), show_unread);
        let place = if self.search.borrow().is_some() { 2 } else { 1 };
        self.tabs.insert_page(&tab.widget, Some(&title), Some(place));
        self.rss.replace(Some(tab));
    }

    fn set_log_visible(&self, is_visible: bool) {
        for (_, name, _) in KINDS {
            self.enable(name, is_visible);
        }
        // The next look at the log fills a new tab.
        let tab = is_visible.then(|| LogTab::new(self.settings.get(LOG_KINDS, -1)));
        if let Some(tab) = &tab {
            self.tabs.append_page(&tab.widget, Some(&titled("help-contents", &tr("MainWindow", "Execution Log")).0));
        }
        if let Some(old) = self.log.replace(tab) {
            self.tabs.remove_page(self.tabs.page_num(&old.widget));
        }
    }

    fn open_menu_on_click(self: &Rc<Self>) {
        let table = &self.list.table;
        let weak = Rc::downgrade(self);
        let click = GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
        click.connect_pressed(move |_, _, x, y| {
            if let Some(inner) = weak.upgrade().filter(|inner| inner.list.select_at(x, y)) {
                pop_up(&inner.torrent_menu(), &inner.list.widget, &inner.list.table, x, y);
            }
        });
        table.add_controller(click);
        let weak = Rc::downgrade(self);
        table.connect_activate(move |_, _| {
            weak.upgrade().inspect(torrent_actions::activate);
        });
    }

    /// For the torrents that are selected now.
    fn torrent_menu(&self) -> Menu {
        let torrents = self.list.selected_torrents();
        let offer = Offer::new(torrents.iter().map(|torrent| &**torrent), self.is_queueing.get());
        let set_enabled = |name: &str, is_enabled| {
            let action = self.torrent_actions.lookup_action(name).and_downcast::<SimpleAction>();
            action.inspect(|action| action.set_enabled(is_enabled));
        };
        set_enabled("reannounce", offer.reannounce);
        set_enabled("copy-hash-v1", offer.has_v1);
        set_enabled("copy-hash-v2", offer.has_v2);
        // No entry stands for the empty name.
        let category = offer.category.clone().unwrap_or_default();
        self.torrent_actions.change_action_state("category", &category.to_variant());
        let mut categories: Vec<String> = self.categories.borrow().iter().map(|(name, _)| name.clone()).collect();
        categories.sort_by(|left, right| natural(left, right).then_with(|| left.cmp(right)));
        torrent_menu(&offer, &categories, &self.tags.borrow(), self.is_queueing.get())
    }

    pub fn run(&self, action: &str) {
        self.actions.activate_action(action, None);
    }

    fn quit(self: &Rc<Self>) {
        if !self.is_transferring.get() {
            return self.send(Command::Quit);
        }
        if self.is_asking_to_quit.replace(true) {
            return;
        }
        if !self.window.is_visible() {
            self.window.present();
        }
        let weak = Rc::downgrade(self);
        confirm_exit(&self.window, &self.settings, move |quits| {
            let Some(inner) = weak.upgrade() else { return };
            inner.is_asking_to_quit.set(false);
            if quits {
                inner.send(Command::Quit);
            }
        });
    }

    fn add_category(self: &Rc<Self>, parent: &str) {
        let (categories, weak) = (self.categories.borrow().clone(), Rc::downgrade(self));
        create_category(&self.window, self.session.clone(), categories, parent, move |name, options| {
            weak.upgrade().inspect(|inner| inner.send(Command::AddCategory(name, options)));
        });
    }

    /// The categories or tags that no torrent has.
    fn unused(&self, section: Section) -> Vec<String> {
        let names = self.sidebar.names(section).into_iter();
        names.filter(|(_, count)| *count == 0).map(|(name, _)| name).collect()
    }

    fn remove(self: &Rc<Self>, ids: Vec<TorrentId>, removes_content: bool) {
        let Some(name) = ids.first().and_then(|id| self.list.name(*id)) else { return };
        if !self.settings.get(CONFIRMS_REMOVAL, true) {
            return self.send(Command::Remove(ids, removes_content));
        }
        let weak = Rc::downgrade(self);
        confirm_removal(&self.window, &self.settings, (ids.len(), &name), removes_content, move |removes_content| {
            weak.upgrade().inspect(|inner| inner.send(Command::Remove(ids.clone(), removes_content)));
        });
    }

    fn open_files(self: &Rc<Self>) {
        let filter = FileFilter::new();
        filter.set_name(Some(&tr("MainWindow", "Torrent Files")));
        filter.add_suffix("torrent");
        let filters = ListStore::from_iter([filter]);
        let folder: String = self.settings.get(LAST_FOLDER, String::new());
        let folder = if folder.is_empty() { glib::home_dir() } else { folder.into() };
        let dialog = FileDialog::builder().title(tr("MainWindow", "Open Torrent Files")).filters(&filters).build();
        dialog.set_initial_folder(Some(&File::for_path(folder)));
        let inner = Rc::clone(self);
        glib::spawn_future_local(async move {
            // An error means that the user chose nothing.
            let Ok(files) = dialog.open_multiple_future(Some(&inner.window)).await else { return };
            let paths: Vec<_> = files.iter::<File>().flatten().filter_map(|file| file.path()).collect();
            if let Some(folder) = paths.first().and_then(|path| path.parent()).and_then(|folder| folder.to_str()) {
                inner.settings.set(LAST_FOLDER, &folder.to_owned());
            }
            let paths = paths.into_iter().filter_map(|path| path.into_os_string().into_string().ok()).collect();
            inner.send(Command::Add(paths));
        });
    }

    fn on(self: &Rc<Self>, name: &str, run: fn(&Rc<Self>)) {
        let action = SimpleAction::new(name, None);
        let weak = Rc::downgrade(self);
        action.connect_activate(move |_, _| {
            weak.upgrade().as_ref().inspect(|inner| run(inner));
        });
        self.actions.add_action(&action);
    }

    /// What to do once every download has finished.
    fn add_exit_choice(&self) {
        let settings = Arc::clone(&self.settings);
        let choose = move |chosen: &str| {
            for (_, name, key) in CHOICES {
                if settings.get(key, false) != (name == chosen) {
                    settings.set(key, &(name == chosen));
                }
            }
        };
        // If several are on, upstream keeps the last one in this order.
        let is_on = |name: &&str| CHOICES.iter().any(|(_, known, key)| known == name && self.settings.get(key, false));
        let state = ["shutdown", "reboot", "suspend", "hibernate", "exit"].into_iter().rfind(is_on).unwrap_or(NOTHING);
        choose(state);
        let action = SimpleAction::new_stateful(WHEN_DONE, Some(glib::VariantTy::STRING), &state.to_variant());
        action.connect_activate(move |action, choice| {
            let Some(choice) = choice else { return };
            action.set_state(choice);
            choose(choice.str().unwrap_or(NOTHING));
        });
        self.actions.add_action(&action);
    }

    /// The menu of the toolbar, which chooses between icons and text.
    fn add_toolbar_styles(self: &Rc<Self>) {
        let style = self.settings.get(TOOLBAR_STYLE, FOLLOWS_SYSTEM);
        let style = if (0..FOLLOWS_SYSTEM).contains(&style) { style } else { FOLLOWS_SYSTEM };
        self.style_buttons(style);
        let action = SimpleAction::new_stateful("toolbar-style", Some(glib::VariantTy::INT32), &style.to_variant());
        let weak = Rc::downgrade(self);
        action.connect_activate(move |action, style| {
            let (Some(inner), Some(style)) = (weak.upgrade(), style.and_then(|style| style.get::<i32>())) else {
                return;
            };
            action.set_state(&style.to_variant());
            inner.settings.set(TOOLBAR_STYLE, &style);
            inner.style_buttons(style);
        });
        self.actions.add_action(&action);
        let menu = Menu::new();
        for (style, title) in (0..).zip(TOOLBAR_STYLES) {
            menu.append(Some(&title.tr()), Some(&format!("win.toolbar-style({style})")));
        }
        let click = GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
        let toolbar = self.toolbar.downgrade();
        click.connect_pressed(move |_, _, x, y| {
            toolbar.upgrade().inspect(|toolbar| pop_up(&menu, toolbar, toolbar, x, y));
        });
        self.toolbar.add_controller(click);
    }

    /// An entry with a check mark that a setting remembers. Applies the saved state at once.
    fn toggle(self: &Rc<Self>, (name, key): (&str, &'static str), default: bool, apply: fn(&Self, bool)) {
        let is_on = self.settings.get(key, default);
        let action = SimpleAction::new_stateful(name, None, &is_on.to_variant());
        let weak = Rc::downgrade(self);
        action.connect_activate(move |action, _| {
            let Some(inner) = weak.upgrade() else { return };
            let is_on = !action.state().and_then(|state| state.get::<bool>()).unwrap_or(default);
            action.set_state(&is_on.to_variant());
            inner.settings.set(key, &is_on);
            apply(&inner, is_on);
        });
        self.actions.add_action(&action);
        apply(self, is_on);
    }

    fn style_buttons(&self, style: i32) {
        style_toolbar(&self.toolbar_buttons, style);
        style_toolbar(&self.lock_button, style);
    }

    fn enable(&self, name: &str, is_enabled: bool) {
        if let Some(action) = self.actions.lookup_action(name).and_downcast::<SimpleAction>() {
            action.set_enabled(is_enabled);
        }
    }

    pub fn send(&self, command: Command) {
        let is_empty = match &command {
            Command::Start(ids, _)
            | Command::Stop(ids)
            | Command::MoveInQueue(ids, _)
            | Command::Remove(ids, _)
            | Command::Edit(ids, _)
            | Command::Export(ids, _) => ids.is_empty(),
            Command::Add(names) | Command::RemoveCategories(names) => names.is_empty(),
            Command::RemoveTags(tags) => tags.is_empty(),
            _ => false,
        };
        if !is_empty {
            (self.on_command)(command);
        }
    }

    fn apply_text_filter(&self) {
        let index = usize::try_from(self.filter_column.selected()).unwrap_or(0);
        let column = FILTER_COLUMNS.get(index).copied().unwrap_or(FILTER_COLUMNS[0]);
        let is_regex = self.settings.get(USES_REGEX, false);
        self.list.set_text_filter(TextFilter::new(column, &self.filter_text.text(), is_regex));
    }
}

/// `style_toolbar` decides which of the icon and the text shows.
fn button(action: &str, icon: &str, text: &str, tooltip: &str) -> Button {
    let content = gtk4::Box::builder().spacing(4).halign(Align::Center).build();
    content.append(&Image::from_icon_name(&icons::name(icon)));
    content.append(&Label::new(Some(text)));
    Button::builder().action_name(action).child(&content).tooltip_text(tooltip).has_frame(false).build()
}

/// `plugins` holds those that the user can run.
fn menu_bar(plugins: &Menu, lock: &Menu) -> Menu {
    let menu = |sections: &[&[(&str, &str, &str)]]| {
        let menu = Menu::new();
        for entries in sections {
            let section = Menu::new();
            for (label, action, icon) in *entries {
                let item = menus::entry(label, &format!("win.{action}"), icon);
                // Of pausing and resuming, only the one that is possible shows.
                item.set_attribute_value("hidden-when", Some(&"action-disabled".to_variant()));
                section.append_item(&item);
            }
            menu.append_section(None, &section);
        }
        menu
    };
    let bar = Menu::new();
    let file = menu(&[
        &[
            (&tr("MainWindow", "&Add Torrent File..."), "open", "list-add"),
            (&tr("MainWindow", "Add Torrent &Link..."), "open-links", "insert-link"),
        ],
        &[(&tr("MainWindow", "E&xit"), "quit", "application-exit")],
    ]);
    bar.append_submenu(Some(&tr("MainWindow", "&File")), &file);
    let edit = menu(&[
        &[
            (&tr("MainWindow", "Sta&rt"), "start", "torrent-start"),
            (&tr("MainWindow", "Sto&p"), "stop", "torrent-stop"),
        ],
        &[
            (&tr("MainWindow", "&Remove"), "remove", "list-remove"),
            (&tr("MainWindow", "Top of Queue"), "queue-top", "go-top"),
            (&tr("MainWindow", "Move Up Queue"), "queue-up", "go-up"),
            (&tr("MainWindow", "Move Down Queue"), "queue-down", "go-down"),
            (&tr("MainWindow", "Bottom of Queue"), "queue-bottom", "go-bottom"),
        ],
        &[
            (&tr("MainWindow", "Pau&se Session"), "pause-session", "pause-session"),
            (&tr("MainWindow", "R&esume Session"), "resume-session", "torrent-start"),
        ],
    ]);
    bar.append_submenu(Some(&tr("MainWindow", "&Edit")), &edit);
    let view = menu(&[&[
        (&tr("MainWindow", "&Top Toolbar"), TOOLBAR.0, ""),
        (&tr("MainWindow", "Status &Bar"), STATUS_BAR.0, ""),
        (&tr("MainWindow", "Filters Sidebar"), SIDEBAR.0, ""),
        (&tr("MainWindow", "S&peed in Title Bar"), SPEED_IN_TITLE.0, ""),
    ]]);
    let (log, kinds) = (menu(&[&[(&tr("MainWindow", "Show"), LOG.0, "")]]), Menu::new());
    for (title, name, _) in KINDS {
        kinds.append(Some(&title.tr()), Some(&format!("win.{name}")));
    }
    log.append_section(None, &kinds);
    let tabs =
        menu(&[&[(&tr("MainWindow", "Search &Engine"), SEARCH.0, ""), (&tr("MainWindow", "&RSS Reader"), RSS.0, "")]]);
    append_submenu(&tabs, &tr("MainWindow", "&Log"), "help-contents", &log);
    view.append_section(None, &tabs);
    view.append_section(None, &menu(&[&[(&tr("MainWindow", "&Statistics"), "statistics", "view-statistics")]]));
    view.append_section(None, lock);
    bar.append_submenu(Some(&tr("MainWindow", "&View")), &view);
    let (tools, when_done) = (Menu::new(), Menu::new());
    for (title, choice) in [(phrase("MainWindow", "&Do nothing", ""), NOTHING)]
        .into_iter()
        .chain(CHOICES.map(|(title, name, _)| (title, name)))
    {
        when_done.append(Some(&title.tr()), Some(&format!("win.{WHEN_DONE}::{choice}")));
    }
    let done = Menu::new();
    append_submenu(&done, &tr("MainWindow", "On Downloads &Done"), "task-complete", &when_done);
    tools.append_section(
        None,
        &menu(&[&[(&tr("MainWindow", "Torrent &Creator"), "create-torrent", "torrent-creator")]]),
    );
    tools.append_section(
        None,
        &menu(&[&[
            (&tr("MainWindow", "Manage Cookies..."), "cookies", "browser-cookies"),
            (&tr("MainWindow", "Preferences"), "options", "configure"),
        ]]),
    );
    tools.append_section(None, &done);
    bar.append_submenu(Some(&tr("MainWindow", "&Tools")), &tools);
    let lua = menu(&[&[(&tr("MainWindow", "Manage Plugins..."), "plugins", "plugins")]]);
    lua.append_section(None, plugins);
    bar.append_submenu(Some(&tr("MainWindow", "&Plugins")), &lua);
    // The money goes to the authors of upstream, which the name of this program would hide.
    let donate = format!("{} (qBittorrent)", tr("MainWindow", "Do&nate!"));
    let help = menu(&[
        &[(&tr("MainWindow", "&Documentation"), "documentation", "help-contents")],
        &[(&donate, "donate", "wallet-open"), (&tr("MainWindow", "&About"), "about", "help-about")],
    ]);
    bar.append_submenu(Some(&tr("MainWindow", "&Help")), &help);
    bar
}

const TOOLBAR_STYLE: &str = "Toolbar/textPosition";
/// The settings hold the place in this list, which is that of `Qt::ToolButtonStyle`.
const TOOLBAR_STYLES: [Phrase; 5] = [
    phrase("MainWindow", "Icons Only", ""),
    phrase("MainWindow", "Text Only", ""),
    phrase("MainWindow", "Text Alongside Icons", ""),
    phrase("MainWindow", "Text Under Icons", ""),
    phrase("MainWindow", "Follow System Style", ""),
];
/// GTK has no such style, so this shows icons only.
const FOLLOWS_SYSTEM: i32 = 4;

fn style_toolbar(toolbar: &gtk4::Box, style: i32) {
    let children = |parent: &Widget| std::iter::successors(parent.first_child(), Widget::next_sibling);
    for child in children(toolbar.upcast_ref()) {
        if let Some(button) = child.downcast_ref::<Button>() {
            let Some(content) = button.child().and_downcast::<gtk4::Box>() else { continue };
            content.set_orientation(if style == 3 { Orientation::Vertical } else { Orientation::Horizontal });
            content.first_child().inspect(|icon| icon.set_visible(style != 1));
            content.last_child().inspect(|text| text.set_visible((1..=3).contains(&style)));
        } else if let Some(group) = child.downcast_ref::<gtk4::Box>() {
            style_toolbar(group, style);
        }
    }
}

const WHEN_DONE: &str = "when-done";
const NOTHING: &str = "nothing";

const SHORTCUTS: &[(&str, &str)] = &[
    ("<Control>n", "win.create-torrent"),
    ("<Control>o", "win.open"),
    ("<Control><Shift>o", "win.open-links"),
    ("<Control>q", "win.quit"),
    ("<Control>s", "win.start"),
    ("<Control>p", "win.stop"),
    ("<Control><Shift>p", "win.pause-session"),
    ("<Control><Shift>s", "win.resume-session"),
    ("<Control><Shift>plus", "win.queue-top"),
    ("<Control>plus", "win.queue-up"),
    ("<Control>minus", "win.queue-down"),
    ("<Control><Shift>minus", "win.queue-bottom"),
    ("<Control>f|<Control>e", "win.find"),
    ("<Alt>o", "win.options"),
    ("<Control>i", "win.statistics"),
    ("<Control>l", "win.lock"),
    ("F1", "win.documentation"),
    ("<Alt>1", "win.show-transfers"),
    ("<Alt>2", "win.show-search"),
    ("<Alt>3", "win.show-rss"),
    ("<Alt>4", "win.show-log"),
];
const LIST_SHORTCUTS: &[(&str, &str)] = &[
    ("Delete", "win.remove"),
    ("<Shift>Delete", "win.remove-with-content"),
    ("F2", "torrent.rename"),
    ("<Control>r", "torrent.recheck"),
    ("<Control>m", "win.force-start"),
];

pub fn shortcuts(keys: &[(&str, &str)], scope: ShortcutScope) -> ShortcutController {
    let controller = ShortcutController::new();
    controller.set_scope(scope);
    for (keys, action) in keys {
        let trigger = ShortcutTrigger::parse_string(keys);
        controller.add_shortcut(Shortcut::new(trigger, Some(NamedAction::new(action))));
    }
    controller
}

/// `Utils::Misc::isTorrentLink`
fn is_torrent(source: &str) -> bool {
    let source = source.to_ascii_lowercase();
    source.starts_with("magnet:") || source.ends_with(".torrent") || Downloader::supports(&source)
}

/// `instance` is what the user calls this instance of the program, or empty.
fn title(status: &SessionStatus, shows_speed: bool, instance: &str) -> String {
    let speed = |rate: i64| friendly_speed(rate.try_into().ok());
    let name = if instance.is_empty() { TITLE.to_owned() } else { format!("{TITLE} \u{2014} {instance}") };
    if status.is_paused {
        fill(&tr_as("MainWindow", "[PAUSED] %1", "%1 is the rest of the window title"), &[&name])
    } else if shows_speed {
        let (download, upload) = (speed(status.payload_download_rate), speed(status.payload_upload_rate));
        let text =
            tr_as("MainWindow", "[D: %1, U: %2] %3", "D = Download; U = Upload; %3 is the rest of the window title");
        fill(&text, &[&download, &upload, &name])
    } else {
        name
    }
}

#[cfg(test)]
mod tests {
    use mr_core::SessionStatus;

    use super::{TITLE, title};

    #[test]
    fn titles() {
        let mut status = SessionStatus { payload_download_rate: 2048, ..SessionStatus::default() };
        assert_eq!(title(&status, false, ""), TITLE);
        assert_eq!(title(&status, false, "home"), format!("{TITLE} \u{2014} home"));
        let with_speed = title(&status, true, "").replace('\u{a0}', " ");
        assert_eq!(with_speed, format!("[D: 2.0 KiB/s, U: 0 B/s] {TITLE}"));
        status.is_paused = true;
        assert_eq!(title(&status, true, "home"), format!("[PAUSED] {TITLE} \u{2014} home"));
    }
}
