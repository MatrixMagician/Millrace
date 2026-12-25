//! The panel below the transfer list. Ported from upstream's `propertieswidget.cpp` and `proptabbar.cpp`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use gtk4::prelude::*;
use gtk4::{Orientation, Paned, Stack, ToggleButton};
use mr_config::SettingsStore;
use mr_core::{PeerAddress, SessionView, TorrentId, TorrentView};

use crate::content_tab::ContentTab;
use crate::general_tab::{GeneralTab, has_availability};
use crate::icons::titled;
use crate::main_window::Command;
use crate::peer_rows::Peer;
use crate::peers_tab::PeersTab;
use crate::row_style::configure_stripes;
use crate::speed_tab::SpeedTab;
use crate::texts::{Phrase, phrase};
use crate::trackers_tab::TrackersTab;
use crate::web_seeds_tab::WebSeedsTab;

const CURRENT_TAB: &str = "TorrentProperties/CurrentTab";
const IS_VISIBLE: &str = "TorrentProperties/Visible";
const SPLITTER: &str = "TorrentProperties/SplitterSizes";

/// The numbers are those in the settings.
const GENERAL: i32 = 0;
const TRACKERS: i32 = 1;
const PEERS: i32 = 2;
const WEB_SEEDS: i32 = 3;
const CONTENT: i32 = 4;
const SPEED: i32 = 5;
/// Number, title, icon and key.
pub const TABS: [(i32, Phrase, &str, &str); 6] = [
    (GENERAL, phrase("PropTabBar", "General", ""), "help-about", "<Alt>g"),
    (TRACKERS, phrase("PropTabBar", "Trackers", ""), "trackers", "<Alt>c"),
    (PEERS, phrase("PropTabBar", "Peers", ""), "peers", "<Alt>r"),
    (WEB_SEEDS, phrase("PropTabBar", "HTTP Sources", ""), "network-server", "<Alt>b"),
    (CONTENT, phrase("PropTabBar", "Content", ""), "directory", "<Alt>z"),
    (SPEED, phrase("PropTabBar", "Speed", ""), "chart-line", "<Alt>d"),
];

/// What only the engine or the network knows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Question {
    /// The second value tells whether to ask for the availability too.
    Pieces(TorrentId, bool),
    Peers(TorrentId),
    AddPeers(TorrentId, Vec<PeerAddress>),
    /// The URL of a list of trackers.
    TrackerList(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    Pieces {
        torrent: TorrentId,
        downloading: Vec<i32>,
        availability: Vec<i32>,
    },
    /// Also the seeds and the other peers from DHT, PeX and LSD.
    Peers {
        torrent: TorrentId,
        peers: Vec<Peer>,
        sources: [(usize, usize); 3],
    },
    AddedPeers {
        count: usize,
        asked: usize,
    },
    /// The list, or why there is none.
    TrackerList(Result<String, String>),
}

pub struct Properties {
    /// Holds the list above and the pages below.
    pub paned: Paned,
    pub tab_bar: gtk4::Box,
    settings: Arc<SettingsStore>,
    pages: Stack,
    buttons: Vec<(i32, ToggleButton)>,
    tab: Cell<Option<i32>>,
    torrent: RefCell<Option<Arc<TorrentView>>>,
    general: GeneralTab,
    trackers: Rc<TrackersTab>,
    peers: Rc<PeersTab>,
    web_seeds: Rc<WebSeedsTab>,
    content: Rc<ContentTab>,
    speed: Rc<SpeedTab>,
    /// One question at a time, so that a slow engine does not get more and more of them.
    is_asking: Cell<bool>,
    send: Rc<dyn Fn(Command)>,
}

impl Properties {
    pub fn new(settings: Arc<SettingsStore>, list: &impl IsA<gtk4::Widget>, send: Rc<dyn Fn(Command)>) -> Rc<Self> {
        let general = GeneralTab::new();
        let trackers = TrackersTab::new(Arc::clone(&settings), Rc::clone(&send));
        let peers = PeersTab::new(Arc::clone(&settings), Rc::clone(&send));
        let web_seeds = WebSeedsTab::new(Rc::clone(&send));
        let content = ContentTab::new(Arc::clone(&settings), Rc::clone(&send));
        let speed = SpeedTab::new(Arc::clone(&settings));
        let pages = Stack::new();
        pages.add_named(&general.widget, Some(&GENERAL.to_string()));
        pages.add_named(&trackers.widget, Some(&TRACKERS.to_string()));
        pages.add_named(&peers.table.widget, Some(&PEERS.to_string()));
        pages.add_named(&web_seeds.table.widget, Some(&WEB_SEEDS.to_string()));
        pages.add_named(&content.widget, Some(&CONTENT.to_string()));
        pages.add_named(&speed.widget, Some(&SPEED.to_string()));
        let sizes: String = settings.get(SPLITTER, String::new());
        let height = sizes.split_once(',').and_then(|(list, _)| list.trim().parse().ok());
        let paned = Paned::builder()
            .orientation(Orientation::Vertical)
            .start_child(list)
            .end_child(&pages)
            .resize_end_child(false)
            .shrink_start_child(false)
            .shrink_end_child(false)
            .position(height.unwrap_or(330))
            .vexpand(true)
            .build();
        let tab_bar = gtk4::Box::builder().spacing(3).margin_top(5).margin_bottom(5).build();
        let mut buttons = Vec::new();
        for (tab, title, icon, _) in TABS {
            let button = ToggleButton::builder().child(&titled(icon, &title.tr()).0).build();
            tab_bar.append(&button);
            buttons.push((tab, button));
        }
        let panel = Rc::new(Self {
            paned,
            tab_bar,
            settings,
            pages,
            buttons,
            tab: Cell::default(),
            torrent: RefCell::default(),
            general,
            trackers,
            peers,
            web_seeds,
            content,
            speed,
            is_asking: Cell::default(),
            send,
        });
        let tab = panel.settings.get(CURRENT_TAB, -1);
        let is_visible = panel.settings.get(IS_VISIBLE, false) && tab >= 0;
        // As in upstream, a number that is too large stands for the first tab.
        let is_known = TABS.iter().any(|(known, ..)| *known == tab);
        panel.show_tab(is_visible.then_some(if is_known { tab } else { GENERAL }));
        for (tab, button) in &panel.buttons {
            let (weak, tab) = (Rc::downgrade(&panel), *tab);
            button.connect_clicked(move |_| {
                weak.upgrade().inspect(|panel| panel.choose(tab));
            });
        }
        let weak = Rc::downgrade(&panel);
        panel.paned.connect_position_notify(move |paned| {
            if let Some(panel) = weak.upgrade().filter(|panel| panel.tab.get().is_some() && paned.height() > 0) {
                let sizes = format!("{},{}", paned.position(), paned.height() - paned.position());
                panel.settings.set(SPLITTER, &sizes);
            }
        });
        panel
    }

