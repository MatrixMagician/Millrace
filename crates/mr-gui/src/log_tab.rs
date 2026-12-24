//! The tab with the program's messages and the banned peers. Ported from upstream's `executionlogwidget.cpp`.

use std::cell::{Cell, Ref};
use std::rc::Rc;

use gtk4::gio::{ListStore, Menu, SimpleAction, SimpleActionGroup};
use gtk4::glib::{self, BoxedAnyObject};
use gtk4::prelude::*;
use gtk4::{
    CustomFilter, FilterChange, FilterListModel, GestureClick, Label, ListItem, ListScrollFlags, ListView,
    MultiSelection, Notebook, PositionType, ScrolledWindow, ShortcutScope, SignalListItemFactory, gdk,
};
use mr_core::{Log, LogKind, LogMessage, LoggedPeer};

use crate::columns::date;
use crate::context_menu::pop_up;
use crate::icons::titled;
use crate::main_window::shortcuts;

/// As many as the log itself keeps.
const MOST_LINES: u32 = 20_000;
const SEPARATOR: &str = " - ";

struct Line {
    unix_seconds: u64,
    text: String,
    kind: LogKind,
    /// The class in the style sheet that colors the text.
    class: &'static str,
}

impl Line {
    fn time(&self) -> String {
        date(self.unix_seconds.try_into().unwrap_or(0))
    }
}

impl From<LogMessage> for Line {
    fn from(message: LogMessage) -> Self {
        let class = match message.kind {
            LogKind::Normal => "normal",
            LogKind::Info => "info",
            LogKind::Warning => "warning",
            LogKind::Critical => "critical",
        };
        Self { unix_seconds: message.unix_seconds, text: message.text, kind: message.kind, class }
    }
}

impl From<LoggedPeer> for Line {
    fn from(peer: LoggedPeer) -> Self {
        let text = if peer.blocked {
            format!("{} was blocked. Reason: {}.", peer.address, peer.reason)
        } else {
            format!("{} was banned", peer.address)
        };
        Self { unix_seconds: peer.unix_seconds, text, kind: LogKind::Normal, class: "critical" }
    }
}

pub struct LogTab {
    pub widget: Notebook,
    messages: Rc<Lines>,
    peers: Rc<Lines>,
    last_message: Cell<Option<u64>>,
    last_peer: Cell<Option<u64>>,
    kinds: Rc<Cell<i32>>,
    filter: CustomFilter,
}

impl LogTab {
    /// `kinds` has the bits of the kinds to show.
    pub fn new(kinds: i32) -> Self {
        let kinds = Rc::new(Cell::new(kinds));
        let shown = Rc::clone(&kinds);
        let filter = CustomFilter::new(move |object| shown.get() & line(object).kind as i32 != 0);
        let messages = Lines::new(Some(filter.clone()));
        let peers = Lines::new(None);
        let widget = Notebook::builder().tab_pos(PositionType::Right).build();
        widget.append_page(&messages.widget, Some(&titled("help-contents", "General").0));
        widget.append_page(&peers.widget, Some(&titled("ip-blocked", "Blocked IPs").0));
        Self { widget, messages, peers, last_message: Cell::default(), last_peer: Cell::default(), kinds, filter }
    }

    pub fn set_kinds(&self, kinds: i32) {
        self.kinds.set(kinds);
        self.filter.changed(FilterChange::Different);
    }

    /// Adds what is new in the log.
    pub fn update(&self, log: &Log) {
        let messages = log.since(self.last_message.get());
        if let Some(last) = messages.last() {
            self.last_message.set(Some(last.id));
            self.messages.add(messages.into_iter().map(Line::from));
        }
        let peers = log.peers_since(self.last_peer.get());
        if let Some(last) = peers.last() {
            self.last_peer.set(Some(last.id));
            self.peers.add(peers.into_iter().map(Line::from));
        }
    }
}

fn line(object: &glib::Object) -> Ref<'_, Line> {
    object.downcast_ref::<BoxedAnyObject>().expect("every line is boxed").borrow()
}

/// A list with the newest line at the top.
struct Lines {
    widget: ScrolledWindow,
    list: ListView,
    store: ListStore,
}

