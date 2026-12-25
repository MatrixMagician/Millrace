//! Gives many files of a torrent new paths at once. Ported from upstream's `torrentcontentlayoutdialog.cpp` and
//! `torrentcontentlayoutmodel.cpp`.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Arc;

use gtk4::gio::{Menu, SimpleAction, SimpleActionGroup};
use gtk4::prelude::*;
use gtk4::{
    AlertDialog, Align, Button, ColumnView, ColumnViewColumn, EditableLabel, Entry, Label, ListItem, MultiSelection,
    ScrolledWindow, SignalListItemFactory, StringList, Window,
};
use mr_config::{SettingsStore, Utf8Path, Utf8PathBuf, clean_path, relative_path};

use crate::dialogs::{close, new_dialog};
use crate::saved_size::keep_size;
use crate::texts::{tr, tr_plural};

/// New paths by the number of the file.
pub type NewPaths = BTreeMap<usize, Utf8PathBuf>;

/// The numbers of files that kept their paths, with the reasons.
pub type Failures = Vec<(usize, String)>;

#[derive(Debug, Default)]
struct Renames {
    paths: Vec<Utf8PathBuf>,
    /// Only those that differ from `paths`.
    changed: NewPaths,
    /// What the selected paths begin with.
    common: Utf8PathBuf,
}

impl Renames {
    fn path(&self, file: usize) -> &Utf8Path {
        self.changed.get(&file).unwrap_or(&self.paths[file])
    }

    fn set(&mut self, file: usize, path: Utf8PathBuf) {
        if path == self.paths[file] {
            self.changed.remove(&file);
        } else {
            self.changed.insert(file, path);
        }
    }

    fn find_common(&mut self, files: &[usize]) {
        self.common = common_path(files.iter().map(|file| self.path(*file)));
    }

    /// Ported from `TorrentContentLayoutDialog::onCommonPathEdited`.
    fn replace_common(&mut self, files: &[usize], text: &str) {
        let old = std::mem::replace(&mut self.common, clean_path(text));
        let root = Utf8Path::new("/");
        for file in files {
            // As in upstream, both start at the same place.
            let rest = relative_path(&root.join(&old), &root.join(self.path(*file)));
            let new = if self.common.as_str().is_empty() { rest } else { clean_path(self.common.join(rest).as_str()) };
            self.set(*file, new);
        }
    }

    /// Everything but the failures has its new path now.
    fn finish(&mut self, failures: &[(usize, String)]) {
        let is_failure = |file: &usize| failures.iter().any(|(failed, _)| failed == file);
        for (file, path) in std::mem::take(&mut self.changed) {
            if is_failure(&file) {
                self.changed.insert(file, path);
            } else {
                self.paths[file] = path;
            }
        }
    }
}

/// Ported from `Path::commonPath`. That of a single file is its whole path.
fn common_path<'a>(mut paths: impl Iterator<Item = &'a Utf8Path>) -> Utf8PathBuf {
    let mut common: Vec<&str> = paths.next().map(|path| path.as_str().split('/').collect()).unwrap_or_default();
    for path in paths {
        let shared = common.iter().zip(path.as_str().split('/')).take_while(|(a, b)| **a == *b).count();
        common.truncate(shared);
    }
    common.join("/").into()
}

fn describe(failures: &[(usize, String)]) -> Option<String> {
    let (_, first) = failures.first()?;
    Some(match failures.len() - 1 {
        0 => first.clone(),
        more => {
            let others = tr_plural(
                "TorrentContentLayoutDialog",
                "There are %n more renaming error(s).",
                "There are 5 more renaming errors.",
                more,
            );
            format!("{first}\n{others}")
        }
    })
}

struct Inner {
    window: Window,
    renames: RefCell<Renames>,
    selection: MultiSelection,
    /// The path cells on the screen.
    bound: RefCell<Vec<ListItem>>,
    common_label: Label,
    common: Entry,
    apply: Button,
    /// Tells a change by the program from typing.
    is_showing: Cell<bool>,
    on_apply: Box<dyn Fn(&NewPaths) -> Failures>,
}

