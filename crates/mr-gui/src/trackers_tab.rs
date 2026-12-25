//! The trackers of a torrent. Ported from upstream's `trackerlistwidget.cpp` and `trackersadditiondialog.cpp`.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use gtk4::gio::Menu;
use gtk4::prelude::*;
use gtk4::{
    AlertDialog, Align, Button, Entry, Image, Label, Orientation, ScrolledWindow, SortType, TextBuffer, TextView,
    Window, glib,
};
use mr_config::SettingsStore;
use mr_core::{TorrentView, TrackerStatus, parse_trackers};
use mr_engine::TrackerSpec;
use mr_net::Url;

use crate::dialogs::{add_buttons, ask_for_text, new_dialog};
use crate::icons;
use crate::main_window::Command;
use crate::menus::append;
use crate::properties::Question;
use crate::row_table::RowTable;
use crate::saved_size::keep_size;
use crate::texts::{fill, tr};
use crate::torrent_actions::Edit;
use crate::tracker_rows::{Column, DHT, Kind, TrackerRow, rows};

const LIST_URL: &str = "AddTrackersDialog/TrackersListURL";

pub struct TrackersTab {
    pub widget: gtk4::Box,
    pub table: RowTable<TrackerRow>,
    settings: Arc<SettingsStore>,
    torrent: RefCell<Option<Arc<TorrentView>>>,
    /// The seeds and the other peers from DHT, PeX and LSD, once the engine has told.
    sources: Cell<Option<[(usize, usize); 3]>>,
    /// The dialog that waits for a list of trackers from the network.
    waiting: RefCell<Option<ListDownload>>,
    send: Rc<dyn Fn(Command)>,
}

struct ListDownload {
    window: glib::WeakRef<Window>,
    button: Button,
    text: TextBuffer,
}

impl TrackersTab {
    pub fn new(settings: Arc<SettingsStore>, send: Rc<dyn Fn(Command)>) -> Rc<Self> {
        let table = RowTable::new(Some((&settings, "TrackerList", Column::Url, SortType::Ascending)));
        let widget = gtk4::Box::new(Orientation::Horizontal, 3);
        widget.append(&table.widget);
        let buttons = gtk4::Box::builder().orientation(Orientation::Vertical).valign(Align::Center).spacing(3).build();
        widget.append(&buttons);
        let tab = Rc::new(Self {
            widget,
            table,
            settings,
            torrent: RefCell::default(),
            sources: Cell::default(),
            waiting: RefCell::default(),
            send,
        });
        for (icon, change) in [("go-up", u8::saturating_sub as fn(u8, u8) -> u8), ("go-down", u8::saturating_add)] {
            let button = Button::builder().child(&Image::from_icon_name(&icons::name(icon))).build();
            let weak = Rc::downgrade(&tab);
            button.connect_clicked(move |_| {
                weak.upgrade().inspect(|tab| tab.change_tiers(change));
            });
            buttons.append(&button);
        }
        tab.on("add", Self::add);
        tab.on("edit", Self::edit);
        tab.on("remove", |tab| tab.change(Edit::RemoveTrackers(tab.selected())));
        tab.on("copy", |tab| {
            let urls = tab.selected();
            if !urls.is_empty() {
                tab.widget.clipboard().set_text(&urls.join("\n"));
            }
        });
        tab.on("reannounce", |tab| {
            let dht = !tab.table.selected(|row| (row.kind == DHT).then_some(())).is_empty();
            tab.change(Edit::Announce { urls: tab.selected(), dht });
        });
        tab.on("reannounce-all", |tab| tab.change(Edit::Reannounce));
        tab.table.add_keys(&[("F2", "table.edit"), ("Delete", "table.remove"), ("<Control>c", "table.copy")]);
        let weak = Rc::downgrade(&tab);
        tab.table.on_activate(move || {
            weak.upgrade().as_ref().inspect(|tab| tab.edit());
        });
        let weak = Rc::downgrade(&tab);
        tab.table.set_menu(move || weak.upgrade().map(|tab| tab.menu()).unwrap_or_default());
        tab
    }

