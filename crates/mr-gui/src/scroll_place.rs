//! Keeps a table where the user scrolled it to. GTK follows the row at the top when the order changes, so a list that is
//! sorted by speed would leave the fastest torrents. In upstream the rows move and the view stays.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::glib::SignalHandlerId;
use gtk4::prelude::*;
use gtk4::{ColumnView, SelectionModel, gdk};

/// Works with the model that the table has now and with later ones. Call this before the table is on the screen.
pub fn keep_place(table: &ColumnView) {
    // Where the table was before its rows changed, until GTK has laid them out.
    let place = Rc::new(Cell::new(None));
    let model: RefCell<Option<(SelectionModel, SignalHandlerId)>> = RefCell::default();
    let changed = Rc::clone(&place);
    table.connect_model_notify(move |table| {
        if let Some((old, handler)) = model.take() {
            old.disconnect(handler);
        }
        let (Some(new), owner, place) = (table.model(), table.downgrade(), Rc::clone(&changed)) else { return };
        let handler = new.connect_items_changed(move |_, _, _, _| {
            // Several changes can come before the next layout, and only the first one sees the old place.
            if place.get().is_none() {
                place.set(owner.upgrade().and_then(|table| table.vadjustment()).map(|scroll| scroll.value()));
            }
        });
        model.replace(Some((new, handler)));
    });
    table.notify("model");

    let clock: Rc<RefCell<Option<(gdk::FrameClock, SignalHandlerId)>>> = Rc::default();
    let followed = Rc::clone(&clock);
    table.connect_realize(move |table| {
        let Some(new) = table.frame_clock() else { return };
        let (owner, place) = (table.downgrade(), Rc::clone(&place));
        // GTK has moved the table by now, but painted nothing. A new value lets it lay out again in the same frame.
        let handler = new.connect_layout(move |_| {
            let Some(table) = owner.upgrade().filter(|table| table.is_mapped()) else { return };
            if let Some((scroll, value)) = table.vadjustment().zip(place.take()) {
                scroll.set_value(value);
            }
        });
        followed.replace(Some((new, handler)));
    });
    table.connect_unrealize(move |_| {
        if let Some((old, handler)) = clock.take() {
            old.disconnect(handler);
        }
    });
}