impl Lines {
    fn new(filter: Option<CustomFilter>) -> Rc<Self> {
        let store = ListStore::new::<BoxedAnyObject>();
        let model = MultiSelection::new(Some(FilterListModel::new(Some(store.clone()), filter)));
        let list = ListView::new(Some(model), Some(factory()));
        list.add_css_class("log");
        list.connect_map(|list| {
            let text = list.color();
            if text.red() + text.green() + text.blue() < 1.5 {
                list.remove_css_class("dark");
            } else {
                list.add_css_class("dark");
            }
        });
        let widget = ScrolledWindow::builder().child(&list).hexpand(true).vexpand(true).build();
        let lines = Rc::new(Self { widget, list, store });

        let actions = SimpleActionGroup::new();
        for (name, run) in [("copy", Self::copy as fn(&Self)), ("clear", |lines| lines.store.remove_all())] {
            let (action, weak) = (SimpleAction::new(name, None), Rc::downgrade(&lines));
            action.connect_activate(move |_, _| {
                weak.upgrade().inspect(|lines| run(lines));
            });
            actions.add_action(&action);
        }
        lines.widget.insert_action_group("log", Some(&actions));
        lines.list.add_controller(shortcuts(&[("<Control>c", "log.copy")], ShortcutScope::Local));
        let click = GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
        let weak = Rc::downgrade(&lines);
        click.connect_pressed(move |_, _, x, y| {
            weak.upgrade().inspect(|lines| pop_up(&lines.menu(), &lines.widget, &lines.list, x, y));
        });
        lines.list.add_controller(click);
        lines
    }

    /// Takes the oldest line first.
    fn add(&self, lines: impl DoubleEndedIterator<Item = Line>) {
        let scroll = self.widget.vadjustment();
        let is_at_top = scroll.value() <= scroll.lower();
        self.store.splice(0, 0, &lines.rev().map(BoxedAnyObject::new).collect::<Vec<_>>());
        let count = self.store.n_items();
        if count > MOST_LINES {
            self.store.splice(MOST_LINES, count - MOST_LINES, &[] as &[BoxedAnyObject]);
        }
        // GTK would keep the line that was at the top in its place, and hide the new ones above it.
        if is_at_top && self.list.model().is_some_and(|model| model.n_items() > 0) {
            self.list.scroll_to(0, ListScrollFlags::NONE, None);
        }
    }

    fn copy(&self) {
        let Some(model) = self.list.model() else { return };
        let selection = model.selection();
        let count = u32::try_from(selection.size()).unwrap_or(u32::MAX);
        let rows = (0..count).filter_map(|index| model.item(selection.nth(index)));
        let texts: Vec<_> = rows.map(|row| (line(&row).time(), line(&row).text.clone())).collect();
        if !texts.is_empty() {
            let lines: Vec<_> = texts.iter().map(|(time, text)| format!("{time}{SEPARATOR}{text}")).collect();
            self.widget.clipboard().set_text(&lines.join("\n"));
        }
    }

    fn menu(&self) -> Menu {
        let menu = Menu::new();
        if self.list.model().is_some_and(|model| !model.selection().is_empty()) {
            menu.append(Some("Copy"), Some("log.copy"));
        }
        menu.append(Some("Clear"), Some("log.clear"));
        menu
    }
}

fn factory() -> SignalListItemFactory {
    let factory = SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        let item = item.downcast_ref::<ListItem>().expect("a row of a list");
        let row = gtk4::Box::default();
        let time = Label::builder().css_classes(["time"]).build();
        row.append(&time);
        row.append(&Label::new(Some(SEPARATOR)));
        row.append(&Label::new(None));
        // The menu, which opens after this, is about the line that was clicked.
        let click = GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
        let clicked = item.downgrade();
        click.connect_pressed(move |click, _, _, _| {
            let list = click.widget().and_then(|row| row.ancestor(ListView::static_type())).and_downcast::<ListView>();
            let (Some(item), Some(model)) = (clicked.upgrade(), list.and_then(|list| list.model())) else { return };
            if !item.is_selected() {
                model.select_item(item.position(), true);
            }
        });
        row.add_controller(click);
        item.set_child(Some(&row));
    });
    factory.connect_bind(|_, item| {
        let item = item.downcast_ref::<ListItem>().expect("a row of a list");
        let (Some(object), Some(row)) = (item.item(), item.child()) else { return };
        let line = line(&object);
        if let Some(time) = row.first_child().and_downcast::<Label>() {
            time.set_text(&line.time());
        }
        if let Some(text) = row.last_child().and_downcast::<Label>() {
            text.set_text(&line.text);
            text.set_css_classes(&[line.class]);
        }
    });
    factory
}
