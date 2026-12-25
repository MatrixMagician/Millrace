//! The splash screen. Upstream's picture shows its own name, so this one has only text.

use std::time::Duration;

use gtk4::prelude::*;
use gtk4::{Align, Label, Orientation, Window, glib};

const SHOWN_FOR: Duration = Duration::from_millis(1500);

pub fn show(parent: &Window) {
    let content = gtk4::Box::builder().orientation(Orientation::Vertical).valign(Align::Center).build();
    content.append(&Label::builder().label("Millrace").css_classes(["title"]).build());
    content.append(&Label::new(Some(env!("CARGO_PKG_VERSION"))));
    let window = Window::builder()
        .title("Millrace")
        .transient_for(parent)
        .destroy_with_parent(true)
        .decorated(false)
        .resizable(false)
        .default_width(350)
        .default_height(300)
        .css_classes(["splash"])
        .child(&content)
        .build();
    window.present();
    glib::timeout_add_local_once(SHOWN_FOR, move || window.destroy());
}
