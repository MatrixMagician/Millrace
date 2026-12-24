//! Upstream's icons, which the program carries with it.

use gtk4::prelude::*;
use gtk4::{IconTheme, Image, Label, Orientation, gdk, gio, glib};

pub const RESOURCES: &str = "/org/millrace/Millrace/icons";

/// Makes the icons known to GTK. Without this, widgets show a sign for a missing picture.
pub fn install(display: &gdk::Display) -> Result<(), glib::Error> {
    static ICONS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/icons.gresource"));
    gio::resources_register(&gio::Resource::from_data(&glib::Bytes::from_static(ICONS))?);
    IconTheme::for_display(display).add_resource_path(RESOURCES);
    Ok(())
}

/// The name in GTK of an icon of upstream, such as `list-add`.
pub fn name(icon: &str) -> String {
    format!("mr-{icon}")
}

/// An icon with a title beside it, as tabs have.
pub fn titled(icon: &str, title: &str) -> (gtk4::Box, Label) {
    let content = gtk4::Box::new(Orientation::Horizontal, 4);
    let label = Label::new(Some(title));
    content.append(&Image::from_icon_name(&name(icon)));
    content.append(&label);
    (content, label)
}
