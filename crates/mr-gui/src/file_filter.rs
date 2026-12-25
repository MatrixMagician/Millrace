//! The entry that filters a tree of files. Ported from upstream's `filterpatternformatmenu.cpp`.

use std::rc::Rc;
use std::sync::Arc;

use gtk4::Entry;
use gtk4::gio::{Menu, SimpleAction, SimpleActionGroup};
use gtk4::glib::VariantTy;
use gtk4::prelude::*;
use mr_config::SettingsStore;

use crate::text_filter::PatternFormat;
use crate::texts::tr;

/// `key` keeps the format of the patterns, which the menu of the entry changes.
pub fn file_filter(
    settings: &Arc<SettingsStore>,
    key: &'static str,
    on_change: impl Fn(&str, PatternFormat) + 'static,
) -> Entry {
    let formats = Menu::new();
    for (title, format) in [
        (tr("FilterPatternFormatMenu", "Plain text"), "PlainText"),
        (tr("FilterPatternFormatMenu", "Wildcards"), "Wildcards"),
        (tr("FilterPatternFormatMenu", "Regular expression"), "Regex"),
    ] {
        formats.append(Some(&title), Some(&format!("pattern.format::{format}")));
    }
    let menu = Menu::new();
    menu.append_submenu(Some(&tr("FilterPatternFormatMenu", "Pattern Format")), &formats);
    let entry =
        Entry::builder().placeholder_text(tr("AddNewTorrentDialog", "Filter files...")).extra_menu(&menu).build();

    let store = Arc::clone(settings);
    let apply = Rc::new(move |entry: &Entry| {
        let format = match store.get(key, String::new()).as_str() {
            "PlainText" => PatternFormat::PlainText,
            "Regex" => PatternFormat::Regex,
            _ => PatternFormat::Wildcards,
        };
        on_change(&entry.text(), format);
    });
    let format: String = settings.get(key, "Wildcards".to_owned());
    let action = SimpleAction::new_stateful("format", Some(VariantTy::STRING), &format.to_variant());
    let (store, filter, filtered) = (Arc::clone(settings), Rc::clone(&apply), entry.downgrade());
    action.connect_activate(move |action, format| {
        let (Some(entry), Some(format)) = (filtered.upgrade(), format) else { return };
        action.set_state(format);
        store.set(key, &format.str().unwrap_or_default().to_owned());
        filter(&entry);
    });
    let actions = SimpleActionGroup::new();
    actions.add_action(&action);
    entry.insert_action_group("pattern", Some(&actions));
    entry.connect_changed(move |entry| apply(entry));
    entry
}
