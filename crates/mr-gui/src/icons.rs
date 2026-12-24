//! Upstream's icons, which the program carries with it.

use gtk4::{IconTheme, gdk, gio, glib};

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
