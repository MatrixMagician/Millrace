//! Offers earlier texts below an entry while the user types. It takes the place of `QCompleter`, because GTK 4 has
//! deprecated its own.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4::glib::Propagation;
use gtk4::prelude::*;
use gtk4::{Entry, EventControllerKey, Label, ListBox, ListBoxRow, Popover, PositionType, ScrolledWindow, gdk};

use crate::compare::natural;

pub fn complete(entry: &Entry, known: Rc<RefCell<Vec<String>>>) {
    let list = ListBox::new();
    let scroll = ScrolledWindow::builder().child(&list).propagate_natural_height(true).max_content_height(240).build();
    let popover = Popover::builder().child(&scroll).autohide(false).has_arrow(false).build();
    popover.set_position(PositionType::Bottom);
    popover.set_parent(entry);
    let owned = popover.clone();
    entry.connect_destroy(move |_| owned.unparent());

    let (shown, rows) = (popover.downgrade(), list.downgrade());
    entry.connect_changed(move |entry| {
        let (Some(popover), Some(list)) = (shown.upgrade(), rows.upgrade()) else { return };
        let (text, known) = (entry.text(), known.borrow());
        let texts = matching(&known, &text);
        // Setting the text from elsewhere is not typing.
        let is_typing = entry.focus_child().is_some_and(|text| text.has_focus());
        if !is_typing || texts.is_empty() || texts == [text.as_str()] {
            return popover.popdown();
        }
        list.remove_all();
        for text in texts {
            list.append(&Label::builder().label(text).xalign(0.0).build());
        }
        scroll.set_min_content_width(entry.width());
        popover.popup();
    });

    let (typed, shown) = (entry.downgrade(), popover.downgrade());
    list.connect_row_activated(move |_, row| {
        let (Some(entry), Some(popover)) = (typed.upgrade(), shown.upgrade()) else { return };
        if let Some(label) = row.child().and_downcast::<Label>() {
            entry.set_text(&label.text());
        }
        popover.popdown();
        entry.grab_focus();
        entry.set_position(-1);
    });
    let keys = EventControllerKey::new();
    let (shown, rows) = (popover.downgrade(), list.downgrade());
    keys.connect_key_pressed(move |_, key, _, _| {
        let Some(popover) = shown.upgrade().filter(|popover| popover.is_visible()) else { return Propagation::Proceed };
        match key {
            gdk::Key::Down => {
                let first: Option<ListBoxRow> = rows.upgrade().and_then(|list| list.row_at_index(0));
                first.inspect(|row| {
                    row.grab_focus();
                });
            }
            gdk::Key::Escape => popover.popdown(),
            _ => return Propagation::Proceed,
        }
        Propagation::Stop
    });
    entry.add_controller(keys);
    let shown = popover.downgrade();
    entry.connect_activate(move |_| {
        shown.upgrade().inspect(|popover| popover.popdown());
    });
}

/// Those that start with the text, whatever their case.
fn matching<'a>(known: &'a [String], text: &str) -> Vec<&'a str> {
    let text = text.to_lowercase();
    let is_match = |known: &&str| !text.is_empty() && known.to_lowercase().starts_with(&text);
    let mut texts: Vec<_> = known.iter().map(String::as_str).filter(is_match).collect();
    texts.sort_by(|left, right| natural(left, right));
    texts
}

#[cfg(test)]
mod tests {
    use super::matching;

    #[test]
    fn earlier_texts() {
        let known = ["Part 10", "part 9", "apart"].map(str::to_owned);
        assert_eq!(matching(&known, "PA"), ["part 9", "Part 10"]);
        assert!(matching(&known, "").is_empty());
    }
}