    fn on(self: &Rc<Self>, name: &str, run: fn(&Rc<Self>)) {
        let weak = Rc::downgrade(self);
        self.table.on(name, move || {
            weak.upgrade().as_ref().inspect(|tab| run(tab));
        });
    }

    pub fn show(&self, torrent: Option<&Arc<TorrentView>>) {
        let shown = self.torrent.borrow().as_ref().map(|torrent| torrent.id);
        if shown != torrent.map(|torrent| torrent.id) {
            self.table.clear();
            self.sources.set(None);
        }
        *self.torrent.borrow_mut() = torrent.cloned();
        self.refresh();
    }

    pub fn set_sources(&self, sources: [(usize, usize); 3]) {
        self.sources.set(Some(sources));
        self.refresh();
    }

    fn refresh(&self) {
        let Some(torrent) = self.torrent.borrow().clone() else { return };
        let is_enabled = |name| self.settings.get(&format!("BitTorrent/Session/{name}"), true);
        let is_enabled = [is_enabled("DHTEnabled"), is_enabled("PeXEnabled"), is_enabled("LSDEnabled")];
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs());
        let now = i64::try_from(now).unwrap_or(i64::MAX);
        self.table.update(rows(&torrent, now, self.sources.get(), is_enabled));
    }

    /// The URLs, without DHT, PeX, LSD and our addresses.
    fn selected(&self) -> Vec<String> {
        self.table.selected(|row| matches!(row.kind, Kind::Tracker(_)).then(|| row.name.clone()))
    }

    fn change(&self, edit: Edit) {
        let is_empty = match &edit {
            Edit::RemoveTrackers(urls) => urls.is_empty(),
            Edit::Announce { urls, dht } => urls.is_empty() && !dht,
            _ => false,
        };
        if let Some(torrent) = self.torrent.borrow().as_ref().filter(|_| !is_empty) {
            (self.send)(Command::Edit(vec![torrent.id], edit));
        }
    }

    fn change_tiers(&self, change: fn(u8, u8) -> u8) {
        let urls = self.selected();
        let trackers = self.torrent.borrow().as_ref().map(|torrent| Arc::clone(&torrent.trackers));
        let Some(trackers) = trackers.filter(|_| !urls.is_empty()) else { return };
        let trackers = trackers.iter().map(|tracker| {
            let tier = if urls.contains(&tracker.url) { change(tracker.tier, 1) } else { tracker.tier };
            TrackerSpec { url: tracker.url.clone(), tier }
        });
        self.change(Edit::Trackers(trackers.collect()));
    }

    fn edit(self: &Rc<Self>) {
        let (Some(old), Some(window)) = (self.selected().pop(), self.window()) else { return };
        let Some(id) = self.torrent.borrow().as_ref().map(|torrent| torrent.id) else { return };
        let weak = Rc::downgrade(self);
        let texts = (tr("TrackerListWidget", "Tracker editing"), tr("TrackerListWidget", "Tracker URL:"));
        ask_for_text(&window, (&texts.0, &texts.1), &old.clone(), -1, move |window, new| {
            let Some(tab) = weak.upgrade() else { return true };
            let torrent = tab.torrent.borrow().clone();
            let Some(torrent) = torrent.filter(|torrent| torrent.id == id) else { return true };
            match with_new_url(&torrent.trackers, &old, new.trim()) {
                Ok(trackers) => {
                    trackers.into_iter().for_each(|trackers| tab.change(Edit::Trackers(trackers)));
                    true
                }
                Err(problem) => {
                    warn(window, &tr("TrackerListWidget", "Tracker editing failed"), &problem);
                    false
                }
            }
        });
    }

    fn window(&self) -> Option<Window> {
        self.widget.root().and_downcast()
    }

    fn menu(&self) -> Menu {
        let is_stopped = self.torrent.borrow().as_ref().is_none_or(|torrent| torrent.is_stopped);
        let (menu, first, all) = (Menu::new(), Menu::new(), Menu::new());
        append(&first, &tr("TrackerListWidget", "Add trackers..."), "table.add", "list-add");
        if !self.selected().is_empty() {
            append(&first, &tr("TrackerListWidget", "Edit tracker URL..."), "table.edit", "edit-rename");
            append(&first, &tr("TrackerListWidget", "Remove tracker"), "table.remove", "edit-clear");
            append(&first, &tr("TrackerListWidget", "Copy tracker URL"), "table.copy", "edit-copy");
            if !is_stopped {
                append(
                    &first,
                    &tr("TrackerListWidget", "Force reannounce to selected trackers"),
                    "table.reannounce",
                    "reannounce",
                );
            }
        }
        menu.append_section(None, &first);
        if !is_stopped {
            append(
                &all,
                &tr("TrackerListWidget", "Force reannounce to all trackers"),
                "table.reannounce-all",
                "reannounce",
            );
            menu.append_section(None, &all);
        }
        menu
    }

    fn add(self: &Rc<Self>) {
        let (Some(parent), Some(id)) = (self.window(), self.torrent.borrow().as_ref().map(|torrent| torrent.id)) else {
            return;
        };
        let (window, content) = new_dialog(&parent, &tr("TrackersAdditionDialog", "Add trackers"));
        keep_size(&window, &self.settings, "AddTrackersDialog", (500, 400));
        content.append(
            &Label::builder()
                .label(tr("TrackersAdditionDialog", "List of trackers to add (one per line):"))
                .xalign(0.0)
                .build(),
        );
        let text = TextView::new();
        content.append(&ScrolledWindow::builder().child(&text).vexpand(true).has_frame(true).build());
        content.append(
            &Label::builder().label(tr("TrackersAdditionDialog", "µTorrent compatible list URL:")).xalign(0.0).build(),
        );
        let url = Entry::builder().text(self.settings.get(LIST_URL, String::new())).hexpand(true).build();
        let download = Button::builder()
            .child(&Image::from_icon_name(&icons::name("downloading")))
            .tooltip_text(tr("TrackersAdditionDialog", "Download trackers list"))
            .build();
        let line = gtk4::Box::new(Orientation::Horizontal, 6);
        line.append(&url);
        line.append(&download);
        content.append(&line);
        let (_, accept) = add_buttons(&window, &content, &tr("TrackersAdditionDialog", "Add"));

        let (weak, typed, asking, list) = (Rc::downgrade(self), url.clone(), window.downgrade(), text.buffer());
        download.connect_clicked(move |button| {
            let (Some(tab), Some(window)) = (weak.upgrade(), asking.upgrade()) else { return };
            if typed.text().is_empty() {
                return warn(
                    &window,
                    &tr("TrackersAdditionDialog", "Trackers list URL error"),
                    &tr("TrackersAdditionDialog", "The trackers list URL cannot be empty"),
                );
            }
            button.set_sensitive(false);
            let waiting = ListDownload { window: asking.clone(), button: button.clone(), text: list.clone() };
            *tab.waiting.borrow_mut() = Some(waiting);
            (tab.send)(Command::Ask(Question::TrackerList(typed.text().into())));
        });
        let (weak, closed, list) = (Rc::downgrade(self), window.downgrade(), text.buffer());
        accept.connect_clicked(move |_| {
            closed.upgrade().inspect(Window::close);
            let Some(tab) = weak.upgrade() else { return };
            let trackers = tab.torrent.borrow().as_ref().filter(|torrent| torrent.id == id).map(|torrent| {
                let text = list.text(&list.start_iter(), &list.end_iter(), false);
                below(&torrent.trackers, parse_trackers(&text))
            });
            if let Some(trackers) = trackers.filter(|trackers| !trackers.is_empty()) {
                tab.change(Edit::AddTrackers(trackers));
            }
        });
        let settings = Arc::clone(&self.settings);
        window.connect_close_request(move |_| {
            settings.set(LIST_URL, &url.text().to_string());
            glib::Propagation::Proceed
        });
        window.present();
    }

    /// Takes over what the network answered to `Question::TrackerList`.
    pub fn downloaded(&self, list: Result<String, String>) {
        let Some(ListDownload { window, button, text }) = self.waiting.take() else { return };
        let Some(window) = window.upgrade() else { return };
        button.set_sensitive(true);
        match list {
            Ok(list) => {
                let existing = text.text(&text.start_iter(), &text.end_iter(), false);
                if !existing.is_empty() && !existing.ends_with('\n') {
                    text.insert_at_cursor("\n");
                }
                text.insert_at_cursor(list.trim());
            }
            Err(reason) => {
                let problem =
                    tr("TrackersAdditionDialog", "Error occurred when downloading the trackers list. Reason: \"%1\"");
                let problem = fill(&problem, &[&reason]);
                warn(&window, &tr("TrackersAdditionDialog", "Download trackers list error"), &problem);
            }
        }
    }
}

