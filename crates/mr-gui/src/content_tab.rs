//! The files of a torrent. Ported from the content page of upstream's `propertieswidget.cpp`.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::gdk::{ContentProvider, DragAction, ModifierType};
use gtk4::gio::File;
use gtk4::prelude::*;
use gtk4::{Button, DragSource, Entry, Orientation, Window, gdk};
use mr_config::{SettingsStore, Utf8PathBuf};
use mr_core::{TorrentId, TorrentView};

use crate::file_filter::file_filter;
use crate::file_list::{FileList, Request};
use crate::file_tree::{Contents, Node, Priority};
use crate::main_window::Command;
use crate::texts::tr;
use crate::torrent_actions::{Edit, open_containing_folder, open_path};

const FILTER_FORMAT: &str = "GUI/PropertiesWidget/FilterPatternFormat";
const IS_DRAG_ENABLED: &str = "Preferences/General/TorrentContentDragEnabled";

pub struct ContentTab {
    pub widget: gtk4::Box,
    pub files: FileList,
    pub filter: Entry,
    settings: Arc<SettingsStore>,
    torrent: RefCell<Option<Arc<TorrentView>>>,
    /// How many peers have each piece.
    availability: RefCell<Vec<i32>>,
    send: Rc<dyn Fn(Command)>,
}

impl ContentTab {
    pub fn new(settings: Arc<SettingsStore>, send: Rc<dyn Fn(Command)>) -> Rc<Self> {
        let tab = Rc::new_cyclic(|weak: &std::rc::Weak<Self>| {
            let asked = weak.clone();
            let files = FileList::for_torrent(Arc::clone(&settings), move |request| {
                asked.upgrade().inspect(|tab| tab.run(request));
            });
            let filtered = weak.clone();
            let filter = file_filter(&settings, FILTER_FORMAT, move |text, format| {
                filtered.upgrade().inspect(|tab| tab.files.set_filter(text, format));
            });
            filter.set_width_chars(36);
            let line = gtk4::Box::new(Orientation::Horizontal, 6);
            for (title, priority) in [
                (tr("PropertiesWidget", "Select All"), Priority::Normal),
                (tr("PropertiesWidget", "Select None"), Priority::Ignored),
            ] {
                let (button, changed) = (Button::with_label(&title), weak.clone());
                button.connect_clicked(move |_| {
                    changed.upgrade().inspect(|tab| tab.files.set_all(priority));
                });
                line.append(&button);
            }
            line.append(&gtk4::Box::builder().hexpand(true).build());
            line.append(&filter);
            let widget = gtk4::Box::new(Orientation::Vertical, 3);
            widget.append(&line);
            widget.append(&files.widget);
            Self {
                widget,
                files,
                filter,
                settings,
                torrent: RefCell::default(),
                availability: RefCell::default(),
                send,
            }
        });
        tab.offer_drag();
        tab
    }

    pub fn show(&self, torrent: Option<&Arc<TorrentView>>) {
        self.files.set_has_location(torrent.is_some_and(|torrent| !torrent.location.as_str().is_empty()));
        let shown = self.torrent.borrow().clone();
        let is_same = shown.as_ref().map(|torrent| torrent.id) == torrent.map(|torrent| torrent.id);
        if is_same && shown.zip(torrent).is_some_and(|(shown, torrent)| Arc::ptr_eq(&shown.files, &torrent.files)) {
            *self.torrent.borrow_mut() = torrent.cloned();
            return;
        }
        *self.torrent.borrow_mut() = torrent.cloned();
        if is_same {
            self.files.update_contents(self.contents());
        } else {
            self.availability.borrow_mut().clear();
            self.filter.set_text("");
            self.files.set_contents(self.contents());
        }
    }

    pub fn set_availability(&self, availability: Vec<i32>) {
        if *self.availability.borrow() != availability {
            *self.availability.borrow_mut() = availability;
            self.files.update_contents(self.contents());
        }
    }

    fn contents(&self) -> Contents {
        let torrent = self.torrent.borrow();
        let Some(torrent) = torrent.as_ref().filter(|torrent| torrent.metadata.is_some()) else {
            return Contents::default();
        };
        let files = torrent.files.iter();
        let mut contents =
            Contents::new(files.map(|file| (file.path.to_path_buf(), file.size, Priority::from_number(file.priority))));
        let availability = self.availability.borrow();
        contents.set_progress(
            torrent.files.iter().map(|file| (file.progress, torrent.file_availability(file, &availability))),
        );
        contents
    }

    fn change(&self, id: TorrentId, edit: Edit) {
        (self.send)(Command::Edit(vec![id], edit));
    }

    fn run(&self, request: Request) {
        let Some(torrent) = self.torrent.borrow().clone() else { return };
        let window = self.widget.root().and_downcast::<Window>();
        match request {
            Request::Prioritize(priorities) => self.change(torrent.id, Edit::Priorities(priorities)),
            Request::RenameFolder(old, new) => self.change(torrent.id, Edit::Folder(old, new)),
            Request::RenameFiles(renames) => self.change(torrent.id, Edit::Files(renames)),
            Request::Open(node) => {
                let (Some(window), Some(path)) = (window, disk_path(&torrent, &node)) else { return };
                self.change(torrent.id, Edit::FlushCache);
                open_path(&window, &path);
            }
            Request::OpenFolder(node) => {
                let (Some(window), Some(path)) = (window, disk_path(&torrent, &node)) else { return };
                self.change(torrent.id, Edit::FlushCache);
                let send = Rc::clone(&self.send);
                open_containing_folder(&window, &path, move |command| send(command));
            }
            Request::CopyPath(node) => {
                disk_path(&torrent, &node).inspect(|path| self.widget.clipboard().set_text(path.as_str()));
            }
        }
    }

    /// The Alt key turns the setting around.
    fn offer_drag(self: &Rc<Self>) {
        let drag = DragSource::builder().actions(DragAction::COPY).build();
        let weak = Rc::downgrade(self);
        drag.connect_prepare(move |drag, _, _| {
            let tab = weak.upgrade()?;
            let has_alt = drag.current_event_state().contains(ModifierType::ALT_MASK);
            if tab.settings.get(IS_DRAG_ENABLED, false) == has_alt {
                return None;
            }
            let torrent = tab.torrent.borrow().clone()?;
            let nodes = tab.files.selected();
            let files: Vec<File> =
                nodes.iter().filter_map(|node| disk_path(&torrent, node)).map(File::for_path).collect();
            (!files.is_empty()).then(|| ContentProvider::for_value(&gdk::FileList::from_array(&files).to_value()))
        });
        self.files.table.add_controller(drag);
    }
}

/// Where a file or folder is now. `None` while the torrent has no place.
fn disk_path(torrent: &TorrentView, node: &Node) -> Option<Utf8PathBuf> {
    let path = match node.file {
        Some(file) => &*torrent.files.get(file)?.disk_path,
        None => node.path.as_path(),
    };
    (!torrent.location.as_str().is_empty()).then(|| torrent.location.join(path))
}
