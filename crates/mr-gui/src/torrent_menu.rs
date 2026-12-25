//! The menu of the selected torrents. Ported from `TransferListWidget::displayListMenu`.

use std::collections::BTreeSet;

use gtk4::gio::{Menu, MenuItem};
use gtk4::prelude::*;
use mr_core::Tag;

use crate::menus::{append, append_submenu, section, with_icon};
use crate::torrent_offer::{Mark, Offer};

/// `categories` come in the order of the menu.
pub fn torrent_menu(offer: &Offer, categories: &[String], tags: &BTreeSet<Tag>, is_queueing: bool) -> Menu {
    let menu = Menu::new();
    let mut start = Vec::new();
    if offer.start {
        start.push(("_Start", "win.start", "torrent-start"));
    }
    if offer.stop {
        start.push(("Sto_p", "win.stop", "torrent-stop"));
    }
    if offer.force_start {
        start.push(("Force Star_t", "win.force-start", "torrent-start-forced"));
    }
    menu.append_section(None, &section(&start));
    menu.append_section(None, &section(&[("_Remove", "win.remove", "list-remove")]));

    let mut edit = vec![("Set loc_ation...", "torrent.set-location", "set-location")];
    if offer.count == 1 {
        edit.extend([
            ("Re_name...", "torrent.rename", "edit-rename"),
            ("Manage content...", "torrent.manage-content", "edit-rename"),
        ]);
    }
    edit.push(("Edit trac_kers...", "torrent.edit-trackers", "edit-rename"));
    let edit = section(&edit);
    append_submenu(&edit, "Categor_y", "view-categories", &category_menu(categories));
    append_submenu(&edit, "Ta_gs", "tags", &tag_menu(offer, tags));
    edit.append_item(&marked("Automatic Torrent Management", offer.auto_tmm, "torrent.auto-tmm"));
    menu.append_section(None, &edit);

    let options = section(&[("Torrent _options...", "torrent.options", "configure")]);
    if !offer.has_unfinished && offer.has_metadata {
        options.append_item(&marked("Super seeding mode", offer.super_seeding, "torrent.super-seeding"));
    }
    menu.append_section(None, &options);
    let order = Menu::new();
    if offer.has_preview {
        append(&order, "Pre_view file...", "torrent.preview", "view-preview");
    }
    if offer.has_unfinished {
        order.append_item(&marked("Download in sequential order", offer.sequential, "torrent.sequential"));
        order.append_item(&marked("Download first and last pieces first", offer.first_last, "torrent.first-last"));
    }
    menu.append_section(None, &order);

    let mut check = Vec::new();
    if offer.has_metadata {
        check.push(("Force rec_heck", "torrent.recheck", "force-recheck"));
    }
    check.push(("Force r_eannounce", "torrent.reannounce", "reannounce"));
    menu.append_section(None, &section(&check));
    menu.append_section(None, &section(&[("Open destination _folder", "torrent.open-folder", "directory")]));

    if is_queueing && offer.has_unfinished {
        let queue = section(&[
            ("Move to _top", "win.queue-top", "go-top"),
            ("Move _up", "win.queue-up", "go-up"),
            ("Move _down", "win.queue-down", "go-down"),
            ("Move to _bottom", "win.queue-bottom", "go-bottom"),
        ]);
        let holder = Menu::new();
        append_submenu(&holder, "_Queue", "queued", &queue);
        menu.append_section(None, &holder);
    }
    let copy = section(&[
        ("_Name", "torrent.copy-name", "name"),
        ("Info _hash v1", "torrent.copy-hash-v1", "hash"),
        ("Info h_ash v2", "torrent.copy-hash-v2", "hash"),
        ("_Magnet link", "torrent.copy-magnet", "torrent-magnet"),
        ("Torrent _ID", "torrent.copy-id", "help-about"),
        ("_Comment", "torrent.copy-comment", "edit-copy"),
        ("Content _Path", "torrent.copy-path", "directory"),
    ]);
    let last = Menu::new();
    append_submenu(&last, "_Copy", "edit-copy", &copy);
    append(&last, "E_xport .torrent...", "torrent.export", "edit-copy");
    menu.append_section(None, &last);
    menu
}

