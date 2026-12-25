//! Tests of the color scheme and of themes.

use mr_gui::{Mode, apply_color_scheme, mode};

use super::*;

pub fn the_color_scheme_follows_its_setting() -> Outcome {
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    let gtk = gtk4::Settings::default().ok_or("no settings")?;
    let at_first = (gtk.is_gtk_application_prefer_dark_theme(), mode());
    for (scheme, is_dark, expected) in [("Dark", true, Mode::Dark), ("Light", false, Mode::Light)] {
        settings.set("Appearance/ColorScheme", &scheme.to_owned());
        apply_color_scheme(&settings);
        assert_eq!((gtk.is_gtk_application_prefer_dark_theme(), mode()), (is_dark, expected), "{scheme}");
    }
    // The desktop decides again after either of them.
    settings.set("Appearance/ColorScheme", &"Dark".to_owned());
    apply_color_scheme(&settings);
    settings.set("Appearance/ColorScheme", &"System".to_owned());
    apply_color_scheme(&settings);
    assert_eq!((gtk.is_gtk_application_prefer_dark_theme(), mode()), at_first);
    Ok(())
}