/// `on_apply` renames the files and returns the failures.
pub fn rename_files(
    parent: &Window,
    settings: &Arc<SettingsStore>,
    paths: Vec<Utf8PathBuf>,
    selected: &BTreeSet<usize>,
    on_apply: impl Fn(&NewPaths) -> Failures + 'static,
) {
    let (window, content) = new_dialog(parent, &tr("TorrentContentLayoutDialog", "Manage Torrent Content"));
    keep_size(&window, settings, "TorrentContentDialog", (600, 400));
    let texts: Vec<_> = paths.iter().map(|path| path.as_str()).collect();
    // Only the number of rows matters. The cells take their text from `renames`.
    let selection = MultiSelection::new(Some(StringList::new(&texts)));
    let table = ColumnView::builder().show_column_separators(true).model(&selection).build();
    content.append(&ScrolledWindow::builder().child(&table).vexpand(true).has_frame(true).build());

    let (common_label, common) =
        (Label::new(Some(&tr("TorrentContentLayoutDialog", "Common path:"))), Entry::builder().hexpand(true).build());
    let line = gtk4::Box::builder().spacing(6).build();
    line.append(&common_label);
    line.append(&common);
    content.append(&line);
    let (apply, done) = (Button::with_label("Apply"), Button::with_label(&close()));
    let buttons = gtk4::Box::builder().spacing(6).halign(Align::End).build();
    buttons.append(&apply);
    buttons.append(&done);
    content.append(&buttons);

    let inner = Rc::new(Inner {
        window: window.clone(),
        renames: RefCell::new(Renames { paths, ..Renames::default() }),
        selection: selection.clone(),
        bound: RefCell::default(),
        common_label,
        common,
        apply,
        is_showing: Cell::new(false),
        on_apply: Box::new(on_apply),
    });
    let columns = [index_column(), path_column(&inner)];
    let menu = Menu::new();
    menu.append(Some(&tr("TorrentContentLayoutDialog", "Resize columns")), Some("paths.resize-columns"));
    for column in &columns {
        column.set_header_menu(Some(&menu));
        table.append_column(column);
    }
    let resize = SimpleAction::new("resize-columns", None);
    resize.connect_activate(move |_, _| {
        for column in &columns {
            column.set_fixed_width(-1);
        }
    });
    let actions = SimpleActionGroup::new();
    actions.add_action(&resize);
    table.insert_action_group("paths", Some(&actions));

    for file in selected.iter().filter_map(|file| u32::try_from(*file).ok()) {
        selection.select_item(file, false);
    }
    if selected.is_empty() {
        selection.select_item(0, true);
    }
    inner.show_common();
    inner.show_changes();
    let weak = Rc::downgrade(&inner);
    selection.connect_selection_changed(move |_, _, _| {
        weak.upgrade().inspect(|inner| inner.show_common());
    });
    let weak = Rc::downgrade(&inner);
    inner.common.connect_changed(move |entry| {
        let Some(inner) = weak.upgrade().filter(|inner| !inner.is_showing.get()) else { return };
        let files = inner.selected();
        inner.renames.borrow_mut().replace_common(&files, &entry.text());
        inner.show_changes();
    });
    let closed = window.downgrade();
    done.connect_clicked(move |_| {
        closed.upgrade().inspect(Window::close);
    });
    // The button keeps the state alive until the window goes.
    let state = RefCell::new(Some(Rc::clone(&inner)));
    let weak = Rc::downgrade(&inner);
    inner.apply.connect_clicked(move |_| {
        weak.upgrade().inspect(|inner| inner.apply());
    });
    window.connect_destroy(move |_| drop(state.take()));
    window.present();
}

impl Inner {
    fn selected(&self) -> Vec<usize> {
        let count = self.renames.borrow().paths.len();
        (0..count).filter(|file| u32::try_from(*file).is_ok_and(|row| self.selection.is_selected(row))).collect()
    }

    fn show_common(&self) {
        let files = self.selected();
        self.renames.borrow_mut().find_common(&files);
        let text = self.renames.borrow().common.to_string();
        self.is_showing.set(true);
        self.common.set_text(&text);
        self.is_showing.set(false);
        self.common.set_sensitive(!files.is_empty());
        self.common_label.set_sensitive(!files.is_empty());
    }

    fn show_changes(&self) {
        for item in &*self.bound.borrow() {
            self.show(item);
        }
        self.apply.set_sensitive(!self.renames.borrow().changed.is_empty());
    }

    fn show(&self, item: &ListItem) {
        let Some(label) = item.child().and_downcast::<EditableLabel>() else { return };
        let (renames, file) = (self.renames.borrow(), item.position() as usize);
        if file >= renames.paths.len() {
            return;
        }
        label.set_text(renames.path(file).as_str());
        if renames.changed.contains_key(&file) {
            label.add_css_class("changed");
        } else {
            label.remove_css_class("changed");
        }
    }

    fn edit(&self, item: &ListItem, text: &str) {
        let file = item.position() as usize;
        if file >= self.renames.borrow().paths.len() {
            return;
        }
        self.renames.borrow_mut().set(file, clean_path(text));
        self.show_changes();
        self.show_common();
    }

