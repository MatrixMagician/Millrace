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

pub fn a_theme_colors_the_window() -> Outcome {
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    let session = SessionSettings::new(Arc::clone(&settings), "/downloads".into());
    let main = MainWindow::new(Arc::clone(&settings), session, |_| ());
    main.window.present();
    main.update(&view(vec![torrent(1, |_| ()), torrent(2, |torrent| torrent.state = TorrentState::Error)]));
    let color = |text: &str| {
        let is_wanted = |label: &Label| label.is_mapped() && label.text() == text;
        let color = find::<Label>(main.window.upcast_ref(), &is_wanted)?.color();
        Some([color.red(), color.green(), color.blue()].map(|part| (part * 255.0).round() as u8))
    };
    let wait_for_color = |text: &str, wanted: [u8; 3]| {
        wait_for(&format!("{text} in {wanted:?}"), || (color(text) == Some(wanted)).then_some(()))
            .map_err(|error| format!("{error}, but it is {:?}", color(text)))
    };
    const GREEN: [u8; 3] = [0x1a, 0x7f, 0x37];
    const RED: [u8; 3] = [0xcf, 0x22, 0x2e];
    wait_for_color("torrent 1", GREEN)?;
    wait_for_color("torrent 2", RED)?;

    // Changes of the user are for one background each, and the other colors stay.
    let own = folder.path().join("themes/default");
    std::fs::create_dir_all(&own)?;
    let changes = r##"{"colors.light": {"TransferList.Downloading": "#010203", "Log.BannedPeer": "#040506"},
        "colors.dark": {"TransferList.Error": "#070809"}}"##;
    std::fs::write(own.join("config.json"), changes)?;
    assert_eq!(apply_theme(&settings), Vec::<String>::new());
    wait_for_color("torrent 1", [1, 2, 3])?;
    wait_for_color("torrent 2", RED)?;

    // A light text makes the background of this theme a dark one.
    let theme = folder.path().join("mine");
    std::fs::create_dir(&theme)?;
    let colors = r##"{"colors": {"Palette.Window": "#000000", "Palette.WindowText": "#fefdfc", "Log.Info": "#0a0b0c"},
        "colors.dark": {"Log.Critical": "#0d0e0f"}}"##;
    std::fs::write(theme.join("config.json"), colors)?;
    std::fs::write(theme.join("stylesheet.css"), "label.normal { color: #101112; }\nnonsense\n")?;
    settings.set("Preferences/General/UseCustomUITheme", &true);
    settings.set("Preferences/General/CustomUIThemePath", &"mine/config.json".to_owned());
    let warnings = apply_theme(&settings);
    assert!(
        matches!(&warnings[..], [warning] if warning.starts_with("Failed to load custom theme style sheet. Line ")),
        "{warnings:?}"
    );
    assert_eq!(mode(), Mode::Dark);
    wait_for_color("torrent 2", [7, 8, 9])?;
    let log = Log::default();
    for (kind, text) in [(LogKind::Info, "info"), (LogKind::Critical, "critical"), (LogKind::Normal, "normal")] {
        log.add(kind, text);
    }
    log.add_peer("10.0.0.2", false, "");
    main.window.activate_action("win.show-log", None)?;
    main.update_log(&log);
    wait_for_color("info", [10, 11, 12])?;
    wait_for_color("critical", [13, 14, 15])?;
    wait_for_color("normal", [16, 17, 18])?;

    // Without the theme only the changes of the user are left.
    settings.set("Preferences/General/UseCustomUITheme", &false);
    assert_eq!(apply_theme(&settings), Vec::<String>::new());
    assert_eq!(mode(), Mode::Light);
    let is_side = |book: &Notebook| book.tab_pos() == PositionType::Right;
    find::<Notebook>(main.window.upcast_ref(), &is_side).ok_or("no pages")?.set_current_page(Some(1));
    wait_for_color("10.0.0.2 was banned", [4, 5, 6])?;
    std::fs::remove_dir_all(own)?;
    assert_eq!(apply_theme(&settings), Vec::<String>::new());
    wait_for_color("10.0.0.2 was banned", RED)?;
    main.window.destroy();
    Ok(())
}
