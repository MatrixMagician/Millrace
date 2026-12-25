//! The entries of the menus and the icons beside them.

use std::cell::Cell;

use gtk4::gio::{Menu, MenuItem, ThemedIcon};
use gtk4::prelude::*;
use gtk4::{Image, Widget, glib};
use mr_config::SettingsStore;

use crate::icons;

const ENABLED: &str = "Preferences/Advanced/EnableIconsInMenus";
/// Between an icon and its label, in pixels.
const GAP: i32 = 6;

thread_local! {
    /// For the whole program, as the attribute of Qt that upstream sets. GTK runs on one thread only.
    static SHOWS_ICONS: Cell<bool> = const { Cell::new(true) };
}

/// Reads the option. Upstream does this only at the start, so a change needs a restart.
pub fn read_option(settings: &SettingsStore) {
    SHOWS_ICONS.set(settings.get(ENABLED, true));
}

pub fn shows_icons() -> bool {
    SHOWS_ICONS.get()
}

/// An entry has no icon if `icon` is empty.
pub fn entry(label: &str, action: &str, icon: &str) -> MenuItem {
    with_icon(MenuItem::new(Some(label), Some(action)), icon)
}

pub fn append(menu: &Menu, label: &str, action: &str, icon: &str) {
    menu.append_item(&entry(label, action, icon));
}

pub fn append_submenu(menu: &Menu, label: &str, icon: &str, submenu: &Menu) {
    menu.append_item(&with_icon(MenuItem::new_submenu(Some(label), submenu), icon));
}

/// Entries that belong together: their labels, actions and icons.
pub fn section(entries: &[(impl AsRef<str>, &str, &str)]) -> Menu {
    let menu = Menu::new();
    for (label, action, icon) in entries {
        append(&menu, label.as_ref(), action, icon);
    }
    menu
}

pub fn with_icon(item: MenuItem, icon: &str) -> MenuItem {
    if !icon.is_empty() {
        item.set_icon(&ThemedIcon::new(&icons::name(icon)));
    }
    item
}

/// Shows the icons of a menu or a menu bar, unless the user has turned them off.
///
/// GTK makes an image for the icon of an entry, but hides it if there is a label too. To show that image leaves
/// everything else about the entry to GTK, which widgets of our own would have to do again.
pub fn show_icons(menu: &impl IsA<Widget>) {
    if shows_icons() {
        follow(menu.upcast_ref());
    }
}

/// GTK makes new widgets whenever the menu changes, such as for an entry that was hidden.
fn follow(widget: &Widget) {
    let is_in_entry = widget.parent().is_some_and(|parent| parent.css_name() == "modelbutton");
    if let Some(icon) = widget.downcast_ref::<Image>().filter(|_| is_in_entry) {
        return keep_visible(icon);
    }
    let children = widget.observe_children();
    children.connect_items_changed(|children, position, _, added| {
        let added = (position..position + added).filter_map(|index| children.item(index).and_downcast::<Widget>());
        added.for_each(|child| follow(&child));
    });
    children
        .iter::<glib::Object>()
        .flatten()
        .filter_map(|child| child.downcast().ok())
        .for_each(|child| follow(&child));
    // The list only tells of changes for as long as someone holds it.
    widget.connect_destroy(move |_| {
        let _ = &children;
    });
}

/// GTK hides the icon again when it finds the action of the entry.
fn keep_visible(icon: &Image) {
    icon.set_margin_end(GAP);
    icon.set_visible(true);
    icon.connect_visible_notify(|icon| {
        if !icon.get_visible() {
            icon.set_visible(true);
        }
    });
}