    fn apply(&self) {
        let failures = (self.on_apply)(&self.renames.borrow().changed);
        self.renames.borrow_mut().finish(&failures);
        self.show_changes();
        if let Some(text) = describe(&failures) {
            let alert = AlertDialog::builder()
                .message(tr("TorrentContentLayoutDialog", "Rename error"))
                .detail(text)
                .modal(true)
                .build();
            alert.show(Some(&self.window));
        }
    }
}

fn index_column() -> ColumnViewColumn {
    let factory = SignalListItemFactory::new();
    factory.connect_bind(|_, item| {
        let Some(item) = item.downcast_ref::<ListItem>() else { return };
        item.set_child(Some(&Label::builder().label(item.position().to_string()).xalign(1.0).build()));
    });
    ColumnViewColumn::builder()
        .title(tr("TorrentContentLayoutModel", "Index"))
        .factory(&factory)
        .resizable(true)
        .build()
}

fn path_column(inner: &Rc<Inner>) -> ColumnViewColumn {
    let factory = SignalListItemFactory::new();
    let weak = Rc::downgrade(inner);
    factory.connect_setup(move |_, item| {
        let Some(item) = item.downcast_ref::<ListItem>() else { return };
        let label = EditableLabel::new("");
        let (weak, edited) = (weak.clone(), item.downgrade());
        label.connect_editing_notify(move |label| {
            let (Some(inner), Some(item)) = (weak.upgrade(), edited.upgrade()) else { return };
            if !label.is_editing() {
                inner.edit(&item, &label.text());
            }
        });
        item.set_child(Some(&label));
    });
    let cells = Rc::downgrade(inner);
    factory.connect_bind(move |_, item| {
        let (Some(inner), Some(item)) = (cells.upgrade(), item.downcast_ref::<ListItem>()) else { return };
        inner.show(item);
        inner.bound.borrow_mut().push(item.clone());
    });
    let cells = Rc::downgrade(inner);
    factory.connect_unbind(move |_, item| {
        let (Some(inner), Some(item)) = (cells.upgrade(), item.downcast_ref::<ListItem>()) else { return };
        inner.bound.borrow_mut().retain(|known| known != item);
    });
    ColumnViewColumn::builder()
        .title(tr("TorrentContentLayoutModel", "Path"))
        .factory(&factory)
        .resizable(true)
        .expand(true)
        .build()
}

#[cfg(test)]
mod tests {
    use super::{Renames, describe};

    fn renames(paths: &[&str]) -> Renames {
        Renames { paths: paths.iter().map(Into::into).collect(), ..Renames::default() }
    }

    fn shown(renames: &Renames) -> Vec<&str> {
        (0..renames.paths.len()).map(|file| renames.path(file).as_str()).collect()
    }

    #[test]
    fn a_new_common_path_moves_the_selected_files() {
        let mut renames = renames(&["t/a/x", "t/ab/y", "t/z"]);
        renames.find_common(&[0, 1]);
        assert_eq!(renames.common, "t");
        // A user types one character after the other.
        for text in ["", "n", "n/", "n/u"] {
            renames.replace_common(&[0, 1], text);
        }
        assert_eq!(shown(&renames), ["n/u/a/x", "n/u/ab/y", "t/z"]);
        renames.replace_common(&[0, 1], "t");
        assert!(renames.changed.is_empty());
    }

    #[test]
    fn a_single_file_is_its_own_common_path() {
        let mut renames = renames(&["t/a", "b"]);
        renames.find_common(&[0]);
        assert_eq!(renames.common, "t/a");
        renames.replace_common(&[0], "");
        renames.replace_common(&[0], "c/d");
        assert_eq!(shown(&renames), ["c/d", "b"]);
        renames.find_common(&[0, 1]);
        assert_eq!(renames.common, "");
        renames.replace_common(&[0, 1], "top");
        assert_eq!(shown(&renames), ["top/c/d", "top/b"]);
    }

    #[test]
    fn failures_stay_to_be_corrected() {
        let mut renames = renames(&["a", "b", "c"]);
        for (file, path) in ["x", "y", "z"].iter().enumerate() {
            renames.set(file, path.into());
        }
        let failures = [(1, "first".to_owned()), (2, "second".to_owned())];
        renames.finish(&failures);
        assert_eq!(renames.paths, ["x", "b", "c"]);
        assert_eq!(renames.changed.keys().copied().collect::<Vec<_>>(), [1, 2]);
        assert_eq!(describe(&failures).as_deref(), Some("first\nThere are 1 more renaming error(s)."));
        assert_eq!(describe(&failures[..1]).as_deref(), Some("first"));
        assert_eq!(describe(&[]), None);
    }
}
