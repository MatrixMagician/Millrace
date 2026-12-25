//! Tests of the color scheme and of themes.

use mr_gui::{Mode, apply_color_scheme, apply_theme, mode};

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

pub fn icons_come_from_the_desktop_or_the_theme() -> Outcome {
    const PICTURE: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"16\" height=\"16\"/>";
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    let display = gdk::Display::default().ok_or("no display")?;
    icons::install(&display)?;
    let theme = IconTheme::for_display(&display);
    // The file that GTK draws for an icon.
    let drawn = |icon: &str| {
        let direction = gtk4::TextDirection::Ltr;
        let found = theme.lookup_icon(&icons::name(icon), &[], 16, 1, direction, gtk4::IconLookupFlags::empty());
        found.file().and_then(|file| file.path()).and_then(|path| path.canonicalize().ok())
    };
    let icons_of_user = folder.path().join("themes/default/icons/light");
    let desktop = folder.path().join("desktop");
    std::fs::create_dir_all(&icons_of_user)?;
    std::fs::create_dir(&desktop)?;
    for name in ["speedometer", "upload"] {
        std::fs::write(icons_of_user.join(format!("{name}.svg")), PICTURE)?;
    }
    // The second one is what upstream takes if there is no `speedometer`.
    for name in ["slow_off", "chronometer", "flag-de"] {
        std::fs::write(desktop.join(format!("{name}.svg")), PICTURE)?;
    }
    theme.add_search_path(&desktop);
    let path = |folder: &std::path::Path, name: &str| folder.join(name).canonicalize().ok();

    assert_eq!(apply_theme(&settings), Vec::<String>::new());
    assert_eq!(drawn("speedometer"), path(&icons_of_user, "speedometer.svg"));
    assert_eq!(drawn("upload"), path(&icons_of_user, "upload.svg"));
    assert_eq!([icons::name("slow_off"), icons::name("flag-de")], ["mr-slow_off", "mr-flag-de"]);

    settings.set("Preferences/Advanced/useSystemIconTheme", &true);
    assert_eq!(apply_theme(&settings), Vec::<String>::new());
    assert_eq!(drawn("slow_off"), path(&desktop, "slow_off.svg"));
    assert_eq!(drawn("speedometer"), path(&desktop, "chronometer.svg"));
    assert_eq!(drawn("upload"), path(&icons_of_user, "upload.svg"));
    assert_eq!(icons::name("flag-de"), "mr-flag-de");

    // The other tests expect the icons of the program.
    settings.set("Preferences/Advanced/useSystemIconTheme", &false);
    std::fs::remove_dir_all(folder.path().join("themes"))?;
    apply_theme(&settings);
    assert_eq!(icons::name("speedometer"), "mr-speedometer");
    Ok(())
}
