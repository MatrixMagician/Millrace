//! Applies the look that the user chose when the program starts. Ported from upstream's `uithememanager.cpp`.

use gtk4::prelude::*;
use gtk4::{Label, Settings, Window};
use mr_config::SettingsStore;

use crate::theme::Mode;

const COLOR_SCHEME: &str = "Appearance/ColorScheme";

/// Anything but the two schemes leaves the choice to the desktop.
pub fn apply_color_scheme(settings: &SettingsStore) {
    let Some(gtk) = Settings::default() else { return };
    match settings.get(COLOR_SCHEME, String::new()).as_str() {
        "Light" => gtk.set_gtk_application_prefer_dark_theme(false),
        "Dark" => gtk.set_gtk_application_prefer_dark_theme(true),
        _ => gtk.reset_property("gtk-application-prefer-dark-theme"),
    }
}

/// Whether windows have light text now. The desktop can have a dark theme without telling so in a setting, and no
/// window has to be open for this.
pub fn mode() -> Mode {
    let label = Label::new(None);
    let window = Window::builder().child(&label).build();
    let text = label.color();
    window.destroy();
    if text.red() + text.green() + text.blue() >= 1.5 { Mode::Dark } else { Mode::Light }
}
