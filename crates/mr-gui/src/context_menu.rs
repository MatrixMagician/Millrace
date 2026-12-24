//! Menus that open where the user clicked.

use gtk4::gio::Menu;
use gtk4::prelude::*;
use gtk4::{PopoverMenu, Widget, gdk, glib, graphene};

/// Opens a menu at a point of `source`. It belongs to `owner`, which has to outlive the click.
pub fn pop_up(menu: &Menu, owner: &impl IsA<Widget>, source: &impl IsA<Widget>, x: f64, y: f64) {
    let point = graphene::Point::new(x as f32, y as f32);
    let point = source.compute_point(owner, &point).unwrap_or(point);
    let menu = PopoverMenu::from_model(Some(menu));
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