    /// Returns false if the content tab does not show.
    pub fn focus_file_filter(&self) -> bool {
        self.tab.get() == Some(CONTENT) && self.content.filter.grab_focus()
    }

    /// Shows a tab, or hides the panel if that tab is shown already.
    pub fn choose(&self, tab: i32) {
        self.show_tab(if self.tab.get() == Some(tab) { None } else { Some(tab) });
        self.settings.set(CURRENT_TAB, &self.tab.get().unwrap_or(-1));
        self.settings.set(IS_VISIBLE, &self.tab.get().is_some());
    }

    fn show_tab(&self, tab: Option<i32>) {
        self.tab.set(tab);
        for (known, button) in &self.buttons {
            button.set_active(Some(*known) == tab);
        }
        if let Some(tab) = tab {
            self.pages.set_visible_child_name(&tab.to_string());
        }
        self.pages.set_visible(tab.is_some());
        self.refresh();
    }

    /// Takes over the selection of the list. Of several torrents, the one that is shown stays.
    pub fn select(&self, selected: &[Arc<TorrentView>]) {
        let shown = self.torrent.borrow().as_ref().map(|torrent| torrent.id);
        let same = selected.iter().find(|torrent| Some(torrent.id) == shown);
        *self.torrent.borrow_mut() = same.or(selected.first()).cloned();
        self.refresh();
    }

    /// Follows the setting for stripes. The table of web seeds has none in upstream.
    pub fn configure(&self) {
        for table in [&self.trackers.table.table, &self.peers.table.table, &self.content.files.table] {
            configure_stripes(table, &self.settings);
        }
    }

    pub fn update(&self, view: &SessionView) {
        self.speed.update(&view.status);
        let id = self.torrent.borrow().as_ref().map(|torrent| torrent.id);
        *self.torrent.borrow_mut() = id.and_then(|id| view.torrents.get(&id).cloned());
        self.refresh();
    }

    fn refresh(&self) {
        let torrent = self.torrent.borrow().clone();
        let question = match self.tab.get() {
            Some(GENERAL) => {
                self.general.show(torrent.as_ref());
                let torrent = torrent.filter(|torrent| torrent.metadata.is_some());
                torrent.map(|torrent| Question::Pieces(torrent.id, has_availability(&torrent)))
            }
            Some(TRACKERS) => {
                self.trackers.show(torrent.as_ref());
                torrent.map(|torrent| Question::Peers(torrent.id))
            }
            Some(PEERS) => {
                self.peers.show(torrent.as_ref());
                torrent.map(|torrent| Question::Peers(torrent.id))
            }
            Some(WEB_SEEDS) => {
                self.web_seeds.show(torrent.as_ref());
                None
            }
            Some(CONTENT) => {
                self.content.show(torrent.as_ref());
                let torrent = torrent.filter(|torrent| torrent.metadata.is_some());
                torrent.map(|torrent| Question::Pieces(torrent.id, true))
            }
            _ => None,
        };
        if let Some(question) = question.filter(|_| !self.is_asking.get()) {
            self.is_asking.set(true);
            (self.send)(Command::Ask(question));
        }
    }

    pub fn answer(&self, answer: Answer) {
        match answer {
            Answer::AddedPeers { count, asked } => return self.peers.added(count, asked),
            Answer::TrackerList(list) => return self.trackers.downloaded(list),
            Answer::Pieces { .. } | Answer::Peers { .. } => self.is_asking.set(false),
        }
        let torrent = self.torrent.borrow().clone();
        let Some(torrent) = torrent else { return };
        match answer {
            Answer::Pieces { torrent: id, downloading, availability } if id == torrent.id => {
                let count = torrent.metadata.as_ref().map_or(0, |metadata| metadata.num_pieces);
                let pieces = (0..count).map(|piece| i32::from(torrent.has_piece(piece))).collect();
                let mut partial = vec![0; usize::try_from(count).unwrap_or(0)];
                for piece in downloading {
                    if let Some(partial) = usize::try_from(piece).ok().and_then(|piece| partial.get_mut(piece)) {
                        *partial = 1;
                    }
                }
                self.general.progress.set_pieces(pieces, partial);
                self.content.set_availability(availability.clone());
                self.general.availability.set_pieces(availability, Vec::new());
            }
            Answer::Peers { torrent: id, peers, sources } if id == torrent.id => {
                self.trackers.set_sources(sources);
                self.peers.set_peers(peers);
            }
            // The user selected another torrent in the meantime.
            _ => self.refresh(),
        }
    }
}
