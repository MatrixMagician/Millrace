//! The peers of a torrent. Ported from upstream's `peerlistwidget.cpp` and `peersadditiondialog.cpp`.

use std::borrow::Cow;
use std::cell::RefCell;
use std::net::IpAddr;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::gio::{Cancellable, Menu};
use gtk4::prelude::*;
use gtk4::{AlertDialog, Label, ScrolledWindow, SortType, TextView, Window};
use mr_config::SettingsStore;
use mr_core::{PeerAddress, TorrentState, TorrentView};

use crate::dialogs::{add_buttons, new_dialog};
use crate::main_window::Command;
use crate::menus::append;
use crate::peer_rows::{Column, Peer, PeerRow};
use crate::properties::Question;
use crate::row_table::RowTable;
use crate::texts::{fill, tr};
use crate::trackers_tab::warn;

pub const RESOLVES_COUNTRIES: &str = "Preferences/Connection/ResolvePeerCountries";
pub const RESOLVES_HOST_NAMES: &str = "Preferences/Connection/ResolvePeerHostNames";
pub const HIDES_ZEROS: &str = "Preferences/General/HideZeroValues";
/// 0 hides them always, and 1 only for stopped torrents.
pub const HIDES_ZEROS_OF: &str = "Preferences/General/HideZeroComboValues";

pub struct PeersTab {
    pub table: RowTable<PeerRow>,
    settings: Arc<SettingsStore>,
    torrent: RefCell<Option<Arc<TorrentView>>>,
    send: Rc<dyn Fn(Command)>,
}

impl PeersTab {
    pub fn new(settings: Arc<SettingsStore>, send: Rc<dyn Fn(Command)>) -> Rc<Self> {
        let table = RowTable::new(Some((&settings, "PeerList", Column::Address, SortType::Ascending)));
        let tab = Rc::new(Self { table, settings, torrent: RefCell::default(), send });
        tab.on("add", Self::add);
        tab.on("copy", |tab| {
            let peers = tab.table.selected(|row| Some(row.peer.view.endpoint()));
            if !peers.is_empty() {
                tab.table.widget.clipboard().set_text(&peers.join("\n"));
            }
        });
        tab.on("ban", Self::ban);
        tab.table.add_keys(&[("Delete", "table.ban"), ("<Control>c", "table.copy")]);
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
        }
        *self.torrent.borrow_mut() = torrent.cloned();
        if let Some(layout) = &self.table.layout {
            layout.set_available(&format!("{:?}", Column::Country), self.settings.get(RESOLVES_COUNTRIES, false));
        }
    }

    pub fn set_peers(&self, peers: Vec<Peer>) {
        let hides_zeros = self.settings.get(HIDES_ZEROS, false) && self.settings.get(HIDES_ZEROS_OF, 0) == 0;
        self.table.update(peers.into_iter().map(|peer| (PeerRow { peer, hides_zeros }, Vec::new())).collect());
    }

    fn menu(&self) -> Menu {
        let can_add = self.torrent.borrow().as_ref().is_some_and(|torrent| can_add_peers(torrent));
        let has_selection = !self.table.selected(|_| Some(())).is_empty();
        self.table.enable("add", can_add);
        self.table.enable("copy", has_selection);
        self.table.enable("ban", has_selection);
        let (menu, first, last) = (Menu::new(), Menu::new(), Menu::new());
        append(&first, &tr("PeerListWidget", "Add peers..."), "table.add", "peers-add");
        append(&first, &tr("PeerListWidget", "Copy IP:port"), "table.copy", "edit-copy");
        append(&last, &tr("PeerListWidget", "Ban peer permanently"), "table.ban", "peers-remove");
        menu.append_section(None, &first);
        menu.append_section(None, &last);
        menu
    }

    fn window(&self) -> Option<Window> {
        self.table.widget.root().and_downcast()
    }

    fn ban(self: &Rc<Self>) {
        // The peers may be gone when the user answers.
        let addresses: Vec<IpAddr> = self.table.selected(|row| row.peer.view.ip);
        if addresses.is_empty() {
            return;
        }
        let question = tr("PeerListWidget", "Are you sure you want to permanently ban the selected peers?");
        let dialog = AlertDialog::builder()
            .message(tr("PeerListWidget", "Ban peer permanently"))
            .detail(question)
            .buttons([tr("TransferListModel", "No"), tr("TransferListModel", "Yes")].map(Cow::into_owned));
        let dialog = dialog.cancel_button(0).default_button(1).modal(true).build();
        let send = Rc::clone(&self.send);
        dialog.choose(self.window().as_ref(), None::<&Cancellable>, move |answer| {
            if answer == Ok(1) {
                send(Command::Ban(addresses));
            }
        });
    }

    fn add(self: &Rc<Self>) {
        let (Some(parent), Some(id)) = (self.window(), self.torrent.borrow().as_ref().map(|torrent| torrent.id)) else {
            return;
        };
        let (window, content) = new_dialog(&parent, &tr("PeersAdditionDialog", "Add Peers"));
        window.set_default_size(360, 260);
        content.append(
            &Label::builder()
                .label(tr("PeersAdditionDialog", "List of peers to add (one IP per line):"))
                .xalign(0.0)
                .build(),
        );
        let text = TextView::new();
        content.append(&ScrolledWindow::builder().child(&text).vexpand(true).has_frame(true).build());
        content.append(
            &Label::builder().label(tr("PeersAdditionDialog", "Format: IPv4:port / [IPv6]:port")).xalign(0.0).build(),
        );
        let (_, accept) = add_buttons(&window, &content, "OK");
        let (send, asking, typed) = (Rc::clone(&self.send), window.downgrade(), text.buffer());
        accept.connect_clicked(move |_| {
            let Some(window) = asking.upgrade() else { return };
            match read_peers(&typed.text(&typed.start_iter(), &typed.end_iter(), false)) {
                Ok(peers) => {
                    send(Command::Ask(Question::AddPeers(id, peers)));
                    window.close();
                }
                Err((title, problem)) => warn(&window, &title, &problem),
            }
        });
        window.present();
    }

    /// Takes over what the session answered to `Question::AddPeers`.
    pub fn added(&self, count: usize, asked: usize) {
        let text = if count < asked {
            tr("PeerListWidget", "Some peers cannot be added. Check the Log for details.")
        } else {
            tr("PeerListWidget", "Peers are added to this torrent.")
        };
        self.window().inspect(|window| warn(window, &tr("PeerListWidget", "Adding peers"), &text));
    }
}

