//! Tests of the color scheme and of themes.

use mr_gui::{Mode, apply_color_scheme, apply_theme, mode};

use super::dialogs::{Program, with_program};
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

pub fn the_theme_dialog_saves_colors_and_icons() -> Outcome {
    with_program(&tempfile::tempdir()?, customize_the_theme)
}

/// Answers the dialog for a color. Without a portal, GTK shows its own.
#[allow(deprecated)]
fn choose_color(color: &str) -> Outcome {
    const TITLE: &str = "Select Color";
    let window = wait_for(TITLE, || dialog(TITLE))?;
    let chooser = window.clone().dynamic_cast::<gtk4::ColorChooser>().map_err(|_| "not a color chooser")?;
    chooser.set_rgba(&gdk::RGBA::parse(color)?);
    window.downcast::<gtk4::Dialog>().map_err(|_| "not a dialog")?.response(gtk4::ResponseType::Ok);
    Ok(wait_for("the end of the color dialog", || dialog(TITLE).is_none().then_some(()))?)
}

fn customize_the_theme(program: &Program) -> Outcome {
    const TITLE: &str = "UI Theme Configuration";
    const PICTURE: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"16\" height=\"16\"/>";
    let folder = program.settings.folder().as_std_path().to_owned();
    let own = folder.join("themes/default");
    let light = own.join("icons/light");
    std::fs::create_dir_all(&light)?;
    std::fs::write(light.join("upload.svg"), PICTURE)?;
    let picture = folder.join("picture.svg");
    std::fs::write(&picture, PICTURE)?;
    std::fs::write(own.join("config.json"), r##"{"colors.light": {"Log.Info": "#010203", "Log.Normal": "#040506"}}"##)?;
    let saved = || -> Result<serde_json::Value, Box<dyn std::error::Error>> {
        Ok(serde_json::from_slice(&std::fs::read(own.join("config.json"))?)?)
    };

    program.main.window.activate_action("win.options", None)?;
    let options = wait_for("the options", || dialog("Preferences"))?;
    let uses_theme = find_check(&options, "Use custom UI Theme")?;
    let is_customize = |button: &Button| button.label().as_deref() == Some("Customize UI Theme...");
    let customize = find::<Button>(options.upcast_ref(), &is_customize).ok_or("no button for the theme")?;
    wait_for("the button", || customize.is_sensitive().then_some(()))?;
    uses_theme.set_active(true);
    assert!(!customize.is_sensitive());
    uses_theme.set_active(false);

    let open = || -> Result<Window, Box<dyn std::error::Error>> {
        click(&options, "Customize UI Theme...")?;
        let window = wait_for(TITLE, || dialog(TITLE))?;
        pause()?;
        Ok(window)
    };
    // The field for a name, on a light or on a dark background.
    let swatch = |window: &Window, id: &str, column: i32| -> Result<Widget, String> {
        let is_name = |label: &Label| label.text() == id;
        let name = find::<Label>(window.upcast_ref(), &is_name).ok_or_else(|| format!("no {id}"))?;
        let grid = name.parent().and_downcast::<gtk4::Grid>().ok_or("no grid")?;
        grid.child_at(column, grid.query_child(&name).1).ok_or_else(|| format!("no field for {id}"))
    };
    let choose_in = |swatch: &Widget, label: &str| choose_entry(&context_menu(swatch, swatch)?, swatch, label);
    let shows_system = |swatch: &Widget| find::<Label>(swatch, &|label| label.is_visible()).is_some();
    let show_icons = |window: &Window| -> Outcome {
        find::<Notebook>(window.upcast_ref(), &|_| true).ok_or("no pages")?.set_current_page(Some(1));
        Ok(pause()?)
    };

    let window = open()?;
    choose_in(&swatch(&window, "Log.Info", 1)?, "Reset")?;
    let normal = swatch(&window, "Log.Normal", 1)?;
    assert!(!shows_system(&normal));
    choose_in(&normal, "Reset")?;
    assert!(shows_system(&normal));
    choose_in(&swatch(&window, "Log.Critical", 1)?, "Edit...")?;
    choose_color("#0a0b0c")?;
    // A double click does the same as the entry of the menu.
    let dark = swatch(&window, "Log.Normal", 2)?;
    let clicks = dark.observe_controllers().iter::<glib::Object>().flatten().collect::<Vec<_>>();
    let mut clicks = clicks.into_iter().filter_map(|found| found.downcast::<GestureClick>().ok());
    let left = clicks.find(|click| click.button() == gdk::BUTTON_PRIMARY).ok_or("no left click")?;
    left.emit_by_name::<()>("pressed", &[&1_i32, &1.0_f64, &1.0_f64]);
    left.emit_by_name::<()>("pressed", &[&2_i32, &1.0_f64, &1.0_f64]);
    choose_color("#0d0e0f")?;
    assert!(!shows_system(&dark));
    show_icons(&window)?;
    choose_in(&swatch(&window, "upload", 1)?, "Reset")?;
    choose_in(&swatch(&window, "speedometer", 2)?, "Browse...")?;
    choose_file("Select icon", &picture)?;
    assert!(light.join("upload.svg").exists(), "nothing changes before the dialog is accepted");
    click(&window, "OK")?;
    wait_for("the end of the dialog", || dialog(TITLE).is_none().then_some(()))?;
    let expected = serde_json::json!({
        "version": 2,
        "colors.light": { "Log.Critical": "#0a0b0c" },
        "colors.dark": { "Log.Normal": "#0d0e0f" },
    });
    assert_eq!(saved()?, expected);
    assert!(!light.join("upload.svg").exists());
    assert_eq!(std::fs::read_to_string(own.join("icons/dark/speedometer.svg"))?, PICTURE);

    // The dialog shows what was saved, and forgets the changes that are cancelled.
    let window = open()?;
    let dark = swatch(&window, "Log.Normal", 2)?;
    assert!(!shows_system(&dark));
    choose_in(&dark, "Reset")?;
    show_icons(&window)?;
    choose_in(&swatch(&window, "speedometer", 2)?, "Reset")?;
    click(&window, "Cancel")?;
    wait_for("the end of the dialog", || dialog(TITLE).is_none().then_some(()))?;
    assert_eq!(saved()?, expected);
    assert!(own.join("icons/dark/speedometer.svg").exists());

    // What cannot be saved is told.
    std::fs::remove_file(own.join("config.json"))?;
    std::fs::create_dir(own.join("config.json"))?;
    let window = open()?;
    click(&window, "OK")?;
    dismiss("The UI Theme changes could not be fully applied. The details can be found in the Log.")?;
    let messages = program.core.log().since(None);
    let is_told =
        messages.iter().any(|message| message.text.starts_with("Couldn't save UI Theme configuration. Reason: "));
    assert!(is_told, "{:?}", messages.iter().map(|message| &message.text).collect::<Vec<_>>());

    // The file of a theme is an option as any other.
    uses_theme.set_active(true);
    let group = uses_theme.parent().ok_or("no group")?;
    find::<Entry>(&group, &|_| true).ok_or("no file")?.set_text("/themes/mine/config.json");
    click(&options, "OK")?;
    wait_for("the end of the options", || dialog("Preferences").is_none().then_some(()))?;
    assert!(program.settings.get("Preferences/General/UseCustomUITheme", false));
    let path = program.settings.get("Preferences/General/CustomUIThemePath", String::new());
    assert_eq!(path, "/themes/mine/config.json");
    Ok(())
}

pub fn a_theme_colors_the_window() -> Outcome {
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    // As in the program, a theme is there before the window. GTK does not always give new rules to an open one.
    let open = || {
        let session = SessionSettings::new(Arc::clone(&settings), "/downloads".into());
        let main = MainWindow::new(Arc::clone(&settings), session, |_| ());
        main.window.present();
        main.update(&view(vec![
            torrent(1, |torrent| torrent.progress = 0.5),
            torrent(2, |torrent| torrent.state = TorrentState::Error),
        ]));
        main
    };
    let color = |main: &MainWindow, text: &str| {
        let is_wanted = |label: &Label| label.is_mapped() && label.text() == text;
        let color = find::<Label>(main.window.upcast_ref(), &is_wanted)?.color();
        Some([color.red(), color.green(), color.blue()].map(|part| (part * 255.0).round() as u8))
    };
    let wait_for_color = |main: &MainWindow, text: &str, wanted: [u8; 3]| {
        wait_for(&format!("{text} in {wanted:?}"), || (color(main, text) == Some(wanted)).then_some(()))
            .map_err(|error| format!("{error}, but it is {:?}", color(main, text)))
    };
    let show_bans = |main: &MainWindow, log: &Log| -> Outcome {
        main.window.activate_action("win.show-log", None)?;
        main.update_log(log);
        let is_side = |book: &Notebook| book.tab_pos() == PositionType::Right;
        find::<Notebook>(main.window.upcast_ref(), &is_side).ok_or("no pages")?.set_current_page(Some(1));
        Ok(())
    };
    const GREEN: [u8; 3] = [0x1a, 0x7f, 0x37];
    const RED: [u8; 3] = [0xcf, 0x22, 0x2e];
    let main = open();
    wait_for_color(&main, "torrent 1", GREEN)?;
    wait_for_color(&main, "torrent 2", RED)?;
    main.window.destroy();

    // Changes of the user are for one background each, and the other colors stay.
    let own = folder.path().join("themes/default");
    std::fs::create_dir_all(&own)?;
    let changes = r##"{"colors.light": {"TransferList.Downloading": "#010203", "Log.BannedPeer": "#040506",
        "ProgressBar": "#a0b0c0", "PiecesBar.Piece": "#111213", "PiecesBar.MissingPiece": "#d0e0f0"},
        "colors.dark": {"TransferList.Error": "#070809"}}"##;
    std::fs::write(own.join("config.json"), changes)?;
    assert_eq!(apply_theme(&settings), Vec::<String>::new());
    let main = open();
    wait_for_color(&main, "torrent 1", [1, 2, 3])?;
    wait_for_color(&main, "torrent 2", RED)?;
    let has_pixel = |widget: &Widget, wanted: [u8; 3]| {
        let is_wanted = |pixel: &[u8; 4]| [pixel[2], pixel[1], pixel[0]] == wanted;
        pixels(widget).is_ok_and(|data| data.as_chunks().0.iter().any(is_wanted)).then_some(())
    };
    let is_half = |bar: &ProgressBar| bar.is_mapped() && bar.fraction() == 0.5;
    let bar = find::<ProgressBar>(main.window.upcast_ref(), &is_half).ok_or("no bar")?;
    wait_for("the color of the bar", || has_pixel(bar.upcast_ref(), [0xa0, 0xb0, 0xc0]))?;
    main.list().table.model().ok_or("no model")?.select_all();
    main.window.activate_action("win.tab-0", None)?;
    pause()?;
    let is_pieces = |area: &DrawingArea| area.is_mapped() && area.has_css_class("pieces");
    let pieces = find::<DrawingArea>(main.window.upcast_ref(), &is_pieces).ok_or("no pieces")?;
    let piece = pieces.color();
    assert_eq!([piece.red(), piece.green(), piece.blue()].map(|part| (part * 255.0).round()), [17.0, 18.0, 19.0]);
    wait_for("the color of missing pieces", || has_pixel(pieces.upcast_ref(), [0xd0, 0xe0, 0xf0]))?;
    main.window.activate_action("win.tab-0", None)?;
    main.window.destroy();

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
    let main = open();
    wait_for_color(&main, "torrent 2", [7, 8, 9])?;
    let log = Log::default();
    for (kind, text) in [(LogKind::Info, "info"), (LogKind::Critical, "critical"), (LogKind::Normal, "normal")] {
        log.add(kind, text);
    }
    log.add_peer("10.0.0.2", false, "");
    main.window.activate_action("win.show-log", None)?;
    main.update_log(&log);
    wait_for_color(&main, "info", [10, 11, 12])?;
    wait_for_color(&main, "critical", [13, 14, 15])?;
    wait_for_color(&main, "normal", [16, 17, 18])?;
    main.window.destroy();

    // Without the theme only the changes of the user are left.
    settings.set("Preferences/General/UseCustomUITheme", &false);
    assert_eq!(apply_theme(&settings), Vec::<String>::new());
    assert_eq!(mode(), Mode::Light);
    let main = open();
    show_bans(&main, &log)?;
    wait_for_color(&main, "10.0.0.2 was banned", [4, 5, 6])?;
    main.window.destroy();
    std::fs::remove_dir_all(own)?;
    assert_eq!(apply_theme(&settings), Vec::<String>::new());
    let main = open();
    show_bans(&main, &log)?;
    wait_for_color(&main, "10.0.0.2 was banned", RED)?;
    main.window.destroy();
    Ok(())
}
