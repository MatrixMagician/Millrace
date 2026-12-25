//! Tests of the icons in the menus. They look at what an open menu draws, because GTK hides the icon of an entry that
//! has a label, whatever the model says.

use super::*;

const ENABLED: &str = "Preferences/Advanced/EnableIconsInMenus";

/// The text of an entry and the name of the icon that it draws.
type Shown = (String, Option<String>);

fn open(settings: &Arc<SettingsStore>) -> Result<MainWindow, Box<dyn std::error::Error>> {
    icons::install(&gdk::Display::default().ok_or("no display")?)?;
    let session = SessionSettings::new(Arc::clone(settings), "/downloads".into());
    let main = MainWindow::new(Arc::clone(settings), session, |_| ());
    main.window.present();
    Ok(main)
}

fn children(widget: &Widget) -> impl Iterator<Item = Widget> + use<> {
    std::iter::successors(widget.first_child(), Widget::next_sibling)
}

/// The entries that the user can see.
fn collect_buttons(parent: &Widget, found: &mut Vec<Widget>) {
    for child in children(parent).filter(Widget::is_mapped) {
        if child.css_name() == "modelbutton" { found.push(child) } else { collect_buttons(&child, found) }
    }
}

fn text(button: &Widget) -> Option<Label> {
    children(button).find_map(|part| part.downcast().ok())
}

fn button(menu: &PopoverMenu, label: &str) -> Result<Widget, String> {
    let mut buttons = Vec::new();
    collect_buttons(menu.upcast_ref(), &mut buttons);
    let is_wanted = |button: &Widget| text(button).is_some_and(|text| text.text() == label);
    buttons.into_iter().find(is_wanted).ok_or_else(|| format!("no entry {label}"))
}

fn icon(button: &Widget) -> Result<Option<String>, String> {
    let Some(image) = children(button).find_map(|part| part.downcast::<Image>().ok()) else { return Ok(None) };
    if !image.is_mapped() {
        return Ok(None);
    }
    let name = image.gicon().and_downcast::<gio::ThemedIcon>().ok_or("no named icon")?.names().remove(0);
    if !IconTheme::for_display(&image.display()).has_icon(&name) {
        return Err(format!("there is no icon {name}"));
    }
    let is_drawn = image.width() >= 16 && pixels(&image)?.iter().any(|byte| *byte != 0);
    if is_drawn { Ok(Some(name.into())) } else { Err(format!("{name} is not drawn")) }
}

fn shown(menu: &PopoverMenu) -> Result<Vec<Shown>, String> {
    let mut buttons = Vec::new();
    collect_buttons(menu.upcast_ref(), &mut buttons);
    let entry = |button: &Widget| Ok((text(button).ok_or("no text")?.text().into(), icon(button)?));
    buttons.iter().map(entry).collect()
}

/// An empty name stands for an entry without an icon.
fn named(entries: &[(&str, &str)]) -> Vec<Shown> {
    let name = |icon: &str| Some(icon).filter(|icon| !icon.is_empty()).map(icons::name);
    entries.iter().map(|(text, icon)| ((*text).to_owned(), name(icon))).collect()
}

fn expect(menu: &PopoverMenu, expected: &[(&str, &str)]) -> Outcome {
    assert_eq!(shown(menu)?, named(expected));
    Ok(())
}

/// Opens a menu of the menu bar.
fn open_in_bar(main: &MainWindow, title: &str) -> Result<PopoverMenu, String> {
    let bar = find::<gtk4::PopoverMenuBar>(main.window.upcast_ref(), &|_| true).ok_or("no menu bar")?;
    let is_wanted = |item: &Widget| text(item).is_some_and(|text| text.text() == title);
    let item = children(bar.upcast_ref()).find(is_wanted).ok_or_else(|| format!("no menu {title}"))?;
    let menu = children(&item).find_map(|part| part.downcast::<PopoverMenu>().ok()).ok_or("no entries")?;
    menu.popup();
    pause()?;
    Ok(menu)
}

fn close(menu: &PopoverMenu) -> Result<(), String> {
    menu.popdown();
    pause()
}

/// Leaves the menu of a right click open.
fn right_click(clicked: &impl IsA<Widget>, target: &impl IsA<Widget>) -> Result<PopoverMenu, String> {
    let bounds = target.compute_bounds(clicked).ok_or("not in the widget")?;
    let clicks = clicked.observe_controllers();
    let mut clicks = clicks.iter::<glib::Object>().flatten().filter_map(|found| found.downcast::<GestureClick>().ok());
    let click = clicks.find(|click| click.button() == gdk::BUTTON_SECONDARY).ok_or("no right click")?;
    let (x, y) = (bounds.x() + bounds.width() / 2.0, bounds.y() + bounds.height() / 2.0);
    click.emit_by_name::<()>("pressed", &[&1_i32, &f64::from(x), &f64::from(y)]);
    pause()?;
    let window = clicked.root().ok_or("no window")?;
    find::<PopoverMenu>(window.upcast_ref(), &|menu| menu.is_visible()).ok_or_else(|| "no menu".to_owned())
}

