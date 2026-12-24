//! The window with the menus, the toolbar and the list of torrents. Ported from upstream's `mainwindow.cpp`.

use std::rc::Rc;
use std::sync::Arc;

use gtk4::gio::{Menu, MenuItem, SimpleAction, SimpleActionGroup};
use gtk4::glib::Propagation;
use gtk4::prelude::*;
use gtk4::{
    Button, DropDown, Entry, Image, Label, NamedAction, Orientation, Paned, PopoverMenuBar, Separator, Shortcut,
    ShortcutController, ShortcutScope, ShortcutTrigger, Window,
};
use mr_config::SettingsStore;
use mr_core::{OperatingMode, QueueStep, SessionStatus, SessionView, TorrentId};
use mr_net::friendly_unit;

use crate::{FILTER_COLUMNS, Sidebar, StatusBar, TextFilter, TransferList, icons};

const TITLE: &str = concat!("Millrace ", env!("CARGO_PKG_VERSION"));
const SIDEBAR_WIDTH: &str = "GUI/MainWindow/FiltersSidebarWidth";
const USES_REGEX: &str = "TransferList/UseRegexAsFilteringPattern";
const TOOLBAR: (&str, &str) = ("toolbar", "Preferences/General/ToolbarDisplayed");
const STATUS_BAR: (&str, &str) = ("status-bar", "Preferences/General/StatusbarDisplayed");
const SIDEBAR: (&str, &str) = ("sidebar", "GUI/MainWindow/FiltersSidebarVisible");
const SPEED_IN_TITLE: (&str, &str) = ("speed-in-title", "Preferences/General/SpeedInTitleBar");

/// What the user asks of the session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Start(Vec<TorrentId>, OperatingMode),
    Stop(Vec<TorrentId>),
    MoveInQueue(Vec<TorrentId>, QueueStep),
    PauseSession,
    ResumeSession,
    UseAlternativeLimits(bool),
    Quit,
}

pub struct MainWindow {
    pub window: Window,
    inner: Rc<Inner>,
}

struct Inner {
    window: Window,
    settings: Arc<SettingsStore>,
    list: Rc<TransferList>,
    sidebar: Sidebar,
    status_bar: StatusBar,
    toolbar: gtk4::Box,
    /// The parts of the toolbar that only make sense with a queue.
    queue_buttons: gtk4::Box,
    filter_text: Entry,
    filter_column: DropDown,
    actions: SimpleActionGroup,
    on_command: Rc<dyn Fn(Command)>,
}