pub fn warn(window: &Window, title: &str, text: &str) {
    AlertDialog::builder().message(title).detail(text).modal(true).build().show(Some(window));
}

/// New trackers come in tiers after those that the torrent has.
fn below(current: &[TrackerStatus], mut new: Vec<TrackerSpec>) -> Vec<TrackerSpec> {
    let first = current.last().map_or(0, |tracker| tracker.tier.saturating_add(1));
    for tracker in &mut new {
        tracker.tier = tracker.tier.saturating_add(first);
    }
    new
}

/// `None` if the URL stays the same.
fn with_new_url(
    current: &[TrackerStatus],
    old: &str,
    new: &str,
) -> Result<Option<Vec<TrackerSpec>>, Cow<'static, str>> {
    let new = Url::parse(new).ok_or(tr("TrackerListWidget", "The tracker URL entered is invalid."))?;
    let old = Url::parse(old);
    if old.as_ref() == Some(&new) {
        return Ok(None);
    }
    let mut trackers: Vec<_> =
        current.iter().map(|tracker| TrackerSpec { url: tracker.url.clone(), tier: tracker.tier }).collect();
    let urls: Vec<_> = current.iter().map(|tracker| Url::parse(&tracker.url)).collect();
    if urls.contains(&Some(new.clone())) {
        return Err(tr("TrackerListWidget", "The tracker URL already exists."));
    }
    if let Some(index) = urls.iter().position(|url| *url == old) {
        trackers[index].url = new.to_string();
    }
    Ok(Some(trackers))
}

