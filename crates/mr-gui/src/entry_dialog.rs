//! A dialog with a list of addresses. Ported from upstream's `banlistoptionsdialog.cpp` and
//! `ipsubnetwhitelistoptionsdialog.cpp`.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::prelude::*;
use gtk4::{Button, Entry, Label, ListBox, ScrolledWindow, SelectionMode, Window};
use mr_config::SettingsStore;

use crate::add_dialog::row;
use crate::dialogs::{add_buttons, new_dialog};
use crate::saved_size::keep_size;
use crate::texts::tr;
use crate::trackers_tab::warn;

pub struct Texts {
    pub title: Cow<'static, str>,
    /// Of the button that adds an entry.
    pub add: Cow<'static, str>,
    /// Of the button that deletes entries.
    pub delete: Cow<'static, str>,
    pub example: Cow<'static, str>,
    /// Shown for an entry that is in the list already.
    pub known: Cow<'static, str>,
    /// Where the size of the dialog is kept.
    pub name: &'static str,
}

/// `parse` returns the form in which an entry is kept, or `None` for a wrong one. `on_accept` only runs after a change.
pub fn edit_entries(
    parent: &Window,
    settings: &Arc<SettingsStore>,
    texts: Texts,
    entries: Vec<String>,
    parse: impl Fn(&str) -> Option<String> + 'static,
    on_accept: impl Fn(Vec<String>) + 'static,
) {
    let (window, content) = new_dialog(parent, &texts.title);
    keep_size(&window, settings, texts.name, (360, 450));
    let list = ListBox::builder().selection_mode(SelectionMode::Multiple).build();
    content.append(&ScrolledWindow::builder().child(&list).has_frame(true).vexpand(true).build());
    let entry = Entry::builder().hexpand(true).placeholder_text(texts.example).build();
    let (add, delete) = (Button::with_label(&texts.add), Button::with_label(&texts.delete));
    add.set_sensitive(false);
    content.append(&row(&[entry.upcast_ref(), add.upcast_ref(), delete.upcast_ref()]));

    let entries: Rc<RefCell<BTreeSet<String>>> = Rc::new(RefCell::new(entries.into_iter().collect()));
    let is_changed = Rc::new(Cell::new(false));
    let (shown, all) = (list.clone(), Rc::clone(&entries));
    let show = Rc::new(move || {
        shown.remove_all();
        for entry in all.borrow().iter() {
            shown.append(&Label::builder().label(entry).xalign(0.0).build());
        }
    });
    show();

    let parse = Rc::new(parse);
    let (check, button) = (Rc::clone(&parse), add.clone());
    entry.connect_changed(move |entry| button.set_sensitive(check(&entry.text()).is_some()));
    let button = add.clone();
    entry.connect_activate(move |_| {
        button.activate();
    });
    let (all, shows, changed) = (Rc::clone(&entries), Rc::clone(&show), Rc::clone(&is_changed));
    add.connect_clicked(move |add| {
        let Some(new) = parse(&entry.text()) else { return };
        if !all.borrow_mut().insert(new) {
            add.root()
                .and_downcast::<Window>()
                .inspect(|window| warn(window, &tr("BanListOptionsDialog", "Warning"), &texts.known));
            return;
        }
        changed.set(true);
        entry.set_text("");
        shows();
    });
    let (all, changed) = (Rc::clone(&entries), Rc::clone(&is_changed));
    delete.connect_clicked(move |_| {
        let selected: Vec<_> =
            list.selected_rows().iter().filter_map(|row| usize::try_from(row.index()).ok()).collect();
        let mut index = 0;
        all.borrow_mut().retain(|_| {
            index += 1;
            !selected.contains(&(index - 1))
        });
        changed.set(true);
        show();
    });
    let (_, accept) = add_buttons(&window, &content, "OK");
    let closed = window.downgrade();
    accept.connect_clicked(move |_| {
        if is_changed.get() {
            on_accept(entries.borrow().iter().cloned().collect());
        }
        closed.upgrade().inspect(Window::close);
    });
    window.present();
}
