//! The panel below the transfer list. Ported from upstream's `propertieswidget.cpp` and `proptabbar.cpp`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use gtk4::prelude::*;
use gtk4::{Image, Label, Orientation, Paned, Stack, ToggleButton};
use mr_config::SettingsStore;
use mr_core::{SessionView, TorrentId, TorrentView};

use crate::general_tab::{GeneralTab, has_availability};
use crate::icons;

const CURRENT_TAB: &str = "TorrentProperties/CurrentTab";
const IS_VISIBLE: &str = "TorrentProperties/Visible";
const SPLITTER: &str = "TorrentProperties/SplitterSizes";

/// The numbers are those in the settings.
pub const GENERAL: i32 = 0;
/// Number, title, icon and key.
pub const TABS: [(i32, &str, &str, &str); 1] = [(GENERAL, "General", "help-about", "<Alt>g")];

/// What only the engine knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Question {
    /// The second value tells whether to ask for the availability too.
    Pieces(TorrentId, bool),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    Pieces { torrent: TorrentId, downloading: Vec<i32>, availability: Vec<i32> },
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
    /// One question at a time, so that a slow engine does not get more and more of them.
    is_asking: Cell<bool>,
    ask: Box<dyn Fn(Question)>,
}

impl Properties {
    pub fn new(
        settings: Arc<SettingsStore>,
        list: &impl IsA<gtk4::Widget>,
        ask: impl Fn(Question) + 'static,
    ) -> Rc<Self> {
        let general = GeneralTab::new();
        let pages = Stack::new();
        pages.add_named(&general.widget, Some(&GENERAL.to_string()));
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
            let content = gtk4::Box::new(Orientation::Horizontal, 4);
            content.append(&Image::from_icon_name(&icons::name(icon)));
            content.append(&Label::new(Some(title)));
            let button = ToggleButton::builder().child(&content).build();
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
            is_asking: Cell::default(),
            ask: Box::new(ask),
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

    pub fn update(&self, view: &SessionView) {
        let id = self.torrent.borrow().as_ref().map(|torrent| torrent.id);
        *self.torrent.borrow_mut() = id.and_then(|id| view.torrents.get(&id).cloned());
        self.refresh();
    }

    fn refresh(&self) {
        let torrent = self.torrent.borrow().clone();
        if self.tab.get() == Some(GENERAL) {
            self.general.show(torrent.as_ref());
            if let Some(torrent) = torrent.filter(|torrent| torrent.metadata.is_some())
                && !self.is_asking.replace(true)
            {
                (self.ask)(Question::Pieces(torrent.id, has_availability(&torrent)));
            }
        }
    }

    pub fn answer(&self, answer: Answer) {
        self.is_asking.set(false);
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
                self.general.availability.set_pieces(availability, Vec::new());
            }
            // The user selected another torrent in the meantime.
            Answer::Pieces { .. } => self.refresh(),
        }
    }
}