/// Opens a submenu that takes the place of the menu, and returns to it.
fn in_submenu(menu: &PopoverMenu, label: &str, expected: &[(&str, &str)]) -> Outcome {
    let before = shown(menu)?;
    button(menu, label)?.emit_by_name::<()>("clicked", &[]);
    pause()?;
    let entries = shown(menu)?;
    // The first one is the title, which leads back.
    assert_eq!(entries[0].0, label);
    assert_eq!(entries[1..], named(expected));
    button(menu, label)?.emit_by_name::<()>("clicked", &[]);
    pause()?;
    assert_eq!(shown(menu)?, before);
    Ok(())
}

fn session(is_paused: bool) -> SessionView {
    let mut session = view(vec![torrent(1, |torrent| {
        torrent.category = "films".to_owned();
        torrent.tags.extend(Tag::new("a"));
    })]);
    Arc::make_mut(&mut session.categories).add("films", Default::default());
    session.status.is_queueing = true;
    session.status.is_paused = is_paused;
    session
}

pub fn the_menu_bar_shows_icons() -> Outcome {
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    let main = open(&settings)?;
    main.update(&session(false));
    main.list().table.model().ok_or("no model")?.select_all();
    pause()?;

    let menu = open_in_bar(&main, "File")?;
    expect(
        &menu,
        &[("Add Torrent File...", "list-add"), ("Add Torrent Link...", "insert-link"), ("Exit", "application-exit")],
    )?;
    // The keys are those of GTK still.
    let exit = button(&menu, "Exit")?;
    assert_eq!(text(&exit).ok_or("no text")?.mnemonic_keyval(), gdk::Key::x);
    assert!(menu.child_focus(gtk4::DirectionType::TabForward));
    let focused = gtk4::prelude::RootExt::focus(&main.window).ok_or("no focus")?;
    menu.child_focus(gtk4::DirectionType::Down);
    assert_ne!(gtk4::prelude::RootExt::focus(&main.window).ok_or("no focus")?, focused);
    close(&menu)?;

    let of_queue = [
        ("Remove", "list-remove"),
        ("Top of Queue", "go-top"),
        ("Move Up Queue", "go-up"),
        ("Move Down Queue", "go-down"),
        ("Bottom of Queue", "go-bottom"),
    ];
    // An entry that shows later has its icon too, whether the menu is closed or open.
    for (is_paused, entry) in [(false, ("Pause Session", "pause-session")), (true, ("Resume Session", "torrent-start"))]
    {
        main.update(&session(is_paused));
        let menu = open_in_bar(&main, "Edit")?;
        let edit = [&[("Start", "torrent-start"), ("Stop", "torrent-stop")][..], &of_queue, &[entry]].concat();
        expect(&menu, &edit)?;
        if is_paused {
            main.update(&session(false));
            pause()?;
            expect(&menu, &[&edit[..7], &[("Pause Session", "pause-session")]].concat())?;
        }
        close(&menu)?;
    }

    main.set_tray(true);
    let menu = open_in_bar(&main, "View")?;
    expect(
        &menu,
        &[
            ("Top Toolbar", ""),
            ("Status Bar", ""),
            ("Filters Sidebar", ""),
            ("Speed in Title Bar", ""),
            ("Log", "help-contents"),
            ("Statistics", "view-statistics"),
            ("Lock Millrace", "object-locked"),
        ],
    )?;
    close(&menu)?;

    let menu = open_in_bar(&main, "Tools")?;
    expect(
        &menu,
        &[
            ("Torrent Creator", "torrent-creator"),
            ("Manage Cookies...", "browser-cookies"),
            ("Preferences", "configure"),
            ("On Downloads Done", "task-complete"),
        ],
    )?;
    close(&menu)?;
    let menu = open_in_bar(&main, "Plugins")?;
    expect(&menu, &[("Manage Plugins...", "plugins")])?;
    close(&menu)?;
    let menu = open_in_bar(&main, "Help")?;
    expect(
        &menu,
        &[("Documentation", "help-contents"), ("Donate! (qBittorrent)", "wallet-open"), ("About", "help-about")],
    )?;
    close(&menu)?;
    main.window.destroy();
    Ok(())
}

