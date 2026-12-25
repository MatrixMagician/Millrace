//! Keeps a table where the user scrolled it to. GTK follows the row at the top when the order changes, so a list that is
//! sorted by speed would leave the fastest torrents. In upstream the rows move and the view stays.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4::glib::SignalHandlerId;
use gtk4::prelude::*;
use gtk4::{ColumnView, ListScrollFlags, SelectionModel, gdk};

/// Works with the model that the table has now and with later ones. Call this before the table is on the screen.
/// `on_layout` runs whenever the rows are in their places but not painted yet. What it changes is laid out again in the
/// same frame.
pub fn keep_place(table: &ColumnView, on_layout: impl Fn() + 'static) {
    // Where the table was before its rows changed, and how many it had, until GTK has laid them out.
    let place = Rc::new(Cell::new(None));
    let model: RefCell<Option<(SelectionModel, SignalHandlerId)>> = RefCell::default();
    let changed = Rc::clone(&place);
    table.connect_model_notify(move |table| {
        if let Some((old, handler)) = model.take() {
            old.disconnect(handler);
        }
        let (Some(new), owner, place) = (table.model(), table.downgrade(), Rc::clone(&changed)) else { return };
        let handler = new.connect_items_changed(move |model, _, removed, added| {
            let Some((table, scroll)) = owner.upgrade().and_then(|table| Some((table.clone(), table.vadjustment()?)))
            else {
                return;
            };
            // Several changes can come before the next layout, and only the first one sees the old place.
            let (value, count) =
                place.get().unwrap_or_else(|| (scroll.value(), (model.n_items() + removed).saturating_sub(added)));
            place.set(Some((value, count)));
            // GTK already follows the row that was at the top. Going back before the layout saves a second one, unless
            // the top cuts through a row.
            let top = (value / scroll.upper() * f64::from(count)).floor();
            if top.is_finite() && table.is_mapped() && model.n_items() > 0 {
                table.scroll_to((top as u32).min(model.n_items() - 1), None, ListScrollFlags::NONE, None);
            }
        });
        model.replace(Some((new, handler)));
    });
    table.notify("model");

    let clock: Rc<RefCell<Option<(gdk::FrameClock, SignalHandlerId)>>> = Rc::default();
    let followed = Rc::clone(&clock);
    let on_layout = Rc::new(on_layout);
    table.connect_realize(move |table| {
        let Some(new) = table.frame_clock() else { return };
        let (owner, place, on_layout) = (table.downgrade(), Rc::clone(&place), Rc::clone(&on_layout));
        // GTK has moved the table by now, but painted nothing. A new value lets it lay out again in the same frame.
        let handler = new.connect_layout(move |_| {
            let Some(table) = owner.upgrade().filter(|table| table.is_mapped()) else { return };
            if let Some((scroll, (value, _))) = table.vadjustment().zip(place.take()) {
                let moved = scroll.value();
                scroll.set_value(value);
                if scroll.value() != moved {
                    // Other rows are on the screen after the next layout.
                    return;
                }
            }
            on_layout();
        });
        followed.replace(Some((new, handler)));
    });
    table.connect_unrealize(move |_| {
        if let Some((old, handler)) = clock.take() {
            old.disconnect(handler);
        }
    });
}