#[cfg(test)]
mod tests {
    use mr_core::TrackerStatus;
    use mr_engine::TrackerSpec;

    use super::{below, with_new_url};

    fn tracker(url: &str, tier: u8) -> TrackerStatus {
        TrackerStatus { url: url.to_owned(), tier, ..TrackerStatus::default() }
    }

    fn spec(url: &str, tier: u8) -> TrackerSpec {
        TrackerSpec { url: url.to_owned(), tier }
    }

    #[test]
    fn a_new_url_keeps_the_tier() {
        let current = [tracker("http://a/", 0), tracker("http://b/", 3)];
        let edit = |new| with_new_url(&current, "http://b/", new);
        assert_eq!(edit("http://c/"), Ok(Some(vec![spec("http://a/", 0), spec("http://c/", 3)])));
        assert_eq!(edit("HTTP://B/"), Ok(None));
        assert_eq!(edit("http://A/"), Err("The tracker URL already exists.".into()));
        for text in ["", "http://a b/"] {
            assert_eq!(edit(text), Err("The tracker URL entered is invalid.".into()), "{text}");
        }
    }

    #[test]
    fn new_trackers_come_last() {
        let new = vec![spec("http://c/", 0), spec("http://d/", 1)];
        assert_eq!(below(&[], new.clone()), new);
        let current = [tracker("http://a/", 0), tracker("http://b/", 3)];
        assert_eq!(below(&current, new.clone()), [spec("http://c/", 4), spec("http://d/", 5)]);
        assert_eq!(below(&[tracker("http://a/", 255)], new)[1].tier, 255);
    }
}