fn can_add_peers(torrent: &TorrentView) -> bool {
    let is_waiting = matches!(
        torrent.state,
        TorrentState::QueuedDownloading
            | TorrentState::QueuedUploading
            | TorrentState::CheckingDownloading
            | TorrentState::CheckingUploading
            | TorrentState::CheckingResumeData
    );
    !is_waiting && !torrent.metadata.as_ref().is_some_and(|metadata| metadata.is_private)
}

/// One peer per line. An error has a title and a text.
fn read_peers(text: &str) -> Result<Vec<PeerAddress>, (Cow<'static, str>, String)> {
    if text.trim().is_empty() {
        return Err((
            tr("PeersAdditionDialog", "No peer entered"),
            tr("PeersAdditionDialog", "Please type at least one peer.").into_owned(),
        ));
    }
    let read = |line| {
        PeerAddress::parse(line).ok_or_else(|| {
            let text = fill(&tr("PeersAdditionDialog", "The peer '%1' is invalid."), &[line]);
            (tr("PeersAdditionDialog", "Invalid peer"), text)
        })
    };
    text.trim().split('\n').map(read).collect()
}

#[cfg(test)]
mod tests {
    use super::read_peers;

    #[test]
    fn every_line_has_to_be_a_peer() {
        let peers = read_peers("\n1.2.3.4:5\n[::1]:6 \n").unwrap();
        assert_eq!(peers.iter().map(|peer| peer.port).collect::<Vec<_>>(), [5, 6]);
        assert_eq!(read_peers(" \n").unwrap_err().0, "No peer entered");
        for text in ["1.2.3.4:5\nhost:6", "1.2.3.4:5\n\n[::1]:6"] {
            assert_eq!(read_peers(text).unwrap_err().0, "Invalid peer", "{text}");
        }
    }
}