impl MainWindow {
    pub fn new(settings: Arc<SettingsStore>, on_command: impl Fn(Command) + 'static) -> Self {
        let on_command: Rc<dyn Fn(Command)> = Rc::new(on_command);
        let list = Rc::new(TransferList::new());
        let filtered = Rc::clone(&list);
        let sidebar = Sidebar::new(Arc::clone(&settings), move |filter| filtered.set_filter(filter.clone()));
        list.set_filter(sidebar.filter());
        let send = Rc::clone(&on_command);
        let status_bar =
            StatusBar::new(Arc::clone(&settings), move |enabled| send(Command::UseAlternativeLimits(enabled)));

        let queue_buttons = gtk4::Box::new(Orientation::Horizontal, 0);
        queue_buttons.append(&Separator::new(Orientation::Vertical));
        for (action, icon, tooltip) in [
            ("win.queue-top", "go-top", "Move to the top of the queue"),
            ("win.queue-up", "go-up", "Move up in the queue"),
            ("win.queue-down", "go-down", "Move down in the queue"),
            ("win.queue-bottom", "go-bottom", "Move to the bottom of the queue"),
        ] {
            queue_buttons.append(&button(action, icon, tooltip));
        }
        let toolbar = gtk4::Box::new(Orientation::Horizontal, 0);
        toolbar.append(&button("win.start", "torrent-start", "Start"));
        toolbar.append(&button("win.stop", "torrent-stop", "Stop"));
        toolbar.append(&queue_buttons);
        toolbar.append(&gtk4::Box::builder().hexpand(true).build());
        let regex_menu = Menu::new();
        regex_menu.append(Some("Use regular expressions"), Some("win.regex"));
        let filter_text =
            Entry::builder().placeholder_text("Filter torrents...").width_chars(24).extra_menu(&regex_menu).build();
        let filter_column = DropDown::from_strings(&FILTER_COLUMNS.map(|column| column.title()));
        toolbar.append(&filter_text);
        toolbar.append(&Label::builder().label("Filter by:").margin_start(6).margin_end(6).build());
        toolbar.append(&filter_column);

        let content = Paned::builder()
            .start_child(&sidebar.widget)
            .end_child(&list.widget)
            .resize_start_child(false)
            .position(settings.get(SIDEBAR_WIDTH, 120))
            .vexpand(true)
            .build();
        let column = gtk4::Box::new(Orientation::Vertical, 0);
        column.append(&PopoverMenuBar::from_model(Some(&menus())));
        column.append(&toolbar);
        column.append(&content);
        column.append(&status_bar.widget);
        let window = Window::builder().title(TITLE).default_width(1100).default_height(700).child(&column).build();

        let widths = Arc::clone(&settings);
        content.connect_position_notify(move |content| widths.set(SIDEBAR_WIDTH, &content.position()));

        let actions = SimpleActionGroup::new();
        window.insert_action_group("win", Some(&actions));
        let inner = Rc::new(Inner {
            window: window.clone(),
            settings,
            list,
            sidebar,
            status_bar,
            toolbar,
            queue_buttons,
            filter_text,
            filter_column,
            actions,
            on_command,
        });
        inner.add_actions();
        window.add_controller(shortcuts());
        let weak = Rc::downgrade(&inner);
        window.connect_close_request(move |_| {
            weak.upgrade().inspect(|inner| inner.send(Command::Quit));
            // The window goes when the session has ended.
            Propagation::Stop
        });
        Self { window, inner }
    }

    /// Takes over a new view of the session, and settings that changed.
    pub fn update(&self, view: &SessionView) {
        let inner = &self.inner;
        inner.list.update(view);
        inner.sidebar.update(view);
        inner.status_bar.update(&view.status);
        inner.queue_buttons.set_visible(view.status.is_queueing);
        for action in ["queue-top", "queue-up", "queue-down", "queue-bottom"] {
            inner.enable(action, view.status.is_queueing);
        }
        inner.enable("pause-session", !view.status.is_paused);
        inner.enable("resume-session", view.status.is_paused);
        let shows_speed = inner.settings.get(SPEED_IN_TITLE.1, false);
        inner.window.set_title(Some(&title(&view.status, shows_speed)));
    }

    pub fn list(&self) -> &TransferList {
        &self.inner.list
    }
}