pub fn the_torrent_menu_shows_icons() -> Outcome {
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    settings.set("BitTorrent/Session/QueueingSystemEnabled", &true);
    let main = open(&settings)?;
    main.update(&session(false));
    let table = &main.list().table;
    let is_name = |label: &Label| label.is_mapped() && label.text() == "torrent 1";
    let cell = wait_for("the row", || find::<Label>(table.upcast_ref(), &is_name))?;
    pause()?;
    let menu = right_click(table, &cell)?;
    expect(
        &menu,
        &[
            ("Stop", "torrent-stop"),
            ("Force Start", "torrent-start-forced"),
            ("Remove", "list-remove"),
            ("Set location...", "set-location"),
            ("Rename...", "edit-rename"),
            ("Manage content...", "edit-rename"),
            ("Edit trackers...", "edit-rename"),
            ("Category", "view-categories"),
            ("Tags", "tags"),
            ("Automatic Torrent Management", ""),
            ("Torrent options...", "configure"),
            ("Download in sequential order", ""),
            ("Download first and last pieces first", ""),
            ("Force reannounce", "reannounce"),
            ("Open destination folder", "directory"),
            ("Queue", "queued"),
            ("Copy", "edit-copy"),
            ("Export .torrent...", "edit-copy"),
        ],
    )?;
    in_submenu(&menu, "Category", &[("New...", "list-add"), ("Reset", "edit-clear"), ("films", "view-categories")])?;
    in_submenu(&menu, "Tags", &[("Add...", "list-add"), ("Remove All", "edit-clear"), ("✓ a", "")])?;
    let queue =
        [("Move to top", "go-top"), ("Move up", "go-up"), ("Move down", "go-down"), ("Move to bottom", "go-bottom")];
    in_submenu(&menu, "Queue", &queue)?;
    let copy = [
        ("Name", "name"),
        ("Info hash v1", "hash"),
        ("Info hash v2", "hash"),
        ("Magnet link", "torrent-magnet"),
        ("Torrent ID", "help-about"),
        ("Comment", "edit-copy"),
        ("Content Path", "directory"),
    ];
    in_submenu(&menu, "Copy", &copy)?;

    // An entry that is off looks so, and the icon of the shared category leaves room for its mark.
    button(&menu, "Copy")?.emit_by_name::<()>("clicked", &[]);
    pause()?;
    assert!(!button(&menu, "Info hash v2")?.is_sensitive() && button(&menu, "Info hash v1")?.is_sensitive());
    button(&menu, "Copy")?.emit_by_name::<()>("clicked", &[]);
    button(&menu, "Category")?.emit_by_name::<()>("clicked", &[]);
    pause()?;
    let category = button(&menu, "films")?;
    let mark = children(&category).find_map(|part| part.first_child()).ok_or("no mark")?;
    assert_eq!(mark.css_name(), "radio");
    assert!(mark.is_mapped() && mark.state_flags().contains(gtk4::StateFlags::CHECKED));

    // The icons do not hold the menu once it is closed. GTK itself does so while a submenu is open.
    drop((category, mark));
    button(&menu, "Category")?.emit_by_name::<()>("clicked", &[]);
    pause()?;
    let closed = menu.downgrade();
    close(&menu)?;
    drop(menu);
    wait_for("the end of the menu", || closed.upgrade().is_none().then_some(()))?;
    main.window.destroy();
    Ok(())
}

/// Opens the menu of the tags.
fn tag_menu(main: &MainWindow) -> Result<PopoverMenu, Box<dyn std::error::Error>> {
    let (_, list) = section(main.sidebar(), "Tags")?;
    let row = list.row_at_index(2).ok_or("no tag")?;
    Ok(right_click(&list, &row)?)
}

pub fn the_sidebar_menu_shows_icons() -> Outcome {
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    let main = open(&settings)?;
    main.update(&session(false));
    pause()?;
    let menu = tag_menu(&main)?;
    expect(
        &menu,
        &[
            ("Add tag...", "list-add"),
            ("Remove tag", "edit-clear"),
            ("Remove unused tags", "edit-clear"),
            ("Start torrents", "torrent-start"),
            ("Force start torrents", "torrent-start-forced"),
            ("Stop torrents", "torrent-stop"),
            ("Remove torrents", "list-remove"),
        ],
    )?;
    close(&menu)?;
    main.window.destroy();
    Ok(())
}

pub fn the_icons_can_be_turned_off() -> Outcome {
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    let has_icons = |main: &MainWindow| -> Result<[bool; 2], Box<dyn std::error::Error>> {
        pause()?;
        let mut found = [false; 2];
        for (index, found) in found.iter_mut().enumerate() {
            let menu = if index == 0 { open_in_bar(main, "File")? } else { tag_menu(main)? };
            let entries = shown(&menu)?;
            assert!(entries.len() >= 3);
            *found = entries.iter().all(|(_, icon)| icon.is_some());
            assert_eq!(*found, entries.iter().any(|(_, icon)| icon.is_some()));
            close(&menu)?;
        }
        Ok(found)
    };
    settings.set(ENABLED, &false);
    let main = open(&settings)?;
    main.update(&session(false));
    assert_eq!(has_icons(&main)?, [false; 2]);
    // As in upstream, a change counts from the next start on.
    settings.set(ENABLED, &true);
    assert_eq!(has_icons(&main)?, [false; 2]);
    main.window.destroy();
    let main = open(&settings)?;
    main.update(&session(false));
    assert_eq!(has_icons(&main)?, [true; 2]);
    main.window.destroy();
    Ok(())
}
