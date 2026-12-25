//! Menus that open where the user clicked, the row that they are about, and links that run an action.

use gtk4::gio::Menu;
use gtk4::prelude::*;
use gtk4::{ColumnView, Label, ListBox, ListItem, PickFlags, PopoverMenu, Widget, gdk, glib, graphene};

use crate::menus::show_icons;

/// Opens a menu at a point of `source`. It belongs to `owner`, which has to outlive the click.
pub fn pop_up(menu: &Menu, owner: &impl IsA<Widget>, source: &impl IsA<Widget>, x: f64, y: f64) {
    let point = graphene::Point::new(x as f32, y as f32);
    let point = source.compute_point(owner, &point).unwrap_or(point);
    let menu = PopoverMenu::from_model(Some(menu));
    show_icons(&menu);
    menu.set_parent(owner);
    menu.set_has_arrow(false);
    menu.set_pointing_to(Some(&gdk::Rectangle::new(point.x() as i32, point.y() as i32, 1, 1)));
    menu.connect_closed(|menu| {
        let menu = menu.clone();
        // The chosen action still needs the menu's place in the window.
        glib::idle_add_local_once(move || menu.unparent());
    });
    menu.popup();
}

/// The link in `label` runs an action of the window, and not a program outside.
pub fn opens(label: &Label, action: &'static str) {
    label.connect_activate_link(move |label, _| {
        // An action that is off does nothing.
        let _ = label.activate_action(action, None);
        glib::Propagation::Stop
    });
}

/// Selects the row at a height, unless it is selected already. Below the last one, nothing stays selected.
pub fn select_in_list(list: &ListBox, y: f64) {
    match list.row_at_y(y as i32) {
        None => list.unselect_all(),
        Some(row) if !row.is_selected() => {
            list.unselect_all();
            list.select_row(Some(&row));
        }
        Some(_) => {}
    }
}

/// Selects the row at a point of the table, unless it is selected already. Returns false if there is none. `cells` are
/// those on the screen. The caller must not keep its own list of them borrowed, because GTK 4.14 binds cells again when
/// a row gets selected.
pub fn select_row_at(table: &ColumnView, cells: &[ListItem], x: f64, y: f64) -> bool {
    let Some(hit) = table.pick(x, y, PickFlags::DEFAULT) else { return false };
    let row_of = |item: &ListItem| item.child()?.parent()?.parent();
    let is_hit = |item: &&ListItem| row_of(item).is_some_and(|row| hit == row || hit.is_ancestor(&row));
    let position = cells.iter().find(is_hit).map(ListItem::position);
    let (Some(position), Some(model)) = (position, table.model()) else { return false };
    if !model.is_selected(position) {
        model.select_item(position, true);
    }
    true
}