impl Inner {
    fn add_actions(self: &Rc<Self>) {
        self.on("start", |inner| inner.send(Command::Start(inner.list.selected(), OperatingMode::AutoManaged)));
        self.on("stop", |inner| inner.send(Command::Stop(inner.list.selected())));
        self.on("queue-top", |inner| inner.send(Command::MoveInQueue(inner.list.selected(), QueueStep::Top)));
        self.on("queue-up", |inner| inner.send(Command::MoveInQueue(inner.list.selected(), QueueStep::Up)));
        self.on("queue-down", |inner| inner.send(Command::MoveInQueue(inner.list.selected(), QueueStep::Down)));
        self.on("queue-bottom", |inner| inner.send(Command::MoveInQueue(inner.list.selected(), QueueStep::Bottom)));
        self.on("pause-session", |inner| inner.send(Command::PauseSession));
        self.on("resume-session", |inner| inner.send(Command::ResumeSession));
        self.on("quit", |inner| inner.send(Command::Quit));
        self.on("find", |inner| {
            inner.filter_text.grab_focus();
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

        let weak = Rc::downgrade(self);
        self.filter_text.connect_changed(move |_| {
            weak.upgrade().inspect(|inner| inner.apply_text_filter());
        });
        let weak = Rc::downgrade(self);
        self.filter_column.connect_selected_notify(move |_| {
            weak.upgrade().inspect(|inner| inner.apply_text_filter());
        });
    }

    fn on(self: &Rc<Self>, name: &str, run: fn(&Self)) {
        let action = SimpleAction::new(name, None);
        let weak = Rc::downgrade(self);
        action.connect_activate(move |_, _| {
            weak.upgrade().inspect(|inner| run(inner));
        });
        self.actions.add_action(&action);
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

    fn enable(&self, name: &str, is_enabled: bool) {
        if let Some(action) = self.actions.lookup_action(name).and_downcast::<SimpleAction>() {
            action.set_enabled(is_enabled);
        }
    }

    fn send(&self, command: Command) {
        let is_empty = match &command {
            Command::Start(ids, _) | Command::Stop(ids) | Command::MoveInQueue(ids, _) => ids.is_empty(),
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

fn button(action: &str, icon: &str, tooltip: &str) -> Button {
    Button::builder()
        .action_name(action)
        .child(&Image::from_icon_name(&icons::name(icon)))
        .tooltip_text(tooltip)
        .has_frame(false)
        .build()
}

fn menus() -> Menu {
    let menu = |sections: &[&[(&str, &str)]]| {
        let menu = Menu::new();
        for entries in sections {
            let section = Menu::new();
            for (label, action) in *entries {
                let item = MenuItem::new(Some(label), Some(&format!("win.{action}")));
                // Of pausing and resuming, only the one that is possible shows.
                item.set_attribute_value("hidden-when", Some(&"action-disabled".to_variant()));
                section.append_item(&item);
            }
            menu.append_section(None, &section);
        }
        menu
    };
    let bar = Menu::new();
    bar.append_submenu(Some("_File"), &menu(&[&[("E_xit", "quit")]]));
    let edit = menu(&[
        &[("Sta_rt", "start"), ("Sto_p", "stop")],
        &[
            ("Top of Queue", "queue-top"),
            ("Move Up Queue", "queue-up"),
            ("Move Down Queue", "queue-down"),
            ("Bottom of Queue", "queue-bottom"),
        ],
        &[("Pau_se Session", "pause-session"), ("R_esume Session", "resume-session")],
    ]);
    bar.append_submenu(Some("_Edit"), &edit);
    let view = menu(&[&[
        ("_Top Toolbar", TOOLBAR.0),
        ("Status _Bar", STATUS_BAR.0),
        ("Filters Sidebar", SIDEBAR.0),
        ("S_peed in Title Bar", SPEED_IN_TITLE.0),
    ]]);
    bar.append_submenu(Some("_View"), &view);
    bar
}

fn shortcuts() -> ShortcutController {
    let controller = ShortcutController::new();
    controller.set_scope(ShortcutScope::Global);
    for (keys, action) in [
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
    ] {
        let trigger = ShortcutTrigger::parse_string(keys);
        controller.add_shortcut(Shortcut::new(trigger, Some(NamedAction::new(action))));
    }
    controller
}

fn title(status: &SessionStatus, shows_speed: bool) -> String {
    let speed = |rate: i64| format!("{}/s", friendly_unit(rate.try_into().ok()));
    if status.is_paused {
        format!("[PAUSED] {TITLE}")
    } else if shows_speed {
        let (download, upload) = (speed(status.payload_download_rate), speed(status.payload_upload_rate));
        format!("[D: {download}, U: {upload}] {TITLE}")
    } else {
        TITLE.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use mr_core::SessionStatus;

    use super::{TITLE, title};

    #[test]
    fn titles() {
        let mut status = SessionStatus { payload_download_rate: 2048, ..SessionStatus::default() };
        assert_eq!(title(&status, false), TITLE);
        let with_speed = title(&status, true).replace('\u{a0}', " ");
        assert_eq!(with_speed, format!("[D: 2.0 KiB/s, U: 0 B/s] {TITLE}"));
        status.is_paused = true;
        assert_eq!(title(&status, true), format!("[PAUSED] {TITLE}"));
    }
}
