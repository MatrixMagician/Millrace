//! Upstream's icons, which the program carries with it, and those that take their place.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io;
use std::os::unix::fs::symlink;

use gtk4::prelude::*;
use gtk4::{IconTheme, Image, Label, Orientation, gdk, gio, glib};
use mr_config::Utf8PathBuf;
use tempfile::TempDir;

use crate::theme::{Mode, Theme};

pub const RESOURCES: &str = "/org/millrace/Millrace/icons";
/// Only a theme can have this one. The program has one for each background instead.
pub const MONOCHROME_TRAY: &str = "qbittorrent-tray-mono";

/// What to look for in the theme of the desktop if it lacks the first name. Upstream gives these with each use.
const FALLBACKS: [(&str, &str); 43] = [
    ("application-rss", "application-rss+xml"),
    ("browser-cookies", "preferences-web-browser-cookies"),
    ("checked-completed", "completed"),
    ("configure", "preferences-system"),
    ("dialog-warning", "task-attention"),
    ("directory", "folder"),
    ("download", "folder-download"),
    ("downloading", "download"),
    ("edit-clear", "list-remove"),
    ("edit-rename", "document-edit"),
    ("filter-active", "filteractive"),
    ("filter-all", "filterall"),
    ("filter-inactive", "filterinactive"),
    ("filter-stalled", "filterstalled"),
    ("force-recheck", "document-edit-verify"),
    ("hash", "edit-copy"),
    ("help-about", "document-properties"),
    ("help-contents", "view-calendar-journal"),
    ("ip-blocked", "view-filter"),
    ("name", "edit-copy"),
    ("network-connect", "network-wired"),
    ("pause-session", "media-playback-pause"),
    ("plugins", "preferences-system-network"),
    ("preferences-advanced", "preferences-other"),
    ("preferences-bittorrent", "preferences-system-network"),
    ("preferences-webui", "network-server"),
    ("reannounce", "view-refresh"),
    ("set-location", "inode-directory"),
    ("speedometer", "chronometer"),
    ("stopped", "media-playback-pause"),
    ("tags", "view-categories"),
    ("task-complete", "mail-mark-read"),
    ("task-reject", "unavailable"),
    ("torrent-creator", "document-edit"),
    ("torrent-magnet", "kt-magnet"),
    ("torrent-start", "media-playback-start"),
    ("torrent-start-forced", "media-playback-start"),
    ("torrent-stop", "media-playback-pause"),
    ("tracker-error", "dialog-error"),
    ("tracker-warning", "dialog-warning"),
    ("trackerless", "network-server"),
    ("trackers", "network-server"),
    ("view-categories", "inode-directory"),
];

#[derive(Default)]
struct Choice {
    /// The icons of the theme by their names.
    files: HashMap<String, Utf8PathBuf>,
    /// Links to those files. GTK finds an icon by the name of its file, and theirs are also names of the desktop.
    links: Option<TempDir>,
    uses_system: bool,
}

thread_local! {
    /// GTK works on one thread only.
    static CHOICE: RefCell<Choice> = RefCell::default();
}

/// Makes the icons known to GTK. Without this, widgets show a sign for a missing picture.
pub fn install(display: &gdk::Display) -> Result<(), glib::Error> {
    static ICONS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/icons.gresource"));
    gio::resources_register(&gio::Resource::from_data(&glib::Bytes::from_static(ICONS))?);
    IconTheme::for_display(display).add_resource_path(RESOURCES);
    Ok(())
}

/// Takes the icons of the theme, and before them those of the desktop if the user wants that. Widgets that exist
/// already keep what they have.
pub fn choose(theme: &Theme, mode: Mode, uses_system: bool) -> io::Result<()> {
    let children =
        gio::resources_enumerate_children(&format!("{RESOURCES}/scalable/actions/"), gio::ResourceLookupFlags::NONE);
    let children = children.unwrap_or_default();
    let known = children.iter().filter_map(|name| name.strip_prefix("mr-")?.strip_suffix(".svg"));
    let known = known.filter(|name| !name.starts_with("flag-")).chain([MONOCHROME_TRAY]);
    let files: HashMap<_, _> = known.filter_map(|name| Some((name.to_owned(), theme.icon(name, mode)?))).collect();
    let links = if files.is_empty() { None } else { Some(tempfile::tempdir()?) };
    if let Some(links) = &links {
        for (name, file) in &files {
            let kind = file.extension().unwrap_or_default();
            symlink(file, links.path().join(format!("{}.{kind}", themed(name))))?;
        }
        if let Some(display) = gdk::Display::default() {
            IconTheme::for_display(&display).add_search_path(links.path());
        }
    }
    CHOICE.set(Choice { files, links, uses_system });
    Ok(())
}

fn themed(icon: &str) -> String {
    format!("mr-themed-{icon}")
}

/// The file of the theme for an icon, for those that GTK does not draw.
pub fn file(icon: &str) -> Option<Utf8PathBuf> {
    CHOICE.with_borrow(|choice| choice.files.get(icon).cloned())
}

/// The name in GTK of an icon of upstream, such as `list-add`.
pub fn name(icon: &str) -> String {
    CHOICE.with_borrow(|choice| {
        // Flags are the same in every theme.
        let system = if choice.uses_system && !icon.starts_with("flag-") { system_name(icon) } else { None };
        system.map(str::to_owned).unwrap_or_else(|| match choice.links {
            Some(_) if choice.files.contains_key(icon) => themed(icon),
            _ => own_name(icon),
        })
    })
}

/// The name in GTK of the icon that the program carries.
pub fn own_name(icon: &str) -> String {
    format!("mr-{icon}")
}

/// Asks every time, because the user can change the theme of the desktop while the program runs.
fn system_name(icon: &str) -> Option<&str> {
    let theme = IconTheme::for_display(&gdk::Display::default()?);
    let fallback = FALLBACKS.iter().find(|(name, _)| *name == icon).map(|(_, fallback)| *fallback);
    std::iter::once(icon).chain(fallback).find(|name| theme.has_icon(name))
}

/// An icon with a title beside it, as tabs have.
pub fn titled(icon: &str, title: &str) -> (gtk4::Box, Label) {
    let content = gtk4::Box::new(Orientation::Horizontal, 4);
    let label = Label::new(Some(title));
    content.append(&Image::from_icon_name(&name(icon)));
    content.append(&label);
    (content, label)
}