fn category_menu(categories: &[String]) -> Menu {
    let menu = Menu::new();
    menu.append_section(
        None,
        &section(&[
            ("_New...", "torrent.new-category", "list-add"),
            ("_Reset", "torrent.reset-category", "edit-clear"),
        ]),
    );
    // The state of the action is the shared category, so the menu marks that one.
    let names = Menu::new();
    for name in categories {
        names.append_item(&with_icon(with_target(&escape(name), "torrent.category", name), "view-categories"));
    }
    menu.append_section(None, &names);
    menu
}

fn tag_menu(offer: &Offer, tags: &BTreeSet<Tag>) -> Menu {
    let menu = Menu::new();
    menu.append_section(
        None,
        &section(&[("_Add...", "torrent.add-tags", "list-add"), ("_Remove All", "torrent.clear-tags", "edit-clear")]),
    );
    let names = Menu::new();
    for tag in tags {
        let mark = offer.tag(tag);
        let action = if mark == Mark::All { "torrent.remove-tag" } else { "torrent.add-tag" };
        names.append_item(&with_target(&text(&escape(tag.as_str()), mark), action, tag.as_str()));
    }
    menu.append_section(None, &names);
    menu
}

/// A click turns it on, unless it is on for all torrents already.
fn marked(label: &str, mark: Mark, action: &str) -> MenuItem {
    let item = MenuItem::new(Some(&text(label, mark)), None);
    item.set_action_and_target_value(Some(action), Some(&(mark != Mark::All).to_variant()));
    item
}

/// GTK menus have no mark for something that holds only for some torrents, so all marks are text.
fn text(label: &str, mark: Mark) -> String {
    match mark {
        Mark::None => label.to_owned(),
        Mark::Some => format!("− {label}"),
        Mark::All => format!("✓ {label}"),
    }
}

fn with_target(label: &str, action: &str, target: &str) -> MenuItem {
    let item = MenuItem::new(Some(label), None);
    item.set_action_and_target_value(Some(action), Some(&target.to_variant()));
    item
}

/// A single underscore would mark a key.
fn escape(name: &str) -> String {
    name.replace('_', "__")
}

#[cfg(test)]
mod tests {
    use gtk4::gio::MenuModel;
    use gtk4::prelude::*;
    use mr_core::Tag;

    use super::torrent_menu;
    use crate::torrent_offer::{Mark, Offer};

    /// The labels, with those of a submenu after its own.
    fn labels(menu: &MenuModel) -> Vec<String> {
        let mut found = Vec::new();
        for index in 0..menu.n_items() {
            let label = menu.item_attribute_value(index, "label", None);
            found.extend(label.and_then(|label| label.get::<String>()));
            for link in ["section", "submenu"] {
                found.extend(menu.item_link(index, link).iter().flat_map(labels));
            }
        }
        found
    }

    #[test]
    fn entries_follow_the_torrents() {
        let tag = |name: &str| Tag::new(name).unwrap();
        let tags = [tag("a_b"), tag("c")].into();
        let offer = Offer {
            count: 1,
            stop: true,
            has_unfinished: true,
            sequential: Mark::Some,
            tags_in_all: [tag("a_b")].into(),
            tags_in_any: [tag("a_b")].into(),
            ..Offer::default()
        };
        let shown = labels(torrent_menu(&offer, &["films_old".to_owned()], &tags, true).upcast_ref());
        let has = |label: &str| shown.iter().any(|shown| shown == label);
        for label in [
            "Sto_p",
            "Re_name...",
            "films__old",
            "✓ a__b",
            "c",
            "− Download in sequential order",
            "_Queue",
            "Categor_y",
            "Ta_gs",
            "_Copy",
        ] {
            assert!(has(label), "{label} {shown:?}");
        }
        for label in ["_Start", "Force Star_t", "Super seeding mode", "Force rec_heck"] {
            assert!(!has(label), "{label}");
        }

        let offer = Offer { count: 2, has_metadata: true, super_seeding: Mark::All, ..Offer::default() };
        let shown = labels(torrent_menu(&offer, &[], &tags, true).upcast_ref());
        let has = |label: &str| shown.iter().any(|shown| shown == label);
        assert!(has("✓ Super seeding mode") && has("Force rec_heck"));
        assert!(!has("Re_name...") && !has("Download in sequential order") && !has("_Queue"));
    }
}
