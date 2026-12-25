//! Drives the widgets on a display of their own. GTK works on one thread only, so this has no harness.

use std::cell::{Cell, RefCell};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, ExitCode, Stdio};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use gtk4::{
    Button, CheckButton, ColumnView, ColumnViewColumn, DrawingArea, DropDown, DropTarget, EditableLabel, Entry,
    Expander, GestureClick, IconTheme, Image, Label, ListBox, ListBoxRow, ListView, Notebook, PopoverMenu,
    PositionType, ProgressBar, SortType, SpinButton, StringObject, TextView, TreeListRow, Widget, Window, gdk, gio,
    glib,
};
use mr_config::{Profile, ProfileOptions, SettingsStore, Utf8PathBuf};
use mr_core::{
    AddOptions, Addition, AnnounceStatus, CategoryOptions, Core, CoreConfig, DownloadPathOption, FileView, Identity,
    Log, LogKind, OperatingMode, PeerAddress, PeerView, QueueStep, SessionSettings, SessionView, ShareLimitAction,
    ShareLimits, ShareLimitsMode, StatusFilter, StopCondition, Tag, TorrentFilter, TorrentId, TorrentState,
    TorrentView, TrackerEndpoint, TrackerStatus, WatchedFolders,
};
use mr_desktop::{Desktop, Notifier, PowerAction};
use mr_engine::{
    AddParams, CreateRequest, FileEntry, InfoHashes, LoadLimits, Metadata, NewFile, TorrentFormat, TorrentStatus,
    TrackerSpec, create_torrent,
};
use mr_gui::{
    AddDialog, AddManager, Answer, ChosenLimits, Command as Asked, Contents, CreatorDialog, Edit, Favicons, FileList,
    Images, MainWindow, Notices, OptionsEngine, PatternFormat, Peer, PluginEngine, Priority, Question, RssEngine,
    SearchEngine, Sidebar, SpeedLimits, TorrentOptions, TransferList, follow_downloads, icons,
};
use mr_rss::Rss;
use mr_search::{SavedTab, SavedTabs, SearchJobs, SearchPlugins, SearchResult, TabStore};
use mr_webapi::{WebConfig, WebUi};

#[path = "widgets/appearance.rs"]
mod appearance;
#[path = "widgets/crash.rs"]
mod crash;
#[path = "widgets/dialogs.rs"]
mod dialogs;
#[path = "widgets/dialogs_language.rs"]
mod dialogs_language;
#[path = "widgets/feeds.rs"]
mod feeds;
#[path = "widgets/language.rs"]
mod language;
#[path = "widgets/loading.rs"]
mod loading;
#[path = "widgets/menu_icons.rs"]
mod menu_icons;
#[path = "widgets/options_language.rs"]
mod options_language;
#[path = "widgets/search_and_panel.rs"]
mod search_and_panel;
#[path = "widgets/visibility.rs"]
mod visibility;
#[path = "widgets/window_language.rs"]
mod window_language;

type Outcome = Result<(), Box<dyn std::error::Error>>;
type Test = fn() -> Outcome;
type OpenWindow<'a> = &'a dyn Fn(&str) -> Result<Window, Box<dyn std::error::Error>>;

const OFFLINE: &str = "[Network]\nPortForwardingEnabled=false\n\n[BitTorrent]\nSession\\InterfaceAddress=127.0.0.1\n\
    Session\\Port=0\nSession\\DHTEnabled=false\nSession\\LSDEnabled=false\n";

const INSIDE: &str = "MILLRACE_TEST_DISPLAY";
/// The file with the links that the browser was asked to open.
const LINKS: &str = "MILLRACE_TEST_LINKS";

fn main() -> ExitCode {
    let outcome = if std::env::var_os(INSIDE).is_some() { run_tests() } else { run_on_new_display() };
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

/// Runs this program again, because a process cannot safely change its own environment.
fn run_on_new_display() -> Outcome {
    let mut server = Command::new("Xvfb")
        .args(["-displayfd", "1", "-screen", "0", "1280x800x24"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut number = String::new();
    BufReader::new(server.stdout.take().ok_or("no output")?).read_line(&mut number)?;
    let desktop = tempfile::tempdir()?;
    add_browser(desktop.path())?;
    let status = Command::new(std::env::current_exe()?)
        .env(INSIDE, "1")
        .env(LINKS, desktop.path().join("links"))
        .env("XDG_DATA_HOME", desktop.path())
        .env("XDG_CONFIG_HOME", desktop.path())
        .env("DISPLAY", format!(":{}", number.trim()))
        .envs([
            ("GDK_BACKEND", "x11"),
            ("GSK_RENDERER", "cairo"),
            ("GTK_A11Y", "none"),
            ("GSETTINGS_BACKEND", "memory"),
        ])
        .status();
    server.kill()?;
    server.wait()?;
    let status = status?;
    if status.success() { Ok(()) } else { Err(format!("the widget tests failed: {status}").into()) }
}

/// Makes a program the browser and the file manager of the user that only writes down the links.
fn add_browser(folder: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let program = folder.join("browser");
    std::fs::write(&program, format!("#!/bin/sh\necho \"$1\" >>'{}'\n", folder.join("links").display()))?;
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755))?;
    std::fs::create_dir(folder.join("applications"))?;
    let types = "x-scheme-handler/http;x-scheme-handler/https;inode/directory;";
    let entry =
        format!("[Desktop Entry]\nType=Application\nName=Browser\nExec={} %u\nMimeType={types}\n", program.display());
    std::fs::write(folder.join("applications/browser.desktop"), entry)?;
    let defaults = "[Default Applications]\nx-scheme-handler/http=browser.desktop\nx-scheme-handler/https=browser.desktop\ninode/directory=browser.desktop\n";
    std::fs::write(folder.join("mimeapps.list"), defaults)
}

/// How often the browser got the link.
fn times_opened(link: &str) -> usize {
    let opened = std::env::var_os(LINKS).and_then(|file| std::fs::read_to_string(file).ok()).unwrap_or_default();
    opened.lines().filter(|line| *line == link).count()
}

/// Waits until the browser has got the link.
fn wait_for_link(link: &str) -> Outcome {
    let file = std::env::var_os(LINKS).ok_or("no browser")?;
    let is_open = || std::fs::read_to_string(&file).ok()?.lines().any(|line| line == link).then_some(());
    let opened = || std::fs::read_to_string(&file).unwrap_or_default();
    Ok(wait_for(link, is_open).map_err(|error| format!("{error}, only of:\n{}", opened()))?)
}

fn run_tests() -> Outcome {
    language::choose()?;
    gtk4::init()?;
    let tests: &[(&str, Test)] = &[
        ("every_icon_can_be_drawn", every_icon_can_be_drawn),
        ("the_sidebar_filters_the_list", the_sidebar_filters_the_list),
        ("a_new_order_does_not_scroll_the_list", a_new_order_does_not_scroll_the_list),
        ("the_cells_on_the_screen_show_their_torrents", the_cells_on_the_screen_show_their_torrents),
        ("the_sidebar_keeps_its_state", the_sidebar_keeps_its_state),
        ("trackers_get_the_icons_of_their_sites", trackers_get_the_icons_of_their_sites),
        ("the_window_sends_commands", the_window_sends_commands),
        ("the_window_asks_before_it_quits", the_window_asks_before_it_quits),
        ("the_menu_changes_the_selected_torrents", the_menu_changes_the_selected_torrents),
        ("the_menus_do_what_they_say", the_menus_do_what_they_say),
        ("the_columns_keep_their_layout", the_columns_keep_their_layout),
        ("the_window_starts_as_the_user_wants", the_window_starts_as_the_user_wants),
        ("the_rows_follow_the_options", the_rows_follow_the_options),
        ("the_panel_follows_the_selection", the_panel_follows_the_selection),
        ("the_panel_edits_trackers_peers_and_web_seeds", the_panel_edits_trackers_peers_and_web_seeds),
        ("the_panel_shows_files_and_speeds", the_panel_shows_files_and_speeds),
        ("the_log_shows_messages_and_peers", the_log_shows_messages_and_peers),
        ("searches_run_and_come_back", searches_run_and_come_back),
        ("feeds_can_be_read_and_changed", feeds_can_be_read_and_changed),
        ("the_warning_about_feeds_opens_the_options", feeds::the_warning_about_feeds_opens_the_options),
        ("the_feeds_keep_their_order", feeds::the_feeds_keep_their_order),
        ("options_change_only_what_was_touched", options_change_only_what_was_touched),
        ("the_options_reach_the_settings", the_options_reach_the_settings),
        ("a_file_can_be_previewed", a_file_can_be_previewed),
        ("the_sidebar_acts_on_what_it_shows", the_sidebar_acts_on_what_it_shows),
        ("categories_can_be_added_and_edited", categories_can_be_added_and_edited),
        ("dialogs_ask_before_they_act", dialogs_ask_before_they_act),
        ("files_can_be_chosen_and_renamed", files_can_be_chosen_and_renamed),
        ("the_add_dialog_collects_options", the_add_dialog_collects_options),
        ("every_field_of_the_add_dialog_counts", every_field_of_the_add_dialog_counts),
        ("the_manager_looks_after_its_dialogs", the_manager_looks_after_its_dialogs),
        ("the_window_acts_when_downloads_finish", the_window_acts_when_downloads_finish),
        ("statistics_and_speed_limits_open", statistics_and_speed_limits_open),
        ("the_toolbar_shows_icons_or_text", the_toolbar_shows_icons_or_text),
        ("lua_plugins_can_be_managed_and_run", lua_plugins_can_be_managed_and_run),
        ("search_results_can_be_filtered", search_and_panel::search_results_can_be_filtered),
        ("search_results_have_a_menu", search_and_panel::search_results_have_a_menu),
        ("searches_ask_the_chosen_plugins", search_and_panel::searches_ask_the_chosen_plugins),
        ("the_search_follows_its_options", search_and_panel::the_search_follows_its_options),
        ("search_tabs_have_a_menu", search_and_panel::search_tabs_have_a_menu),
        ("search_tabs_can_be_moved_and_closed", search_and_panel::search_tabs_can_be_moved_and_closed),
        (
            "a_search_result_cannot_open_a_file_of_the_user",
            search_and_panel::a_search_result_cannot_open_a_file_of_the_user,
        ),
        (
            "the_window_remembers_its_state_as_upstream_does",
            search_and_panel::the_window_remembers_its_state_as_upstream_does,
        ),
        ("the_window_opens_as_it_was_left", search_and_panel::the_window_opens_as_it_was_left),
        ("files_are_dragged_if_the_user_wants", search_and_panel::files_are_dragged_if_the_user_wants),
        ("search_plugins_come_from_files_and_links", search_and_panel::search_plugins_come_from_files_and_links),
        ("lua_plugins_come_from_files", search_and_panel::lua_plugins_come_from_files),
        ("the_panel_has_menus", search_and_panel::the_panel_has_menus),
        ("the_files_have_a_menu", search_and_panel::the_files_have_a_menu),
        ("the_preview_lists_files", search_and_panel::the_preview_lists_files),
        ("the_desktop_opens_files_and_pages", search_and_panel::the_desktop_opens_files_and_pages),
        ("the_creator_writes_what_was_filled_in", dialogs::the_creator_writes_what_was_filled_in),
        (
            "the_creator_remembers_its_fields_as_upstream_does",
            dialogs::the_creator_remembers_its_fields_as_upstream_does,
        ),
        ("the_options_of_the_window_have_upstreams_keys", dialogs::the_options_of_the_window_have_upstreams_keys),
        ("every_torrent_option_reaches_the_torrents", dialogs::every_torrent_option_reaches_the_torrents),
        ("small_dialogs_keep_what_they_are_told", dialogs::small_dialogs_keep_what_they_are_told),
        ("addresses_can_be_taken_off_their_lists", dialogs::addresses_can_be_taken_off_their_lists),
        ("cookies_can_be_edited_and_versions_copied", dialogs::cookies_can_be_edited_and_versions_copied),
        ("the_text_dialog_grows_with_its_text", dialogs::the_text_dialog_grows_with_its_text),
        ("the_crash_dialog_shows_the_report", crash::the_crash_dialog_shows_the_report),
        ("the_user_sees_how_many_torrents_are_back", loading::the_user_sees_how_many_torrents_are_back),
        ("the_menu_bar_shows_icons", menu_icons::the_menu_bar_shows_icons),
        ("the_torrent_menu_shows_icons", menu_icons::the_torrent_menu_shows_icons),
        ("the_sidebar_menu_shows_icons", menu_icons::the_sidebar_menu_shows_icons),
        ("the_icons_can_be_turned_off", menu_icons::the_icons_can_be_turned_off),
        ("the_window_hides_in_the_notification_area", visibility::the_window_hides_in_the_notification_area),
        ("the_window_can_be_locked", visibility::the_window_can_be_locked),
        ("the_color_scheme_follows_its_setting", appearance::the_color_scheme_follows_its_setting),
        ("icons_come_from_the_desktop_or_the_theme", appearance::icons_come_from_the_desktop_or_the_theme),
        ("the_window_speaks_the_language_of_the_user", window_language::the_window_speaks_the_language_of_the_user),
        ("a_theme_colors_the_window", appearance::a_theme_colors_the_window),
        ("the_dialogs_speak_the_language_of_the_user", dialogs_language::the_dialogs_speak_the_language_of_the_user),
        ("the_options_speak_the_language_of_the_user", options_language::the_options_speak_the_language_of_the_user),
        ("the_theme_dialog_saves_colors_and_icons", appearance::the_theme_dialog_saves_colors_and_icons),
    ];
    // A panic would otherwise wait forever for the session of its test.
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        report(panic);
        std::process::exit(101);
    }));
    let only = std::env::var("MILLRACE_TEST_ONLY").ok();
    let opened = note_windows();
    let mut passed = 0;
    for (name, test) in tests.iter().filter(|(name, _)| only.as_deref().is_none_or(|only| only == *name)) {
        test().and_then(|()| closed_windows_are_freed(&opened)).map_err(|error| format!("{name}: {error}"))?;
        println!("test {name} ... ok");
        passed += 1;
    }
    if passed == 0 {
        return Err("no test has this name".into());
    }
    println!("test result: ok. {passed} passed");
    Ok(())
}

type Opened = Rc<RefCell<Vec<glib::WeakRef<Window>>>>;

/// Lists every window that opens.
fn note_windows() -> Opened {
    let opened = Opened::default();
    let list = Rc::clone(&opened);
    Window::toplevels().connect_items_changed(move |windows, position, _, added| {
        let added = (position..position + added).filter_map(|index| windows.item(index).and_downcast::<Window>());
        list.borrow_mut().extend(added.map(|window| window.downgrade()));
    });
    opened
}

/// GTK 4.14 crashes when a dialog that is closed but still held goes after its parent.
fn closed_windows_are_freed(opened: &Opened) -> Outcome {
    let held = || -> Vec<String> {
        let windows = Window::toplevels();
        let is_open = |window: &Window| windows.iter::<glib::Object>().flatten().any(|open| open == *window);
        let known = opened.borrow();
        let left = known.iter().filter_map(glib::WeakRef::upgrade).filter(|window| !is_open(window));
        left.map(|window| window.title().unwrap_or_default().into()).collect()
    };
    wait_for("the end of closed windows", || held().is_empty().then_some(()))
        .map_err(|error| format!("{error}, still held: {:?}", held()))?;
    opened.borrow_mut().clear();
    Ok(())
}

/// A runtime that stops waiting. After an error the session of the test still runs, and its threads never end.
struct TestRuntime(Option<tokio::runtime::Runtime>);

impl TestRuntime {
    fn new() -> std::io::Result<Self> {
        tokio::runtime::Runtime::new().map(|runtime| Self(Some(runtime)))
    }
}

impl std::ops::Deref for TestRuntime {
    type Target = tokio::runtime::Runtime;

    fn deref(&self) -> &Self::Target {
        self.0.as_ref().expect("only drop takes it")
    }
}

impl Drop for TestRuntime {
    fn drop(&mut self) {
        if let Some(runtime) = self.0.take() {
            runtime.shutdown_timeout(Duration::from_secs(10));
        }
    }
}

fn torrent(number: u8, change: impl FnOnce(&mut TorrentView)) -> TorrentView {
    let hashes = InfoHashes { has_v1: true, v1: [number; 20], ..InfoHashes::default() };
    let mut torrent = TorrentView {
        id: TorrentId::new(&hashes),
        hashes,
        name: format!("torrent {number}"),
        state: TorrentState::Downloading,
        progress: 0.0,
        category: String::new(),
        tags: Default::default(),
        save_path: "/downloads".into(),
        download_path: "".into(),
        location: "".into(),
        comment: String::new(),
        is_auto_tmm: false,
        is_stopped: false,
        is_forced: false,
        was_finished: false,
        stop_condition: StopCondition::None,
        share_limits: ShareLimits::default(),
        effective_share_limits: ShareLimits::default(),
        download_limit: 0,
        upload_limit: 0,
        eta: 0,
        creator: String::new(),
        creation_date: 0,
        trackers: Arc::default(),
        url_seeds: Arc::default(),
        has_first_last_piece_priority: false,
        files: Arc::default(),
        metadata: None,
        error: None,
        status: TorrentStatus::default(),
    };
    change(&mut torrent);
    torrent
}

fn view(torrents: Vec<TorrentView>) -> SessionView {
    let tags = torrents.iter().flat_map(|torrent| torrent.tags.clone()).collect();
    let torrents = torrents.into_iter().map(|torrent| (torrent.id, Arc::new(torrent))).collect();
    SessionView { torrents, tags: Arc::new(tags), ..SessionView::default() }
}

fn find<T: IsA<Widget>>(parent: &Widget, wanted: &dyn Fn(&T) -> bool) -> Option<T> {
    if let Some(found) = parent.downcast_ref::<T>().filter(|widget| wanted(widget)) {
        return Some(found.clone());
    }
    std::iter::successors(parent.first_child(), |child| child.next_sibling()).find_map(|child| find(&child, wanted))
}

fn all<T: IsA<Widget>>(parent: &Widget, found: &mut Vec<T>) {
    if let Some(widget) = parent.downcast_ref::<T>() {
        return found.push(widget.clone());
    }
    std::iter::successors(parent.first_child(), |child| child.next_sibling()).for_each(|child| all(&child, found));
}

fn section(sidebar: &Sidebar, title: &str) -> Result<(Expander, ListBox), String> {
    let is_wanted = |expander: &Expander| expander.label().as_deref() == Some(title);
    let expander = find::<Expander>(sidebar.widget.upcast_ref(), &is_wanted).ok_or("no such section")?;
    let list = expander.child().and_then(|child| child.downcast::<ListBox>().ok()).ok_or("no list")?;
    Ok((expander, list))
}

fn texts(list: &ListBox) -> Vec<String> {
    let rows = (0..).map_while(|index| list.row_at_index(index));
    let text = |row: ListBoxRow| Some(row.child()?.last_child()?.downcast::<Label>().ok()?.text().to_string());
    rows.filter_map(text).collect()
}

fn choose(sidebar: &Sidebar, title: &str, text: &str) -> Result<(), String> {
    let (_, list) = section(sidebar, title)?;
    let index = texts(&list).iter().position(|shown| shown == text).ok_or_else(|| format!("no row {text}"))?;
    list.select_row(list.row_at_index(i32::try_from(index).map_err(|error| error.to_string())?).as_ref());
    Ok(())
}

fn settings(folder: &tempfile::TempDir) -> Result<Arc<SettingsStore>, Box<dyn std::error::Error>> {
    let path = Utf8PathBuf::try_from(folder.path().join("Millrace.conf"))?;
    Ok(Arc::new(SettingsStore::open(path)?))
}

fn every_icon_can_be_drawn() -> Outcome {
    let display = gdk::Display::default().ok_or("no display")?;
    icons::install(&display)?;
    let theme = IconTheme::for_display(&display);
    for icon in ["list-add", "connected", "flag-de"] {
        assert!(theme.has_icon(&icons::name(icon)), "{icon}");
    }
    // This fails without the loader for SVG files, which is a package of its own.
    let folder = format!("{}/scalable/actions/", icons::RESOURCES);
    let names = gio::resources_enumerate_children(&folder, gio::ResourceLookupFlags::NONE)?;
    assert!(names.len() > 300, "{}", names.len());
    for name in names {
        let data = gio::resources_lookup_data(&format!("{folder}{name}"), gio::ResourceLookupFlags::NONE)?;
        gdk::Texture::from_bytes(&data).map_err(|error| format!("{name}: {error}"))?;
    }
    Ok(())
}

fn a_new_order_does_not_scroll_the_list() -> Outcome {
    let folder = tempfile::tempdir()?;
    let list = TransferList::new(&settings(&folder)?);
    let window = Window::builder().default_width(1000).default_height(300).child(&list.widget).build();
    window.present();
    // The speeds of all torrents turn around, so the first one becomes the last.
    let speeds = |speed: fn(u8) -> i32| {
        view(
            (1..=200)
                .map(|number| torrent(number, |torrent| torrent.status.download_payload_rate = speed(number)))
                .collect(),
        )
    };
    list.update(&speeds(|number| i32::from(number) * 10_000));
    let columns = list.table.columns();
    let speed = columns.iter::<ColumnViewColumn>().flatten().find(|column| column.id().as_deref() == Some("DownSpeed"));
    list.table.sort_by_column(Some(&speed.ok_or("no such column")?), SortType::Descending);
    let scroll = list.widget.vadjustment();
    wait_for("a long list", || (scroll.upper() > scroll.page_size() * 4.0).then_some(()))?;
    pause()?;
    for place in [0.0, 1000.0] {
        scroll.set_value(place);
        pause()?;
        for speed in [|number| 3_000_000 - i32::from(number) * 10_000, |number| i32::from(number) * 10_000] {
            let first = list.shown().first().copied();
            list.update(&speeds(speed));
            pause()?;
            assert_ne!(list.shown().first().copied(), first);
            assert_eq!(scroll.value(), place);
        }
    }
    window.destroy();
    Ok(())
}

/// The list fills a cell only once it is needed, so an old text could stay after a sort, a jump or an update.
fn the_cells_on_the_screen_show_their_torrents() -> Outcome {
    let folder = tempfile::tempdir()?;
    let list = TransferList::new(&settings(&folder)?);
    let window = Window::builder().default_width(1000).default_height(300).child(&list.widget).build();
    window.present();
    let named = |prefix: &str| {
        let name = |number| torrent(number, |torrent| torrent.name = format!("{prefix} {number}"));
        view((1..=250).map(name).collect())
    };
    list.update(&named("old"));
    let scroll = list.widget.vadjustment();
    wait_for("a long list", || (scroll.upper() > scroll.page_size() * 4.0).then_some(()))?;
    let check = |prefix: &str| -> Outcome {
        pause()?;
        let mut labels = Vec::new();
        all::<Label>(list.table.upcast_ref(), &mut labels);
        let mut cells: Vec<_> = labels
            .iter()
            .filter(|label| label.is_mapped() && label.text().starts_with(prefix))
            .filter_map(|label| Some((label.compute_bounds(&list.table)?.y(), label.text().to_string())))
            .collect();
        cells.sort_by(|left, right| left.0.total_cmp(&right.0));
        let cells: Vec<_> = cells.into_iter().map(|(_, text)| text).collect();
        let names: Vec<_> = list.shown().into_iter().filter_map(|id| list.name(id)).collect();
        assert!(cells.len() >= 5, "{cells:?}");
        assert!(names.windows(cells.len()).any(|names| names == cells), "{cells:?}");
        // The place on the screen tells which rows these are.
        let first = (scroll.value() / scroll.upper() * names.len() as f64) as usize;
        let found = names.iter().position(|name| *name == cells[0]).ok_or("no such torrent")?;
        assert!(found.abs_diff(first) <= 5, "{found} instead of {first}");
        Ok(())
    };
    check("old")?;
    let columns = list.table.columns();
    let name = columns.iter::<ColumnViewColumn>().flatten().find(|column| column.id().as_deref() == Some("Name"));
    let name = name.ok_or("no such column")?;
    for order in [SortType::Ascending, SortType::Descending] {
        list.table.sort_by_column(Some(&name), order);
        check("old")?;
        for step in [40.0, 40.0, 3000.0, -500.0] {
            scroll.set_value(scroll.value() + step);
            check("old")?;
        }
    }
    // Rows near the screen are built already, and have to take over the new names as well.
    list.update(&named("new"));
    check("new")?;
    for step in [200.0, 1500.0] {
        scroll.set_value(scroll.value() + step);
        check("new")?;
    }
    window.destroy();
    Ok(())
}

fn the_sidebar_filters_the_list() -> Outcome {
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    let list = Rc::new(TransferList::new(&settings));
    let shown = Rc::clone(&list);
    let sidebar = Sidebar::new(settings, move |filter| shown.set_filter(filter.clone()));
    let content = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    content.append(&sidebar.widget);
    content.append(&list.widget);
    let window = Window::builder().default_width(1000).default_height(600).child(&content).build();
    window.present();

    let stopped = |torrent: &mut TorrentView| torrent.is_stopped = true;
    let tagged = |torrent: &mut TorrentView| torrent.tags.extend(Tag::new("linux"));
    let first = view(vec![torrent(1, |_| ()), torrent(2, stopped), torrent(3, tagged)]);
    let update = |view: &SessionView| {
        list.update(view);
        sidebar.update(view);
        while glib::MainContext::default().iteration(false) {}
    };
    let count = || list.table.model().map_or(0, |model| model.n_items());
    update(&first);
    assert_eq!(count(), 3);
    assert_eq!(texts(&section(&sidebar, "Tags")?.1), ["All (3)", "Untagged (2)", "linux (1)"]);

    choose(&sidebar, "Status", "Running (2)")?;
    assert_eq!(count(), 2);
    choose(&sidebar, "Tags", "linux (1)")?;
    assert_eq!(count(), 1);

    // A torrent that no longer matches leaves the list, and the counts follow.
    update(&view(vec![
        torrent(1, |_| ()),
        torrent(2, stopped),
        torrent(3, |torrent| {
            tagged(torrent);
            stopped(torrent);
        }),
    ]));
    assert_eq!(count(), 0);
    assert!(texts(&section(&sidebar, "Status")?.1).contains(&"Running (1)".to_owned()));

    // Without its tag the selection has nowhere to go but the first row.
    update(&view(vec![torrent(1, |_| ()), torrent(2, stopped)]));
    assert_eq!(sidebar.filter(), TorrentFilter { status: StatusFilter::Running, ..TorrentFilter::default() });
    assert_eq!(count(), 1);

    section(&sidebar, "Status")?.0.set_expanded(false);
    assert_eq!(count(), 2);
    window.destroy();
    Ok(())
}

/// A square of 16 pixels, as Windows stores icons.
fn windows_icon() -> Vec<u8> {
    let bitmap_size: u32 = 40 + 16 * 16 * 4 + 16 * 4;
    let mut icon = vec![0, 0, 1, 0, 1, 0, 16, 16, 0, 0, 1, 0, 32, 0];
    icon.extend([bitmap_size, 22, 40, 16, 32].map(u32::to_le_bytes).concat());
    icon.extend([1, 0, 32, 0]);
    icon.extend([0; 24]);
    icon.extend([200, 100, 50, 255].repeat(16 * 16));
    icon.extend([0; 16 * 4]);
    icon
}

fn trackers_get_the_icons_of_their_sites() -> Outcome {
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    let sidebar = Sidebar::new(Arc::clone(&settings), |_| ());
    let of = |urls: &'static [&str]| {
        torrent(1, |torrent| {
            let trackers = urls.iter().map(|url| TrackerStatus { url: (*url).to_owned(), ..TrackerStatus::default() });
            torrent.trackers = trackers.collect();
        })
    };
    let first =
        view(vec![of(&["http://a.site.example/", "udp://b.site.example:1", "http://10.0.0.1/", "http://none/"])]);
    sidebar.update(&first);
    let square = glib::Bytes::from_static(&[255; 4]);
    let png = gdk::MemoryTexture::new(1, 1, gdk::MemoryFormat::R8g8b8a8, &square, 4).save_to_png_bytes().to_vec();
    let urls: Rc<RefCell<Vec<String>>> = Rc::default();
    let asked = Rc::clone(&urls);
    let favicons = Favicons::new(Arc::clone(&settings), move |url| {
        let answer = match url.as_str() {
            "http://site.example/favicon.ico" => Some(b"<html>".to_vec()),
            "http://site.example/favicon.png" => Some(png.clone()),
            "http://10.0.0.1/favicon.ico" => Some(windows_icon()),
            _ => None,
        };
        asked.borrow_mut().push(url);
        Box::pin(std::future::ready(answer))
    });
    let has_icon = |sidebar: &Sidebar| -> Result<Vec<bool>, String> {
        let list = section(sidebar, "Trackers")?.1;
        let rows = (0..).map_while(|index| list.row_at_index(index)).skip(5);
        let images = rows.filter_map(|row| row.child()?.first_child()?.downcast::<Image>().ok());
        Ok(images.map(|image| image.paintable().is_some()).collect())
    };

    favicons.update(&sidebar);
    pause()?;
    assert!(urls.borrow().is_empty());
    settings.set("GUI/DownloadTrackerFavicon", &true);
    favicons.update(&sidebar);
    favicons.update(&sidebar);
    pause()?;
    let mut asked = urls.take();
    asked.sort();
    let expected = ["10.0.0.1/favicon.ico", "none/favicon.ico", "none/favicon.png"];
    let expected = [&expected[..], &["site.example/favicon.ico", "site.example/favicon.png"]].concat();
    assert_eq!(asked, expected.iter().map(|url| format!("http://{url}")).collect::<Vec<_>>());
    assert_eq!(
        texts(&section(&sidebar, "Trackers")?.1)[5..],
        ["10.0.0.1 (1)", "a.site.example (1)", "b.site.example (1)", "none (1)"]
    );
    assert_eq!(has_icon(&sidebar)?, [true, true, true, false]);

    // Another tracker of a known site has the icon at once.
    sidebar.update(&view(vec![of(&["http://c.site.example/", "http://none/"])]));
    assert_eq!(has_icon(&sidebar)?, [true, false]);
    favicons.update(&sidebar);
    assert!(urls.borrow().is_empty());
    Ok(())
}

fn the_window_sends_commands() -> Outcome {
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    let commands: Rc<RefCell<Vec<Asked>>> = Rc::default();
    let sent = Rc::clone(&commands);
    let session_settings = SessionSettings::new(Arc::clone(&settings), "/downloads".into());
    let main = MainWindow::new(Arc::clone(&settings), session_settings, move |command| sent.borrow_mut().push(command));
    main.window.present();
    let mut session = view(vec![torrent(1, |_| ()), torrent(2, |_| ())]);
    let ids: Vec<TorrentId> = session.torrents.keys().copied().collect();
    main.update(&session);
    let run = |action: &str| main.window.activate_action(&format!("win.{action}"), None);
    let model = main.list().table.model().ok_or("no model")?;

    // Without a selection there is nothing to ask for.
    model.unselect_all();
    run("start")?;
    assert!(commands.borrow().is_empty());
    model.select_all();
    run("start")?;
    run("stop")?;
    // There is no queue, and the session is not paused.
    let _ = run("queue-top");
    let _ = run("resume-session");
    run("pause-session")?;
    let start = Asked::Start(ids.clone(), OperatingMode::AutoManaged);
    assert_eq!(commands.take(), [start, Asked::Stop(ids.clone()), Asked::PauseSession]);

    (session.status.is_queueing, session.status.is_paused) = (true, true);
    main.update(&session);
    run("queue-top")?;
    run("resume-session")?;
    assert_eq!(commands.take(), [Asked::MoveInQueue(ids, QueueStep::Top), Asked::ResumeSession]);
    assert!(main.window.title().is_some_and(|title| title.starts_with("[PAUSED] Millrace")));

    let entry = find::<Entry>(main.window.upcast_ref(), &|_| true).ok_or("no filter field")?;
    entry.set_text("^torrent 2");
    assert_eq!(model.n_items(), 0);
    run("regex")?;
    assert_eq!(model.n_items(), 1);
    let has_hashes = |choice: &DropDown| {
        let model = choice.model().and_downcast::<gtk4::StringList>();
        model.is_some_and(|model| model.string(2).as_deref() == Some("Info Hash v1"))
    };
    let filter_by = find::<DropDown>(main.window.upcast_ref(), &has_hashes).ok_or("no choice of the column")?;
    entry.set_text("0202");
    assert_eq!(model.n_items(), 0);
    filter_by.set_selected(2);
    assert_eq!(model.n_items(), 1);
    run("toolbar")?;
    assert_eq!(model.n_items(), 2);
    assert!(!settings.get("Preferences/General/ToolbarDisplayed", true));
    assert!(settings.get("TransferList/UseRegexAsFilteringPattern", false));
    main.window.destroy();
    Ok(())
}

fn the_window_asks_before_it_quits() -> Outcome {
    const QUESTION: &str = "Exiting Millrace";
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    let quits = Rc::new(Cell::new(0));
    let new_window = || {
        let (counted, session_settings) = (Rc::clone(&quits), SessionSettings::new(Arc::clone(&settings), "/d".into()));
        MainWindow::new(Arc::clone(&settings), session_settings, move |command| {
            assert_eq!(command, Asked::Quit);
            counted.set(counted.get() + 1);
        })
    };
    let main = new_window();
    main.window.present();
    main.update(&view(vec![torrent(1, |_| ())]));
    main.window.close();
    assert_eq!((quits.take(), window_with(QUESTION).is_none()), (1, true));

    main.update(&view(vec![torrent(1, |_| ()), torrent(2, |torrent| torrent.status.upload_payload_rate = 1)]));
    let answer = |answer: &str| -> Outcome {
        click(&wait_for(QUESTION, || window_with(QUESTION))?, answer)?;
        while glib::MainContext::default().iteration(false) {}
        Ok(())
    };
    main.window.close();
    // A second request does not ask twice.
    main.window.activate_action("win.quit", None)?;
    answer("_No")?;
    assert_eq!((quits.take(), window_with(QUESTION).is_none()), (0, true));
    main.window.activate_action("win.quit", None)?;
    answer("_Yes")?;
    assert_eq!((quits.take(), settings.get("Preferences/General/ExitConfirm", true)), (1, true));
    main.window.close();
    answer("_Always Yes")?;
    assert_eq!((quits.take(), settings.get("Preferences/General/ExitConfirm", true)), (1, false));
    main.window.close();
    assert_eq!((quits.take(), window_with(QUESTION).is_none()), (1, true));

    main.window.set_default_size(900, 640);
    main.window.destroy();
    let next = new_window();
    assert_eq!((next.window.default_size(), next.window.is_maximized()), ((900, 640), false));
    settings.set("GUI/Layout/MainWindow", &r#"{"width":800,"height":600,"maximized":true}"#.to_owned());
    let maximized = new_window();
    assert_eq!((maximized.window.default_size(), maximized.window.is_maximized()), ((800, 600), true));
    next.window.destroy();
    maximized.window.destroy();
    Ok(())
}

fn the_menu_changes_the_selected_torrents() -> Outcome {
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    let commands: Rc<RefCell<Vec<Asked>>> = Rc::default();
    let sent = Rc::clone(&commands);
    let session_settings = SessionSettings::new(Arc::clone(&settings), "/downloads".into());
    let main = MainWindow::new(Arc::clone(&settings), session_settings, move |command| sent.borrow_mut().push(command));
    main.window.present();
    let trackers = |urls: &[(&str, u8)]| {
        let status = |(url, tier): &(&str, u8)| TrackerStatus {
            url: (*url).to_owned(),
            tier: *tier,
            ..TrackerStatus::default()
        };
        urls.iter().map(status).collect::<Arc<[_]>>()
    };
    let session = view(vec![
        torrent(1, |torrent| {
            torrent.trackers = trackers(&[("http://a/", 0), ("http://b/", 1)]);
            torrent.comment = "first".to_owned();
        }),
        torrent(2, |torrent| torrent.trackers = trackers(&[("http://a/", 0), ("http://b/", 0)])),
    ]);
    let ids: Vec<TorrentId> = session.torrents.keys().copied().collect();
    main.update(&session);
    let model = main.list().table.model().ok_or("no model")?;
    let run = |action: &str, target: Option<glib::Variant>| {
        main.window.activate_action(&format!("torrent.{action}"), target.as_ref())
    };
    let edits = || -> Vec<Edit> {
        let edit = |command| match command {
            Asked::Edit(changed, edit) => {
                assert_eq!(changed, main.list().selected());
                edit
            }
            other => panic!("{other:?}"),
        };
        commands.take().into_iter().map(edit).collect()
    };
    let answer = |question: &str, answer: &str| -> Outcome {
        click(&wait_for(question, || window_with(question))?, answer)?;
        while glib::MainContext::default().iteration(false) {}
        Ok(())
    };

    model.unselect_all();
    run("reannounce", None)?;
    assert!(commands.borrow().is_empty());
    model.select_all();
    for (action, target) in [("sequential", true), ("first-last", false), ("super-seeding", true), ("auto-tmm", false)]
    {
        run(action, Some(target.to_variant()))?;
    }
    let expected = [Edit::Sequential(true), Edit::FirstLast(false), Edit::SuperSeeding(true), Edit::AutoTmm(false)];
    assert_eq!(edits(), expected);
    run("category", Some("films".to_variant()))?;
    run("reset-category", None)?;
    run("add-tag", Some("new".to_variant()))?;
    run("reannounce", None)?;
    let tag = |name: &str| Tag::new(name).ok_or("a bad tag");
    let categories = ["films", ""].map(|name| Edit::Category(name.to_owned()));
    let others = [Edit::AddTags(vec![tag("new")?]), Edit::Reannounce];
    assert_eq!(edits(), [&categories[..], &others[..]].concat());

    // These may do harm, so they ask.
    run("auto-tmm", Some(true.to_variant()))?;
    answer("Enable automatic torrent management", "Yes")?;
    run("recheck", None)?;
    answer("Recheck confirmation", "No")?;
    run("clear-tags", None)?;
    answer("Remove All Tags", "Yes")?;
    assert_eq!(edits(), [Edit::AutoTmm(true), Edit::ClearTags]);
    settings.set("Preferences/Advanced/confirmTorrentRecheck", &false);
    run("recheck", None)?;
    settings.set("Preferences/Advanced/confirmRemoveAllTags", &false);
    run("clear-tags", None)?;
    assert_eq!(edits(), [Edit::Recheck, Edit::ClearTags]);

    run("add-tags", None)?;
    let adding = dialog("Add tags").ok_or("no dialog for tags")?;
    find::<Entry>(adding.upcast_ref(), &|_| true).ok_or("no entry")?.set_text("a, b,");
    click(&adding, "OK")?;
    assert_eq!(edits(), [Edit::AddTags(vec![tag("a")?, tag("b")?])]);

    // Only the tracker that both have in the same tier.
    run("edit-trackers", None)?;
    let editing = dialog("Edit trackers").ok_or("no dialog for trackers")?;
    let buffer = find::<TextView>(editing.upcast_ref(), &|_| true).ok_or("no text")?.buffer();
    assert_eq!(buffer.text(&buffer.start_iter(), &buffer.end_iter(), false), "http://a/\n");
    buffer.set_text("http://a/\n\nhttp://c/");
    click(&editing, "OK")?;
    let spec = |url: &str, tier| TrackerSpec { url: url.to_owned(), tier };
    assert_eq!(edits(), [Edit::Trackers(vec![spec("http://a/", 0), spec("http://c/", 1)])]);

    let copied = || -> Result<String, String> {
        let clipboard = main.window.clipboard();
        let text = glib::MainContext::default().block_on(clipboard.read_text_future());
        text.map_err(|error| error.to_string())?.map(String::from).ok_or_else(|| "nothing copied".to_owned())
    };
    run("copy-id", None)?;
    let selected = main.list().selected();
    assert_eq!(copied()?, selected.iter().map(ToString::to_string).collect::<Vec<_>>().join("\n"));
    run("copy-comment", None)?;
    assert_eq!(copied()?, "first");

    // A new name needs a single torrent.
    run("rename", None)?;
    assert!(dialog("Rename").is_none());
    let position = selected.iter().position(|id| *id == ids[0]).ok_or("not in the list")?;
    model.select_item(u32::try_from(position)?, true);
    run("rename", None)?;
    let renaming = dialog("Rename").ok_or("no dialog for the name")?;
    find::<Entry>(renaming.upcast_ref(), &|_| true).ok_or("no entry")?.set_text("other");
    click(&renaming, "OK")?;
    assert_eq!(edits(), [Edit::Name("other".to_owned())]);

    // A right click selects the row under it and opens the menu.
    let table = &main.list().table;
    let is_other = |label: &Label| label.text() == "torrent 2";
    let cell = wait_for("the row", || find::<Label>(table.upcast_ref(), &is_other))?;
    let point = cell.compute_point(table, &gtk4::graphene::Point::new(2.0, 2.0)).ok_or("not in the table")?;
    let controllers = table.observe_controllers();
    let clicks = controllers.iter::<glib::Object>().flatten().filter_map(|found| found.downcast::<GestureClick>().ok());
    let click = clicks.filter(|click| click.button() == gdk::BUTTON_SECONDARY).last().ok_or("no right click")?;
    click.emit_by_name::<()>("pressed", &[&1_i32, &f64::from(point.x()), &f64::from(point.y())]);
    assert_eq!(main.list().selected(), [ids[1]]);
    let menu = wait_for("the menu", || find::<PopoverMenu>(main.window.upcast_ref(), &|menu| menu.is_visible()))?;
    menu.popdown();
    while glib::MainContext::default().iteration(false) {}
    model.select_item(u32::try_from(position)?, true);

    // The enter key and a double click stop a torrent that is not finished.
    let activate = || main.list().table.emit_by_name::<()>("activate", &[&0_u32]);
    activate();
    assert_eq!(commands.take(), [Asked::Stop(vec![ids[0]])]);

    // The user can choose something else, with upstream's numbers.
    settings.set("Preferences/Downloads/DblClOnTorDl", &3);
    activate();
    pause()?;
    assert!(commands.take().is_empty() && dialog("Torrent Options").is_none());
    settings.set("Preferences/Downloads/DblClOnTorDl", &4);
    activate();
    wait_for("the options of the torrent", || dialog("Torrent Options"))?.close();
    wait_for("their end", || dialog("Torrent Options").is_none().then_some(()))?;
    // A finished torrent has a choice of its own.
    let mut finished = (*session.torrents[&ids[0]]).clone();
    finished.status.state = 5;
    let mut session = session.clone();
    session.torrents.insert(ids[0], Arc::new(finished));
    main.update(&session);
    settings.set("Preferences/Downloads/DblClOnTorFn", &0);
    activate();
    assert_eq!(commands.take(), [Asked::Stop(vec![ids[0]])]);
    main.window.destroy();
    Ok(())
}

/// The action of a menu entry and its target, by the label.
fn menu_action(menu: &gio::MenuModel, wanted: &str) -> Option<(String, Option<glib::Variant>)> {
    (0..menu.n_items()).find_map(|index| {
        let text = |name| menu.item_attribute_value(index, name, None).and_then(|text| text.get::<String>());
        if text("label").as_deref() == Some(wanted)
            && let Some(action) = text("action")
        {
            return Some((action, menu.item_attribute_value(index, "target", None)));
        }
        ["section", "submenu"].iter().find_map(|link| menu_action(&menu.item_link(index, link)?, wanted))
    })
}

/// Does what a click on the entry does.
fn choose_entry(menu: &gio::MenuModel, owner: &impl IsA<Widget>, label: &str) -> Outcome {
    let (action, target) = menu_action(menu, label).ok_or_else(|| format!("no entry {label}"))?;
    owner.activate_action(&action, target.as_ref()).map_err(|error| format!("{label}: {error}"))?;
    Ok(())
}

/// The menu of a right click in the middle of `target`, which is somewhere in `clicked`.
fn context_menu(clicked: &impl IsA<Widget>, target: &impl IsA<Widget>) -> Result<gio::MenuModel, String> {
    let bounds = target.compute_bounds(clicked).ok_or("not in the widget")?;
    context_menu_at(clicked, bounds.x() + bounds.width() / 2.0, bounds.y() + bounds.height() / 2.0)
}

fn context_menu_at(clicked: &impl IsA<Widget>, x: f32, y: f32) -> Result<gio::MenuModel, String> {
    let clicks = clicked.observe_controllers().iter::<glib::Object>().flatten().collect::<Vec<_>>();
    let mut clicks = clicks.into_iter().filter_map(|found| found.downcast::<GestureClick>().ok());
    let click = clicks.find(|click| click.button() == gdk::BUTTON_SECONDARY).ok_or("no right click")?;
    click.emit_by_name::<()>("pressed", &[&1_i32, &f64::from(x), &f64::from(y)]);
    let window = clicked.root().ok_or("no window")?;
    let is_open = |menu: &PopoverMenu| menu.is_visible();
    let menu = find::<PopoverMenu>(window.upcast_ref(), &is_open).ok_or("no menu")?;
    let entries = menu.menu_model().ok_or("no entries")?;
    menu.popdown();
    while glib::MainContext::default().iteration(false) {}
    Ok(entries)
}

/// What a widget looks like.
fn pixels(widget: &impl IsA<Widget>) -> Result<Vec<u8>, String> {
    let (width, height) = (widget.width(), widget.height());
    let snapshot = gtk4::Snapshot::new();
    gtk4::WidgetPaintable::new(Some(widget)).snapshot(&snapshot, width.into(), height.into());
    let node = snapshot.to_node().ok_or("nothing is drawn")?;
    let texture = widget.native().and_then(|native| native.renderer()).ok_or("no renderer")?.render_texture(node, None);
    let stride = usize::try_from(texture.width()).unwrap_or(0) * 4;
    let mut data = vec![0; stride * usize::try_from(texture.height()).unwrap_or(0)];
    texture.download(&mut data, stride);
    Ok(data)
}

fn the_menus_do_what_they_say() -> Outcome {
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    settings.set("Preferences/Advanced/confirmTorrentDeletion", &false);
    settings.set("TransferListFilters/SeparateTrackerStatusFilter", &true);
    let commands: Rc<RefCell<Vec<Asked>>> = Rc::default();
    let sent = Rc::clone(&commands);
    let session = SessionSettings::new(Arc::clone(&settings), "/downloads".into());
    let main = MainWindow::new(Arc::clone(&settings), session, move |command| sent.borrow_mut().push(command));
    main.window.present();
    let file = |path: &str| FileView {
        path: mr_config::Utf8Path::new(path).into(),
        size: 1,
        priority: 1,
        progress: 0.0,
        disk_path: mr_config::Utf8Path::new(path).into(),
        engine_index: 0,
    };
    let mut session = view(vec![
        torrent(1, |torrent| {
            torrent.category = "films".to_owned();
            torrent.tags.extend(Tag::new("a"));
            torrent.location = "/downloads".into();
            torrent.files = [file("t/sub/a"), file("t/sub/b")].into();
            (torrent.hashes.has_v2, torrent.hashes.v2) = (true, [0xab; 32]);
            let url = "http://t.example/announce".to_owned();
            let status = AnnounceStatus { state: mr_core::TrackerState::TrackerError, ..AnnounceStatus::default() };
            torrent.trackers = [TrackerStatus { url, status, ..TrackerStatus::default() }].into();
        }),
        torrent(2, |torrent| (torrent.is_stopped, torrent.state) = (true, TorrentState::StoppedDownloading)),
    ]);
    Arc::make_mut(&mut session.categories).add("films", Default::default());
    session.status.is_queueing = true;
    settings.set("BitTorrent/Session/QueueingSystemEnabled", &true);
    let ids: Vec<TorrentId> = session.torrents.keys().copied().collect();
    main.update(&session);
    let run = |action: &str| main.window.activate_action(&format!("win.{action}"), None);
    let asked = || {
        let commands = commands.take().into_iter().filter(|command| !matches!(command, Asked::Ask(_)));
        commands.collect::<Vec<_>>()
    };
    let model = main.list().table.model().ok_or("no model")?;

    let bar = find::<gtk4::PopoverMenuBar>(main.window.upcast_ref(), &|_| true).ok_or("no menu bar")?;
    let bar = bar.menu_model().ok_or("no menus")?;
    let titles: Vec<_> =
        (0..bar.n_items()).filter_map(|item| bar.item_attribute_value(item, "label", None)?.get::<String>()).collect();
    assert_eq!(titles, ["_File", "_Edit", "_View", "_Tools", "_Plugins", "_Help"]);
    let choose_in_bar = |label: &str| choose_entry(&bar, &main.window, label);
    let torrent_menu = |name: &str| {
        pause()?;
        let table = &main.list().table;
        let is_name = |label: &Label| label.is_mapped() && label.text() == name;
        let cell = find::<Label>(table.upcast_ref(), &is_name).ok_or("no such torrent")?;
        Ok::<_, Box<dyn std::error::Error>>(context_menu(table, &cell)?)
    };

    model.select_all();
    let menu = torrent_menu("torrent 1")?;
    let of_menu =
        ["_Start", "Force Star_t", "Sto_p", "Move to _top", "Move _up", "Move _down", "Move to _bottom", "_Remove"];
    for label in of_menu {
        choose_entry(&menu, &main.list().table, label)?;
    }
    let mut expected = vec![
        Asked::Start(ids.clone(), OperatingMode::AutoManaged),
        Asked::Start(ids.clone(), OperatingMode::Forced),
        Asked::Stop(ids.clone()),
    ];
    let steps = [QueueStep::Top, QueueStep::Up, QueueStep::Down, QueueStep::Bottom];
    expected.extend(steps.map(|step| Asked::MoveInQueue(ids.clone(), step)));
    expected.push(Asked::Remove(ids.clone(), false));
    assert_eq!(asked(), expected);
    let of_bar = ["Sta_rt", "Sto_p", "Top of Queue", "Move Up Queue", "Move Down Queue", "Bottom of Queue", "_Remove"];
    for label in of_bar {
        choose_in_bar(label)?;
    }
    expected.remove(1);
    assert_eq!(asked(), expected);

    for (label, link) in [
        ("_Documentation", "https://wiki.qbittorrent.org"),
        ("Do_nate! (qBittorrent)", "https://www.qbittorrent.org/donate"),
    ] {
        choose_in_bar(label)?;
        wait_for_link(link)?;
    }

    let file = folder.path().join("a.torrent");
    std::fs::write(&file, "")?;
    choose_in_bar("_Add Torrent File...")?;
    choose_file("Open Torrent Files", &file)?;
    let path = |path: &std::path::Path| path.to_str().map(str::to_owned).ok_or("no path");
    let sent = wait_for("the file", || Some(asked()).filter(|asked| !asked.is_empty()))?;
    assert_eq!(sent, [Asked::Add(vec![path(&file)?])]);
    assert_eq!(settings.get("MainWindow/LastDir", String::new()), path(folder.path())?);
    choose_in_bar("_Add Torrent File...")?;
    chooser_starts_in("Open Torrent Files", folder.path())?;
    let chosen = folder.path().join("chosen");
    std::fs::create_dir(&chosen)?;
    let target = Utf8PathBuf::try_from(chosen.clone())?;
    for (label, title, expected) in [
        ("Set loc_ation...", "Choose save path", Asked::Edit(ids.clone(), Edit::Location(target.clone()))),
        (
            "E_xport .torrent...",
            "Choose folder to save exported .torrent files",
            Asked::Export(ids.clone(), target.clone()),
        ),
    ] {
        choose_entry(&menu, &main.list().table, label)?;
        choose_file(title, &chosen)?;
        assert_eq!(wait_for(label, || Some(asked()).filter(|asked| !asked.is_empty()))?, [expected]);
    }

    // The parts of the window come and go, and the settings remember it.
    let limits = |button: &gtk4::ToggleButton| {
        button.tooltip_text().is_some_and(|text| text == "Click to switch to alternative speed limits")
    };
    let limits = find::<gtk4::ToggleButton>(main.window.upcast_ref(), &limits).ok_or("no button for the limits")?;
    limits.emit_clicked();
    assert_eq!(asked(), [Asked::UseAlternativeLimits(true)]);
    let sidebar = main.sidebar().widget.clone();
    for (action, key, part) in [
        ("Status _Bar", "Preferences/General/StatusbarDisplayed", limits.upcast_ref::<Widget>()),
        ("Filters Sidebar", "GUI/MainWindow/FiltersSidebarVisible", sidebar.upcast_ref()),
    ] {
        pause()?;
        assert!(part.is_mapped(), "{action}");
        choose_in_bar(action)?;
        pause()?;
        assert!(!part.is_mapped() && !settings.get(key, true), "{action}");
        choose_in_bar(action)?;
        assert!(settings.get(key, false), "{action}");
    }
    choose_in_bar("S_peed in Title Bar")?;
    assert!(settings.get("Preferences/General/SpeedInTitleBar", false));
    main.configure();
    assert!(main.window.title().is_some_and(|title| title.starts_with("[D: ")));
    const EXITS: &str = "Preferences/Downloads/AutoShutDownqBTOnCompletion";
    let actions = ["Suspend", "Hibernate", "Reboot", "ShutDown"]
        .map(|name| format!("Preferences/Downloads/Auto{name}OnCompletion"));
    let choices =
        ["_Exit Millrace", "_Suspend System", "_Hibernate System", "_Reboot System", "Sh_utdown System", "_Do nothing"];
    for (index, choice) in choices.into_iter().enumerate() {
        choose_in_bar(choice)?;
        let keys = std::iter::once(EXITS).chain(actions.iter().map(String::as_str));
        for (place, key) in keys.enumerate() {
            assert_eq!(settings.get(key, false), place == index, "{choice}: {key}");
        }
    }

    // Every section of the sidebar acts on the torrents that it lets through.
    for title in ["Status", "Categories", "Tags", "Trackers", "Tracker status"] {
        let (_, list) = section(main.sidebar(), title).map_err(|error| format!("{title}: {error}"))?;
        let rows = texts(&list);
        let only_one = rows.iter().find(|text| text.ends_with("(1)")).ok_or_else(|| format!("{title}: {rows:?}"))?;
        choose(main.sidebar(), title, only_one)?;
        let shown = main.list().shown();
        assert_eq!(shown.len(), 1, "{title}");
        // A right click selects the row under it, so it has to hit the chosen one.
        pause()?;
        let row = list.selected_row().ok_or("nothing is selected")?;
        let menu = context_menu(&list, &row).map_err(|error| format!("{title}: {error}"))?;
        assert_eq!(main.list().shown(), shown, "{title}");
        for label in ["Start torrents", "Force start torrents", "Stop torrents", "Remove torrents"] {
            choose_entry(&menu, &list, label)?;
        }
        let expected = [
            Asked::Start(shown.clone(), OperatingMode::AutoManaged),
            Asked::Start(shown.clone(), OperatingMode::Forced),
            Asked::Stop(shown.clone()),
            Asked::Remove(shown, false),
        ];
        assert_eq!(asked(), expected, "{title}");
        choose(main.sidebar(), title, &texts(&list)[0])?;
    }
    assert_eq!(main.list().shown().len(), 2);

    // Copies of the first torrent.
    let position = main.list().shown().iter().position(|id| *id == ids[0]).ok_or("not in the list")?;
    model.select_item(u32::try_from(position)?, true);
    let v1 = "01".repeat(20);
    let v2 = "ab".repeat(32);
    let magnet = session.torrents[&ids[0]].magnet_uri();
    assert!(magnet.starts_with(&format!("magnet:?xt=urn:btih:{v1}")));
    let menu = torrent_menu("torrent 1")?;
    let choose_in_menu = |label: &str| choose_entry(&menu, &main.list().table, label);
    let copies = [
        ("_Name", "torrent 1"),
        ("Info _hash v1", &v1),
        ("Info h_ash v2", &v2),
        ("_Magnet link", &magnet),
        ("Content _Path", "/downloads/t"),
    ];
    for (action, expected) in copies {
        choose_in_menu(action)?;
        let copied = glib::MainContext::default().block_on(main.window.clipboard().read_text_future())?;
        assert_eq!(copied.as_deref(), Some(expected), "{action}");
    }
    choose_in_menu("_New...")?;
    let adding = dialog("Torrent Category Properties").ok_or("no dialog for a category")?;
    let is_name = |entry: &Entry| entry.text() == "New Category";
    find::<Entry>(adding.upcast_ref(), &is_name).ok_or("no name")?.set_text("music");
    click(&adding, "OK")?;
    let edit = |edit| Asked::Edit(vec![ids[0]], edit);
    let added = Asked::AddCategory("music".to_owned(), CategoryOptions::default());
    assert_eq!(asked(), [added, edit(Edit::Category("music".to_owned()))]);
    choose_in_menu("Manage content...")?;
    let managing = dialog("Manage Torrent Content").ok_or("no dialog for the content")?;
    let common = find::<Entry>(managing.upcast_ref(), &|_| true).ok_or("no common path")?;
    // As in upstream, only the first file is selected.
    assert_eq!(common.text(), "t/sub/a");
    pause()?;
    let mut paths = Vec::new();
    all::<EditableLabel>(managing.upcast_ref(), &mut paths);
    let paths: Vec<_> = paths.iter().map(|path| path.text().to_string()).collect();
    assert_eq!(paths, ["t/sub/a", "t/sub/b"]);
    for index in ["0", "1"] {
        let is_index = |label: &Label| label.is_mapped() && label.text() == index;
        assert!(find::<Label>(managing.upcast_ref(), &is_index).is_some(), "{index}");
    }
    common.set_text("t/new/a");
    click(&managing, "Apply")?;
    assert_eq!(asked(), [edit(Edit::Files(vec![("t/sub/a".into(), "t/new/a".into())]))]);
    let table = find::<ColumnView>(managing.upcast_ref(), &|_| true).ok_or("no table")?;
    let column = table.columns().item(1).and_downcast::<ColumnViewColumn>().ok_or("no column")?;
    column.set_fixed_width(40);
    choose_entry(&column.header_menu().ok_or("no menu")?, &table, "Resize columns")?;
    assert!(column.fixed_width() > 40, "{} does not fit the paths", column.fixed_width());
    managing.close();

    for (name, is_button) in [("menu", false), ("button", true)] {
        let location = Utf8PathBuf::try_from(folder.path().join(name))?;
        std::fs::create_dir_all(location.join("t"))?;
        let mut moved = (*session.torrents[&ids[0]]).clone();
        moved.location = location.clone();
        session.torrents.insert(ids[0], Arc::new(moved));
        main.update(&session);
        if is_button {
            press(&main.window, "torrent.open-folder")?;
        } else {
            choose_in_menu("Open destination _folder")?;
        }
        wait_for_link(location.join("t").as_str())?;
    }

    // Each kind of message can be left out.
    let log = Log::default();
    let kinds = [
        ("Normal Messages", LogKind::Normal),
        ("Information Messages", LogKind::Info),
        ("Warning Messages", LogKind::Warning),
        ("Critical Messages", LogKind::Critical),
    ];
    for (name, kind) in kinds {
        log.add(kind, name);
    }
    run("show-log")?;
    main.update_log(&log);
    let shown = || {
        let is_shown = |name: &str| {
            let is_wanted = |label: &Label| label.is_mapped() && label.text() == name;
            find::<Label>(main.window.upcast_ref(), &is_wanted).is_some()
        };
        kinds.map(|(name, _)| is_shown(name))
    };
    wait_for("all messages", || (shown() == [true; 4]).then_some(()))?;
    for (index, (name, _)) in kinds.iter().enumerate() {
        choose_in_bar(name)?;
        let expected: [bool; 4] = std::array::from_fn(|other| other != index);
        wait_for(name, || (shown() == expected).then_some(()))?;
        choose_in_bar(name)?;
        wait_for("the message again", || (shown() == [true; 4]).then_some(()))?;
    }

    // Each graph can be left out.
    run("show-transfers")?;
    run("tab-5")?;
    pause()?;
    let is_graph = |area: &DrawingArea| area.is_mapped() && !area.has_css_class("pieces");
    let graph = find::<DrawingArea>(main.window.upcast_ref(), &is_graph).ok_or("no graph")?;
    let is_choice = |button: &gtk4::MenuButton| button.label().as_deref() == Some("Select Graphs");
    let menu = find::<gtk4::MenuButton>(main.window.upcast_ref(), &is_choice).ok_or("no choice of graphs")?;
    let menu = menu.menu_model().ok_or("no graphs to choose")?;
    let kinds = ["Total", "Payload", "Overhead", "DHT", "Tracker"];
    let titles = kinds.iter().flat_map(|kind| ["Upload", "Download"].map(|way| format!("{kind} {way}")));
    // New samples move the lines, which stay at the bottom without any traffic. The legend above changes only by choice.
    let legend = || {
        pixels(&graph).map(|mut data| {
            data.truncate(data.len() / 4 * 3);
            data
        })
    };
    for (number, title) in titles.enumerate() {
        let is_on = || settings.get(&format!("SpeedWidget/graph_enable_{number}"), number < 2);
        let (was_on, before) = (is_on(), legend()?);
        choose_entry(&menu, &graph, &title)?;
        pause()?;
        assert!(is_on() != was_on && legend()? != before, "{title}");
        choose_entry(&menu, &graph, &title)?;
        pause()?;
        assert!(is_on() == was_on && legend()? == before, "{title}");
    }
    main.window.destroy();
    Ok(())
}

fn the_columns_keep_their_layout() -> Outcome {
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    let open = || {
        let session = SessionSettings::new(Arc::clone(&settings), "/downloads".into());
        let main = MainWindow::new(Arc::clone(&settings), session, |_| ());
        main.window.present();
        main.update(&view(vec![
            torrent(1, |torrent| (torrent.name, torrent.category) = ("b".to_owned(), "x".to_owned())),
            torrent(2, |torrent| (torrent.name, torrent.category) = ("a".to_owned(), "x".to_owned())),
            torrent(3, |torrent| (torrent.name, torrent.category) = ("c".to_owned(), "w".to_owned())),
        ]));
        main
    };
    let columns = |main: &MainWindow| -> Vec<ColumnViewColumn> {
        main.list().table.columns().iter::<ColumnViewColumn>().flatten().collect()
    };
    let column = |main: &MainWindow, id: &str| {
        columns(main).into_iter().find(|column| column.id().as_deref() == Some(id)).ok_or("no such column")
    };
    let layout = |main: &MainWindow| -> Vec<_> {
        columns(main).iter().map(|column| (column.id(), column.is_visible(), column.fixed_width())).collect()
    };
    let names = |main: &MainWindow| -> String {
        main.list().shown().into_iter().filter_map(|id| main.list().name(id)).collect()
    };
    let sort_by = |main: &MainWindow, id: &str, order: SortType| -> Outcome {
        main.list().table.sort_by_column(Some(&column(main, id)?), order);
        Ok(())
    };

    let main = open();
    // Nobody has a place in the queue, so the names decide.
    assert_eq!(names(&main), "abc");
    let table = &main.list().table;
    assert!(!column(&main, "QueuePosition")?.is_visible());
    table.activate_action("columns.Size", None)?;
    table.activate_action("columns.SavePath", None)?;
    let status = column(&main, "Status")?;
    table.remove_column(&status);
    table.insert_column(0, &status);
    status.set_fixed_width(77);
    sort_by(&main, "Name", SortType::Descending)?;
    assert_eq!(names(&main), "cba");
    // Where the categories are the same, what sorted before decides. Upstream has the name as column 1.
    sort_by(&main, "Category", SortType::Ascending)?;
    assert_eq!(names(&main), "cba");
    let second = || (settings.get("TransferList/SubSortColumn", -1), settings.get("TransferList/SubSortOrder", -1));
    assert_eq!(second(), (1, 1));
    let expected = layout(&main);
    pause()?;
    main.window.destroy();

    let saved: serde_json::Value = serde_json::from_str(&settings.get("GUI/Layout/TransferList", String::new()))?;
    assert_eq!(saved["sort"][0], serde_json::json!({ "id": "Category", "descending": false }));
    settings.set("TransferList/SubSortOrder", &0);
    let main = open();
    assert_eq!(names(&main), "cab");
    main.window.destroy();
    settings.set("TransferList/SubSortOrder", &1);
    let main = open();
    assert_eq!(layout(&main), expected);
    assert_eq!(expected[0], (Some("Status".into()), true, 77));
    assert!(!column(&main, "Size")?.is_visible() && column(&main, "SavePath")?.is_visible());
    assert_eq!(names(&main), "cba");
    // The other direction of the same column keeps the second one.
    sort_by(&main, "Category", SortType::Descending)?;
    assert_eq!((names(&main).as_str(), second()), ("bac", (1, 1)));

    // The columns fit what they show.
    pause()?;
    main.list().table.activate_action("columns.resize", None)?;
    pause()?;
    let cut = |label: &Label| label.is_mapped() && label.width() < label.measure(gtk4::Orientation::Horizontal, -1).1;
    let cut = find::<Label>(main.list().table.upcast_ref(), &cut);
    assert_eq!(cut.map(|label| label.text()), None);
    assert!(column(&main, "SavePath")?.fixed_width() > column(&main, "Eta")?.fixed_width());
    assert!(columns(&main).iter().filter(|column| column.is_visible()).all(|column| column.fixed_width() < 150));

    // One column stays.
    for id in columns(&main).iter().filter(|column| column.is_visible()).filter_map(ColumnViewColumn::id) {
        main.list().table.activate_action(&format!("columns.{id}"), None)?;
    }
    assert_eq!(columns(&main).iter().filter(|column| column.is_visible()).count(), 1);

    // A queue brings its column, and takes it away again.
    settings.set("BitTorrent/Session/QueueingSystemEnabled", &true);
    main.update(&SessionView::default());
    assert!(column(&main, "QueuePosition")?.is_visible());
    main.window.destroy();
    Ok(())
}

fn the_panel_follows_the_selection() -> Outcome {
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    let commands: Rc<RefCell<Vec<Asked>>> = Rc::default();
    let open = || {
        let sent = Rc::clone(&commands);
        let session = SessionSettings::new(Arc::clone(&settings), "/downloads".into());
        let main = MainWindow::new(Arc::clone(&settings), session, move |command| sent.borrow_mut().push(command));
        main.window.present();
        main
    };
    let shows = |main: &MainWindow, text: &str| {
        let is_wanted = |label: &Label| label.is_mapped() && label.text() == text;
        find::<Label>(main.window.upcast_ref(), &is_wanted).is_some()
    };
    let metadata = Metadata {
        name: "t".to_owned(),
        info_hashes: InfoHashes::default(),
        total_size: 4 << 20,
        piece_length: 1 << 20,
        num_pieces: 4,
        is_private: false,
        files: Vec::new(),
    };
    let session = view(vec![
        torrent(1, |torrent| {
            torrent.metadata = Some(Arc::new(metadata));
            torrent.status.pieces = vec![0b1000_0000];
            torrent.comment = "see www.example.com".to_owned();
        }),
        torrent(2, |torrent| torrent.save_path = "/second".into()),
    ]);
    let ids: Vec<TorrentId> = session.torrents.keys().copied().collect();

    let main = open();
    main.update(&session);
    let model = main.list().table.model().ok_or("no model")?;
    let shown = main.list().shown();
    let select = |id: TorrentId| -> Outcome {
        let position = shown.iter().position(|shown| *shown == id).ok_or("not in the list")?;
        model.select_item(u32::try_from(position)?, true);
        Ok(())
    };
    // A new profile hides the panel, and a hidden panel asks nothing.
    select(ids[0])?;
    pause()?;
    assert!(!shows(&main, "Save Path:") && commands.take().is_empty());

    main.window.activate_action("win.tab-0", None)?;
    pause()?;
    assert!(shows(&main, "/downloads") && shows(&main, "see www.example.com") && shows(&main, "Availability:"));
    main.update(&session);
    let question = Asked::Ask(Question::Pieces(ids[0], true));
    assert_eq!(commands.take(), [question], "one question at a time");
    main.answer(Answer::Pieces { torrent: ids[0], downloading: vec![1, 9], availability: vec![2, 1, 0, 0] });
    pause()?;

    select(ids[1])?;
    assert!(shows(&main, "/second") && !shows(&main, "Availability:"));
    // Of several torrents, the one that is shown stays.
    model.select_all();
    assert!(shows(&main, "/second"));
    // It goes together with its torrent.
    main.update(&view(vec![torrent(1, |_| ())]));
    assert!(!shows(&main, "/second"));
    main.window.destroy();

    let main = open();
    pause()?;
    assert!(shows(&main, "Save Path:"));
    main.window.activate_action("win.tab-0", None)?;
    main.window.destroy();
    let main = open();
    pause()?;
    assert!(!shows(&main, "Save Path:"));
    main.window.destroy();
    Ok(())
}

fn the_panel_edits_trackers_peers_and_web_seeds() -> Outcome {
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    settings.set("Preferences/Connection/ResolvePeerCountries", &true);
    // Leaves room for every row of the tables below.
    settings.set("TorrentProperties/SplitterSizes", &"200,300".to_owned());
    let commands: Rc<RefCell<Vec<Asked>>> = Rc::default();
    let sent = Rc::clone(&commands);
    let session = SessionSettings::new(Arc::clone(&settings), "/downloads".into());
    let main = MainWindow::new(Arc::clone(&settings), session, move |command| sent.borrow_mut().push(command));
    main.window.present();
    let tracker = |url: &str, tier| {
        let status = AnnounceStatus { num_seeds: 7, ..AnnounceStatus::default() };
        let endpoint = TrackerEndpoint { name: "10.0.0.1:6881".to_owned(), bt_version: 1, status: status.clone() };
        TrackerStatus { url: url.to_owned(), tier, status, endpoints: vec![endpoint] }
    };
    let with_trackers = |trackers: Vec<TrackerStatus>| {
        view(vec![torrent(1, |torrent| {
            torrent.trackers = trackers.into();
            torrent.url_seeds = ["http://seed/a%20b".to_owned(), "http://seed/c".to_owned()].into();
        })])
    };
    let session = with_trackers(vec![tracker("http://b/", 0), tracker("http://a/", 1)]);
    let id = *session.torrents.keys().next().ok_or("no torrent")?;
    main.update(&session);
    main.list().table.model().ok_or("no model")?.select_all();
    let table = || {
        let is_wanted = |table: &ColumnView| table.is_mapped() && *table != main.list().table;
        find::<ColumnView>(main.window.upcast_ref(), &is_wanted).ok_or("no table")
    };
    let texts = |table: &ColumnView| {
        let mut labels = Vec::new();
        all::<Label>(table.upcast_ref(), &mut labels);
        labels.iter().filter(|label| label.is_mapped()).map(|label| label.text().to_string()).collect::<Vec<_>>()
    };
    let shows = |table: &ColumnView, text: &str| texts(table).iter().any(|shown| shown == text);
    let edits = || commands.take().into_iter().filter(|command| !matches!(command, Asked::Ask(Question::Peers(_))));
    let edits = || edits().collect::<Vec<_>>();
    let edit = |edit| vec![Asked::Edit(vec![id], edit)];
    let type_in = |window: &Window, text: &str| {
        find::<Entry>(window.upcast_ref(), &|_| true).ok_or("no entry").map(|entry| entry.set_text(text))
    };

    main.window.activate_action("win.tab-1", None)?;
    pause()?;
    assert_eq!(commands.take(), [Asked::Ask(Question::Peers(id))]);
    main.answer(Answer::Peers { torrent: id, peers: Vec::new(), sources: [(41, 42), (0, 0), (0, 0)] });
    pause()?;
    let trackers = table()?;
    assert!(shows(&trackers, "** [LSD] **") && shows(&trackers, "41") && shows(&trackers, "42"));
    let model = trackers.model().ok_or("no model")?;
    let row = |position: u32| model.item(position).and_downcast::<TreeListRow>().ok_or("no row");
    // DHT, PeX and LSD stay on top, and the trackers sort by their URLs.
    let run = |action: &str| trackers.activate_action(&format!("table.{action}"), None);
    model.select_item(3, true);
    run("remove")?;
    assert_eq!(edits(), edit(Edit::RemoveTrackers(vec!["http://a/".to_owned()])));
    assert!(texts(&trackers).iter().filter(|text| *text == "7").count() == 2);
    row(3)?.set_expanded(true);
    pause()?;
    assert!(shows(&trackers, "10.0.0.1:6881"));
    assert!(
        texts(&trackers).iter().filter(|text| *text == "7").count() == 2,
        "an open tracker leaves the counts below"
    );

    // Neither the selection nor the open row changes with new facts.
    let mut changed = vec![tracker("http://b/", 0), tracker("http://a/", 1), tracker("http://c/", 1)];
    changed[1].status.message = "news".to_owned();
    main.update(&with_trackers(changed));
    pause()?;
    assert!(model.is_selected(3) && row(3)?.is_expanded() && shows(&trackers, "http://c/"));
    let up = find::<Button>(main.window.upcast_ref(), &|button| {
        let icon = button.child().and_downcast::<Image>().and_then(|image| image.icon_name());
        button.is_mapped() && button.action_name().is_none() && icon.as_deref() == Some(icons::name("go-up").as_str())
    });
    let up = up.ok_or("no button")?;
    up.emit_clicked();
    let spec = |url: &str, tier| TrackerSpec { url: url.to_owned(), tier };
    let raised = vec![spec("http://b/", 0), spec("http://a/", 0), spec("http://c/", 1)];
    assert_eq!(edits(), edit(Edit::Trackers(raised)));

    model.select_item(0, false);
    run("reannounce")?;
    assert_eq!(edits(), edit(Edit::Announce { urls: vec!["http://a/".to_owned()], dht: true }));
    model.select_item(3, true);
    run("edit")?;
    let asking = dialog("Tracker editing").ok_or("no dialog")?;
    type_in(&asking, "http://B/")?;
    click(&asking, "OK")?;
    pause()?;
    dismiss("Tracker editing failed")?;
    assert!(edits().is_empty());
    type_in(&asking, " http://new/ ")?;
    click(&asking, "OK")?;
    let replaced = vec![spec("http://b/", 0), spec("http://new/", 1), spec("http://c/", 1)];
    assert_eq!(edits(), edit(Edit::Trackers(replaced)));

    run("add")?;
    let asking = dialog("Add trackers").ok_or("no dialog")?;
    let text = find::<TextView>(asking.upcast_ref(), &|_| true).ok_or("no text")?.buffer();
    text.set_text("http://d/");
    type_in(&asking, "http://list/")?;
    let is_download = |button: &Button| button.tooltip_text().as_deref() == Some("Download trackers list");
    find::<Button>(asking.upcast_ref(), &is_download).ok_or("no button")?.emit_clicked();
    assert_eq!(edits(), [Asked::Ask(Question::TrackerList("http://list/".to_owned()))]);
    main.answer(Answer::TrackerList(Ok("\nhttp://e/\n\n".to_owned())));
    assert_eq!(text.text(&text.start_iter(), &text.end_iter(), false), "http://d/\nhttp://e/");
    click(&asking, "Add")?;
    assert_eq!(edits(), edit(Edit::AddTrackers(vec![spec("http://d/", 2), spec("http://e/", 2)])));
    assert_eq!(settings.get("AddTrackersDialog/TrackersListURL", String::new()), "http://list/");
    run("add")?;
    let asking = dialog("Add trackers").ok_or("no dialog")?;
    assert_eq!(find::<Entry>(asking.upcast_ref(), &|_| true).ok_or("no address")?.text(), "http://list/");
    click(&asking, "Cancel")?;

    main.window.activate_action("win.tab-2", None)?;
    let peer = |address: &str, port| {
        let view = PeerView {
            address: address.to_owned(),
            is_i2p: false,
            ip: address.parse().ok(),
            port,
            client: "Client".to_owned(),
            peer_id_client: String::new(),
            connection: "BT",
            flags: "D".to_owned(),
            flags_description: String::new(),
            progress: 0.5,
            down_speed: 0,
            up_speed: 0,
            downloaded: 0,
            uploaded: 0,
            relevance: 0.0,
            contribution: 0.0,
            files: Vec::new(),
        };
        Peer { view, country: "DE".to_owned(), host_name: String::new() }
    };
    let show = |peers| main.answer(Answer::Peers { torrent: id, peers, sources: [(0, 0); 3] });
    show(vec![peer("10.0.0.2", 2), peer("9.0.0.1", 1)]);
    pause()?;
    let peers = table()?;
    assert!(shows(&peers, "10.0.0.2") && shows(&peers, "9.0.0.1"));
    let is_flag = |image: &Image| image.icon_name().as_deref() == Some("mr-flag-de");
    assert!(find::<Image>(peers.upcast_ref(), &is_flag).is_some());
    let model = peers.model().ok_or("no model")?;
    model.select_item(0, true);
    // The first by its value goes, and the other becomes the first.
    show(vec![peer("10.0.0.2", 2)]);
    pause()?;
    assert!(!shows(&peers, "9.0.0.1") && !model.is_selected(0));
    model.select_item(0, true);
    edits();
    peers.activate_action("table.ban", None)?;
    pause()?;
    click(&window_with("Ban peer permanently").ok_or("no question")?, "Yes")?;
    pause()?;
    assert_eq!(edits(), [Asked::Ban(vec!["10.0.0.2".parse()?])]);
    peers.activate_action("table.add", None)?;
    let asking = dialog("Add Peers").ok_or("no dialog")?;
    let text = find::<TextView>(asking.upcast_ref(), &|_| true).ok_or("no text")?;
    text.buffer().set_text("1.2.3.4:5");
    click(&asking, "OK")?;
    let added = PeerAddress::parse("1.2.3.4:5").ok_or("no address")?;
    assert_eq!(edits(), [Asked::Ask(Question::AddPeers(id, vec![added]))]);
    main.answer(Answer::AddedPeers { count: 0, asked: 1 });
    pause()?;
    dismiss("Adding peers")?;

    main.window.activate_action("win.tab-3", None)?;
    pause()?;
    let seeds = table()?;
    assert_eq!(texts(&seeds), ["http://seed/a b", "http://seed/c"]);
    seeds.model().ok_or("no model")?.select_item(0, true);
    seeds.activate_action("table.edit", None)?;
    let asking = dialog("Web seed editing").ok_or("no dialog")?;
    type_in(&asking, "HTTP://SEED/C")?;
    click(&asking, "OK")?;
    pause()?;
    dismiss("Millrace")?;
    type_in(&asking, "http://seed/d")?;
    click(&asking, "OK")?;
    let (remove, add) = (vec!["http://seed/a%20b".to_owned()], vec!["http://seed/d".to_owned()]);
    assert_eq!(edits(), edit(Edit::WebSeeds { remove, add }));
    main.window.destroy();
    Ok(())
}

fn the_panel_shows_files_and_speeds() -> Outcome {
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    let commands: Rc<RefCell<Vec<Asked>>> = Rc::default();
    let sent = Rc::clone(&commands);
    let session = SessionSettings::new(Arc::clone(&settings), "/downloads".into());
    let main = MainWindow::new(Arc::clone(&settings), session, move |command| sent.borrow_mut().push(command));
    main.window.present();
    let with_files = |files: [(&str, u8, f64); 3]| {
        let entry = |(offset, (path, ..)): (i64, &(&str, u8, f64))| FileEntry {
            path: (*path).to_owned(),
            size: 1 << 20,
            offset: offset << 20,
            is_pad: false,
        };
        let metadata = Metadata {
            name: "t".to_owned(),
            info_hashes: InfoHashes::default(),
            total_size: 3 << 20,
            piece_length: 1 << 20,
            num_pieces: 3,
            is_private: false,
            files: (0..).zip(&files).map(entry).collect(),
        };
        let file = |(index, (path, priority, progress)): (i32, (&str, u8, f64))| FileView {
            path: mr_config::Utf8Path::new(path).into(),
            size: 1 << 20,
            priority,
            progress,
            disk_path: mr_config::Utf8PathBuf::from(format!("{path}.!qB")).into(),
            engine_index: index,
        };
        let mut session = view(vec![torrent(1, |torrent| {
            torrent.location = "/downloads".into();
            torrent.metadata = Some(Arc::new(metadata));
            torrent.files = (0..).zip(files).map(file).collect();
        })]);
        session.status.rates.download = 3 << 20;
        session.status.refresh_interval_ms = 100;
        session
    };
    let session = with_files([("t/a", 1, 1.0), ("t/sub/b", 1, 0.5), ("t/sub/c", 0, 0.0)]);
    let id = *session.torrents.keys().next().ok_or("no torrent")?;
    main.update(&session);
    main.list().table.model().ok_or("no model")?.select_all();
    main.window.activate_action("win.tab-4", None)?;
    pause()?;
    assert_eq!(commands.take(), [Asked::Ask(Question::Pieces(id, true))]);
    main.answer(Answer::Pieces { torrent: id, downloading: Vec::new(), availability: vec![1, 0, 1] });
    pause()?;
    let is_files = |table: &ColumnView| table.is_mapped() && *table != main.list().table;
    let files = find::<ColumnView>(main.window.upcast_ref(), &is_files).ok_or("no table")?;
    let texts = || {
        let mut labels = Vec::new();
        all::<Label>(files.upcast_ref(), &mut labels);
        let texts = labels.iter().filter(|label| label.is_mapped()).map(|label| label.text().replace('\u{a0}', " "));
        texts.collect::<Vec<_>>()
    };
    let shows = |text: &str| texts().iter().any(|shown| shown == text);
    let bars = || {
        let mut bars = Vec::new();
        all::<ProgressBar>(files.upcast_ref(), &mut bars);
        bars.iter().filter(|bar| bar.is_mapped()).filter_map(ProgressBar::text).map(String::from).collect::<Vec<_>>()
    };
    let edits = || {
        let commands = commands.take().into_iter().filter(|command| !matches!(command, Asked::Ask(_)));
        commands.collect::<Vec<_>>()
    };
    let edit = |edit| vec![Asked::Edit(vec![id], edit)];
    // The only folder is open. A folder leaves out files that are not wanted, but as in upstream it counts a folder
    // inside it with its whole size.
    assert!(shows("sub") && shows("a") && !shows("b"), "{:?}", texts());
    assert_eq!(bars(), ["66.6%", "50.0%", "100%"]);
    assert!(shows("512.0 KiB") && shows("Mixed") && shows("33.3%") && shows("0.0%"), "{:?}", texts());

    let model = files.model().ok_or("no model")?;
    let row = |position: u32| model.item(position).and_downcast::<TreeListRow>().ok_or("no row");
    row(1)?.set_expanded(true);
    pause()?;
    assert!(shows("b") && shows("c") && shows("Do not download"));
    model.select_item(2, true);
    // News about the files keep the open folder and the selection.
    main.update(&with_files([("t/a", 1, 1.0), ("t/sub/b", 1, 0.75), ("t/sub/c", 0, 0.0)]));
    pause()?;
    assert!(model.is_selected(2) && bars().contains(&"75.0%".to_owned()) && shows("b"));
    files.activate_action("files.priority", Some(&7_u8.to_variant()))?;
    assert_eq!(edits(), edit(Edit::Priorities(vec![1, 7, 0])));
    let rename = |name: &str| -> Outcome {
        files.activate_action("files.rename", None)?;
        let asking = dialog("Renaming").ok_or("no dialog")?;
        find::<Entry>(asking.upcast_ref(), &|_| true).ok_or("no entry")?.set_text(name);
        click(&asking, "OK")?;
        Ok(())
    };
    rename("c")?;
    pause()?;
    dismiss("Rename error")?;
    assert!(edits().is_empty());
    rename("d")?;
    assert_eq!(edits(), edit(Edit::Files(vec![("t/sub/b".into(), "t/sub/d".into())])));
    model.select_item(1, true);
    rename("new")?;
    assert_eq!(edits(), edit(Edit::Folder("t/sub".into(), "t/new".into())));
    assert!(shows("sub"), "the name changes with the session");
    main.update(&with_files([("t/a", 1, 1.0), ("t/new/b", 1, 0.75), ("t/new/c", 0, 0.0)]));
    pause()?;
    assert!(shows("new") && shows("b") && !shows("sub"));
    let none = find::<Button>(main.window.upcast_ref(), &|button| {
        button.is_mapped() && button.label().as_deref() == Some("Select None")
    });
    none.ok_or("no button")?.emit_clicked();
    assert_eq!(edits(), edit(Edit::Priorities(vec![0; 3])));

    main.window.activate_action("win.tab-5", None)?;
    std::thread::sleep(Duration::from_millis(900));
    pause()?;
    std::thread::sleep(Duration::from_millis(900));
    pause()?;
    main.window.activate_action("win.tab-5", None)?;
    main.window.activate_action("win.tab-5", None)?;
    let area = find::<DrawingArea>(main.window.upcast_ref(), &|area| area.is_mapped() && !area.has_css_class("pieces"));
    let area = area.ok_or("no graph")?;
    area.activate_action("speed.graph-3", None)?;
    assert!(settings.get("SpeedWidget/graph_enable_3", false) && settings.get("SpeedWidget/graph_enable_0", true));
    settings.set("SpeedWidget/Enabled", &false);
    main.update(&session);
    pause()?;
    assert!(!area.is_mapped());
    main.window.destroy();
    Ok(())
}

fn options_change_only_what_was_touched() -> Outcome {
    const TITLE: &str = "Torrent Options";
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    let commands: Rc<RefCell<Vec<Asked>>> = Rc::default();
    let sent = Rc::clone(&commands);
    let session = SessionSettings::new(Arc::clone(&settings), "/downloads".into());
    let main = MainWindow::new(Arc::clone(&settings), session, move |command| sent.borrow_mut().push(command));
    main.window.present();
    let mut torrents = view(vec![
        torrent(1, |torrent| {
            (torrent.upload_limit, torrent.download_limit) = (4096, 1024);
            torrent.category = "films".to_owned();
            torrent.has_first_last_piece_priority = true;
        }),
        torrent(2, |torrent| {
            torrent.download_limit = 1024;
            torrent.share_limits.ratio = 2.0;
        }),
    ]);
    let films = CategoryOptions { save_path: "/films".into(), ..CategoryOptions::default() };
    Arc::make_mut(&mut torrents.categories).add("films", films).ok_or("a bad category")?;
    main.update(&torrents);
    main.list().table.model().ok_or("no model")?.select_all();
    let open = || -> Result<Window, Box<dyn std::error::Error>> {
        main.window.activate_action("torrent.options", None)?;
        pause()?;
        Ok(dialog(TITLE).ok_or("no dialog")?)
    };
    let accept = |window: &Window| -> Result<TorrentOptions, Box<dyn std::error::Error>> {
        click(window, "OK")?;
        while glib::MainContext::default().iteration(false) {}
        match &commands.take()[..] {
            [Asked::Edit(ids, Edit::Options(options))] if ids.len() == 2 => Ok((**options).clone()),
            other => Err(format!("{other:?}").into()),
        }
    };
    let check = |window: &Window, label: &str| {
        let is_wanted = |check: &CheckButton| check.label().as_deref() == Some(label);
        find::<CheckButton>(window.upcast_ref(), &is_wanted).ok_or_else(|| format!("no {label}"))
    };
    let entries = |window: &Window| {
        let mut found = Vec::new();
        all::<Entry>(window.upcast_ref(), &mut found);
        <[Entry; 3]>::try_from(found).map_err(|found| format!("{} entries", found.len()))
    };
    let numbers = |window: &Window| {
        let mut found = Vec::new();
        all::<SpinButton>(window.upcast_ref(), &mut found);
        (found[0].clone(), found[1].clone())
    };

    let asking = open()?;
    let (upload, download) = numbers(&asking);
    assert_eq!((upload.text().as_str(), download.text().as_str()), ("≠", "1"));
    upload.set_text("nonsense");
    upload.update();
    assert_eq!(upload.text(), "≠");
    assert!(check(&asking, "Download first and last pieces first")?.is_inconsistent());
    assert!(!check(&asking, "Download in sequential order")?.is_inconsistent());
    let [save, _, category] = entries(&asking)?;
    assert_eq!((save.text().as_str(), category.text().as_str()), ("/downloads", ""));
    let mut choices = Vec::new();
    all::<DropDown>(asking.upcast_ref(), &mut choices);
    let shown = |choice: &DropDown| choice.selected_item().and_downcast::<StringObject>().map(|text| text.string());
    let texts: Vec<_> = choices.iter().filter_map(shown).collect();
    assert_eq!(texts, ["≠", "Default", "Default", "Default", "Default"]);
    // Without a download path before, upstream turns it off again, which changes nothing.
    let untouched = TorrentOptions { download_path: Some("".into()), ..TorrentOptions::default() };
    assert_eq!(accept(&asking)?, untouched);

    let asking = open()?;
    numbers(&asking).0.set_value(0.0);
    assert_eq!(numbers(&asking).0.text(), "∞");
    entries(&asking)?[0].set_text("/other");
    check(&asking, "Use another path for incomplete torrent")?.set_active(true);
    assert_eq!(entries(&asking)?[1].text(), "/downloads/temp");
    check(&asking, "Download first and last pieces first")?.set_active(true);
    check(&asking, "Disable DHT for this torrent")?.set_active(true);
    let expected = TorrentOptions {
        save_path: Some("/other".into()),
        download_path: Some("/downloads/temp".into()),
        upload_limit: Some(0),
        first_last: Some(true),
        disables_dht: Some(true),
        ..TorrentOptions::default()
    };
    assert_eq!(accept(&asking)?, expected);

    let asking = open()?;
    find::<DropDown>(asking.upcast_ref(), &|_| true).ok_or("no ratio")?.set_selected(0);
    let share_limits = ChosenLimits { ratio: Some(ShareLimits::INHERIT.into()), ..ChosenLimits::default() };
    assert_eq!(accept(&asking)?, TorrentOptions { share_limits, ..untouched });

    // The paths follow the category, and come back.
    let asking = open()?;
    let automatic = check(&asking, "Automatic Torrent Management")?;
    let [save, _, category] = entries(&asking)?;
    automatic.set_active(true);
    assert_eq!((save.text().as_str(), save.is_sensitive()), ("", false));
    category.activate_action("category.pick", Some(&"films".to_variant()))?;
    assert_eq!(save.text(), "/films");
    automatic.set_active(false);
    assert_eq!((save.text().as_str(), save.is_sensitive()), ("/downloads", true));
    automatic.set_active(true);
    let expected =
        TorrentOptions { auto_tmm: Some(true), category: Some("films".to_owned()), ..TorrentOptions::default() };
    assert_eq!(accept(&asking)?, expected);
    main.window.destroy();
    Ok(())
}

fn a_file_can_be_previewed() -> Outcome {
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    let commands: Rc<RefCell<Vec<Asked>>> = Rc::default();
    let sent = Rc::clone(&commands);
    let session = SessionSettings::new(Arc::clone(&settings), "/downloads".into());
    let main = MainWindow::new(Arc::clone(&settings), session, move |command| sent.borrow_mut().push(command));
    main.window.present();
    let file = |path: &str, size| FileView {
        path: mr_config::Utf8Path::new(path).into(),
        size,
        priority: 1,
        progress: 0.5,
        disk_path: mr_config::Utf8PathBuf::from(format!("{path}.!qB")).into(),
        engine_index: 0,
    };
    let metadata = Metadata {
        name: "t".to_owned(),
        info_hashes: InfoHashes::default(),
        total_size: 3,
        piece_length: 16384,
        num_pieces: 1,
        is_private: false,
        files: Vec::new(),
    };
    let show = |files: Vec<FileView>| -> Outcome {
        main.update(&view(vec![torrent(1, |torrent| {
            torrent.metadata = Some(Arc::new(metadata.clone()));
            torrent.location = "/nowhere".into();
            torrent.files = files.into();
        })]));
        main.list().table.model().ok_or("no model")?.select_all();
        Ok(main.window.activate_action("torrent.preview", None)?)
    };

    show(vec![file("t/a.txt", 1)])?;
    dismiss("Unable to preview")?;
    assert!(commands.take().is_empty());

    // There is nothing to choose from. The file on the disk still has its other name.
    show(vec![file("t/a.txt", 1), file("t/b.mkv", 2)])?;
    let missing = |name: &str| format!("Sorry, we can't preview this file: \"/nowhere/t/{name}.!qB\".");
    assert!(window_with(&missing("b.mkv")).is_some());
    dismiss("Preview impossible")?;
    assert!(matches!(&commands.take()[..], [Asked::Edit(_, Edit::FlushCache)]));

    show(vec![file("t/z.mkv", 1), file("t/b.mkv", 2), file("t/a.txt", 3)])?;
    let choosing = dialog("Preview selection").ok_or("no dialog")?;
    pause()?;
    let mut labels = Vec::new();
    all::<Label>(choosing.upcast_ref(), &mut labels);
    let names: Vec<_> = labels.iter().map(Label::text).filter(|text| text.ends_with(".mkv")).collect();
    assert_eq!(names, ["b.mkv", "z.mkv"]);
    click(&choosing, "Preview")?;
    assert!(window_with(&missing("b.mkv")).is_some());
    dismiss("Preview impossible")?;
    assert!(choosing.is_visible());
    choosing.close();
    main.window.destroy();
    Ok(())
}

fn the_sidebar_acts_on_what_it_shows() -> Outcome {
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    let commands: Rc<RefCell<Vec<Asked>>> = Rc::default();
    let sent = Rc::clone(&commands);
    let session_settings = SessionSettings::new(Arc::clone(&settings), "/downloads".into());
    let main = MainWindow::new(Arc::clone(&settings), session_settings, move |command| sent.borrow_mut().push(command));
    main.window.present();
    let tag = |name: &str| Tag::new(name).ok_or("a bad tag");
    let (used, unused) = (tag("used")?, tag("unused")?);
    let tracker = TrackerStatus { url: "http://t.example/announce".to_owned(), ..TrackerStatus::default() };
    let mut session = view(vec![
        torrent(1, |torrent| torrent.tags.extend([used.clone()])),
        torrent(2, |torrent| torrent.category = "films/old".to_owned()),
        torrent(3, |torrent| torrent.trackers = [tracker].into()),
    ]);
    let tagged = torrent(1, |_| ()).id;
    Arc::make_mut(&mut session.tags).insert(unused.clone());
    for name in ["films/old", "music"] {
        Arc::make_mut(&mut session.categories).add(name, Default::default());
    }
    main.update(&session);
    let run = |action: &str| main.window.activate_action(&format!("win.{action}"), None);

    // The rows for all have nothing that could go.
    for action in ["remove-category", "remove-tag", "remove-tracker"] {
        run(action)?;
    }
    assert!(commands.borrow().is_empty() && dialog("Removal confirmation").is_none());
    run("remove-unused-categories")?;
    run("remove-unused-tags")?;
    let unused_categories = Asked::RemoveCategories(vec!["music".to_owned()]);
    assert_eq!(commands.take(), [unused_categories, Asked::RemoveTags(vec![unused])]);

    // Only the torrents that the sidebar lets through, selected or not.
    choose(main.sidebar(), "Tags", "used (1)")?;
    main.list().table.model().ok_or("no model")?.unselect_all();
    run("force-start-shown")?;
    run("stop-shown")?;
    run("remove-tag")?;
    let start = Asked::Start(vec![tagged], OperatingMode::Forced);
    assert_eq!(commands.take(), [start, Asked::Stop(vec![tagged]), Asked::RemoveTags(vec![used])]);
    run("remove-shown")?;
    click(&dialog("Remove torrent(s)").ok_or("no question")?, "Remove torrent")?;
    assert_eq!(commands.take(), [Asked::Remove(vec![tagged], false)]);
    choose(main.sidebar(), "Tags", "All (3)")?;
    choose(main.sidebar(), "Categories", "films (1)")?;
    run("remove-category")?;
    assert_eq!(commands.take(), [Asked::RemoveCategories(vec!["films".to_owned()])]);

    run("add-tag")?;
    let adding = dialog("Add tag").ok_or("no dialog for a tag")?;
    let entry = find::<Entry>(adding.upcast_ref(), &|_| true).ok_or("no entry")?;
    for (text, message) in [("a,b", "Tag name 'a,b' is invalid"), ("used", "Tag name already exists.")] {
        entry.set_text(text);
        click(&adding, "OK")?;
        dismiss(message)?;
    }
    entry.set_text("new");
    click(&adding, "OK")?;
    assert!(dialog("Add tag").is_none());
    assert_eq!(commands.take(), [Asked::AddTag(tag("new")?)]);

    choose(main.sidebar(), "Trackers", "t.example (1)")?;
    run("remove-tracker")?;
    click(&dialog("Removal confirmation").ok_or("no question")?, "No")?;
    assert!(commands.borrow().is_empty());
    run("remove-tracker")?;
    let question = dialog("Removal confirmation").ok_or("no question")?;
    find::<CheckButton>(question.upcast_ref(), &|_| true).ok_or("no choice")?.set_active(true);
    click(&question, "Yes")?;
    run("remove-tracker")?;
    assert_eq!(commands.take(), [(); 2].map(|()| Asked::RemoveTracker("t.example".to_owned())));
    main.window.destroy();
    Ok(())
}

fn categories_can_be_added_and_edited() -> Outcome {
    const TITLE: &str = "Torrent Category Properties";
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    let commands: Rc<RefCell<Vec<Asked>>> = Rc::default();
    let sent = Rc::clone(&commands);
    let session_settings = SessionSettings::new(Arc::clone(&settings), "/downloads".into());
    let main = MainWindow::new(Arc::clone(&settings), session_settings, move |command| sent.borrow_mut().push(command));
    main.window.present();
    let limits = ShareLimits { ratio: 2.5, action: ShareLimitAction::Remove, ..ShareLimits::default() };
    let films = CategoryOptions {
        save_path: "/films".into(),
        download_path: Some(DownloadPathOption::Enabled("/incomplete".into())),
        share_limits: limits,
    };
    let mut session = SessionView::default();
    Arc::make_mut(&mut session.categories).add("films", films.clone());
    main.update(&session);
    let run = |action: &str| main.window.activate_action(&format!("win.{action}"), None);
    let entry = |window: &Window, text: &str| {
        let is_wanted = |entry: &Entry| entry.text() == text;
        find::<Entry>(window.upcast_ref(), &is_wanted).ok_or_else(|| format!("no entry with {text:?}"))
    };
    let shows = |window: &Window, placeholder: &str| {
        let is_wanted = |entry: &Entry| entry.placeholder_text().as_deref() == Some(placeholder);
        find::<Entry>(window.upcast_ref(), &is_wanted).is_some()
    };

    run("add-category")?;
    let adding = dialog(TITLE).ok_or("no dialog")?;
    let name = entry(&adding, "New Category")?;
    assert!(shows(&adding, "/downloads/New Category"));
    for (text, title) in [("a//b", "Invalid category name"), ("films", "Category creation error")] {
        name.set_text(text);
        click(&adding, "OK")?;
        dismiss(title)?;
    }
    assert!(commands.borrow().is_empty());
    name.set_text("music");
    click(&adding, "OK")?;
    assert!(dialog(TITLE).is_none());
    assert_eq!(commands.take(), [Asked::AddCategory("music".to_owned(), CategoryOptions::default())]);

    // Nothing changes unless the user changes it.
    choose(main.sidebar(), "Categories", "films (0)")?;
    run("edit-category")?;
    let editing = dialog(TITLE).ok_or("no dialog")?;
    assert!(!entry(&editing, "films")?.is_sensitive());
    click(&editing, "OK")?;
    assert_eq!(commands.take(), [Asked::EditCategory("films".to_owned(), films)]);

    // A subcategory shows what it gets from its parent.
    run("add-subcategory")?;
    let adding = dialog(TITLE).ok_or("no dialog")?;
    entry(&adding, "films/New Category")?.set_text("films/old");
    // As in upstream, the path for incomplete torrents is the parent's own until the subcategory asks for one.
    assert!(shows(&adding, "/films/old") && shows(&adding, "/incomplete"));
    let number = find::<SpinButton>(adding.upcast_ref(), &|_| true).ok_or("no ratio")?;
    assert_eq!((number.value(), number.is_sensitive()), (2.5, false));
    let has_text = |text: &str| find::<Label>(adding.upcast_ref(), &|label: &Label| label.text() == text).is_some();
    assert!(has_text("From category (Remove torrent)") && has_text("From category (Match any limit)"));
    let choices = |count: u32| {
        let is_wanted = move |choice: &DropDown| choice.model().is_some_and(|model| model.n_items() == count);
        find::<DropDown>(adding.upcast_ref(), &is_wanted).ok_or("no choice")
    };
    // The first with three entries is that for the download path.
    choices(3)?.set_selected(1);
    assert!(shows(&adding, "/incomplete/old"));
    choices(3)?.set_selected(2);
    choices(5)?.set_selected(1);
    let ratio = number.parent().and_then(|value| value.prev_sibling()).and_downcast::<DropDown>();
    ratio.ok_or("no choice for the ratio")?.set_selected(2);
    assert_eq!((number.value(), number.is_sensitive()), (1.0, true));
    number.set_value(3.0);
    click(&adding, "OK")?;
    let limits = ShareLimits {
        ratio: 3.0,
        mode: ShareLimitsMode::Default,
        action: ShareLimitAction::Stop,
        ..ShareLimits::default()
    };
    let options = CategoryOptions {
        download_path: Some(DownloadPathOption::Disabled),
        share_limits: limits,
        ..CategoryOptions::default()
    };
    assert_eq!(commands.take(), [Asked::AddCategory("films/old".to_owned(), options)]);
    main.window.destroy();
    Ok(())
}

fn dialog(title: &str) -> Option<Window> {
    let windows = Window::list_toplevels().into_iter().filter_map(|window| window.downcast::<Window>().ok());
    windows.filter(|window| window.is_visible()).find(|window| window.title().as_deref() == Some(title))
}

fn click(window: &Window, label: &str) -> Result<(), String> {
    let is_wanted = |button: &Button| button.label().as_deref() == Some(label);
    let button = find::<Button>(window.upcast_ref(), &is_wanted).ok_or_else(|| format!("no button {label}"))?;
    button.emit_clicked();
    Ok(())
}

/// Clicks the button that runs an action.
fn press(window: &impl IsA<Widget>, action: &str) -> Result<(), String> {
    let is_wanted = |button: &Button| button.is_mapped() && button.action_name().as_deref() == Some(action);
    let button = || find::<Button>(window.as_ref(), &is_wanted);
    wait_for(action, button)?.emit_clicked();
    Ok(())
}

/// Does what the keys do in the window. The display of the tests has no keyboard.
fn press_keys(window: &Window, keys: &str) -> Outcome {
    let wanted = gtk4::ShortcutTrigger::parse_string(keys).ok_or("no such keys")?;
    let controllers = window.observe_controllers();
    let controllers = controllers.iter::<glib::Object>().flatten();
    let shortcuts = controllers.filter_map(|found| found.downcast::<gtk4::ShortcutController>().ok());
    let shortcuts: Vec<_> = shortcuts
        .flat_map(|controller| controller.iter::<glib::Object>().flatten().collect::<Vec<_>>())
        .filter_map(|found| found.downcast::<gtk4::Shortcut>().ok())
        .collect();
    // Two triggers with the same keys are not equal.
    let has_keys =
        |shortcut: &&gtk4::Shortcut| shortcut.trigger().is_some_and(|trigger| trigger.to_str() == wanted.to_str());
    let action = shortcuts.iter().find(has_keys).and_then(|shortcut| shortcut.action());
    let action = action.ok_or_else(|| format!("nothing listens to {keys}"))?;
    assert!(action.activate(gtk4::ShortcutActionFlags::empty(), window, None), "{keys}");
    Ok(())
}

fn dialogs_ask_before_they_act() -> Outcome {
    const REMOVAL: &str = "Remove torrent(s)";
    const LINKS: &str = "Download from URLs";
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    let commands: Rc<RefCell<Vec<Asked>>> = Rc::default();
    let sent = Rc::clone(&commands);
    let session_settings = SessionSettings::new(Arc::clone(&settings), "/downloads".into());
    let main = MainWindow::new(Arc::clone(&settings), session_settings, move |command| sent.borrow_mut().push(command));
    main.window.present();
    let session = view(vec![torrent(1, |_| ()), torrent(2, |_| ())]);
    let ids: Vec<TorrentId> = session.torrents.keys().copied().collect();
    main.update(&session);
    let run = |action: &str| main.window.activate_action(&format!("win.{action}"), None);
    let model = main.list().table.model().ok_or("no model")?;

    model.unselect_all();
    run("remove")?;
    assert!(dialog(REMOVAL).is_none());
    model.select_all();
    run("remove")?;
    let removal = dialog(REMOVAL).ok_or("no question")?;
    let is_question = |label: &Label| label.text().contains("these 2 torrents");
    assert!(find::<Label>(removal.upcast_ref(), &is_question).is_some());
    click(&removal, "Cancel")?;
    assert!(dialog(REMOVAL).is_none() && commands.borrow().is_empty());

    run("remove")?;
    let removal = dialog(REMOVAL).ok_or("no question")?;
    let check = find::<CheckButton>(removal.upcast_ref(), &|_| true).ok_or("no choice")?;
    assert!(!check.is_active());
    check.set_active(true);
    click(&removal, "Remove torrent and content")?;
    assert_eq!(commands.take(), [Asked::Remove(ids.clone(), true)]);
    // Only the button beside it makes the choice last.
    assert!(!settings.get("Preferences/General/DeleteTorrentsFilesAsDefault", false));

    run("remove-with-content")?;
    click(&dialog(REMOVAL).ok_or("no question")?, "Remove torrent and content")?;
    assert_eq!(commands.take(), [Asked::Remove(ids.clone(), true)]);
    settings.set("Preferences/Advanced/confirmTorrentDeletion", &false);
    run("remove")?;
    assert_eq!(commands.take(), [Asked::Remove(ids, false)]);

    run("open-links")?;
    let links = dialog(LINKS).ok_or("no dialog for links")?;
    let text = find::<TextView>(links.upcast_ref(), &|_| true).ok_or("no text")?;
    text.buffer().set_text("magnet:?a\n\n http://b/ \nmagnet:?a");
    click(&links, "Download")?;
    assert!(dialog(LINKS).is_none());
    assert_eq!(commands.take(), [Asked::Add(vec!["magnet:?a".to_owned(), "http://b/".to_owned()])]);

    // With a link from the clipboard, the enter key is enough.
    main.window.clipboard().set_text("http://b/c.torrent");
    run("open-links")?;
    let links = dialog(LINKS).ok_or("no dialog for links")?;
    let has_focus = || {
        let focus = gtk4::prelude::GtkWindowExt::focus(&links).and_downcast::<Button>()?;
        (focus.label().as_deref() == Some("Download")).then_some(())
    };
    wait_for("the focus on the button", has_focus)?;
    click(&links, "Download")?;
    assert_eq!(commands.take(), [Asked::Add(vec!["http://b/c.torrent".to_owned()])]);
    main.window.destroy();
    Ok(())
}

fn files_can_be_chosen_and_renamed() -> Outcome {
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    let changes = Rc::new(RefCell::new(0));
    let counted = Rc::clone(&changes);
    let list = FileList::new(Arc::clone(&settings), move || *counted.borrow_mut() += 1);
    let window = Window::builder().child(&list.widget).default_width(600).default_height(400).build();
    window.present();
    let files = [("t/b.txt", 1), ("t/sub/c.bin", 2), ("t/sub/d.txt", 4)];
    list.set_contents(Contents::new(files.map(|(path, size)| (path.into(), size, Priority::Normal))));
    // Only a folder that is alone opens by itself.
    assert_eq!(list.shown(), ["t", "t/sub", "t/b.txt"]);

    let model = list.table.model().ok_or("no model")?;
    let run = |action: &str| list.table.activate_action(&format!("files.{action}"), None);
    model.select_item(1, true);
    run("toggle")?;
    assert_eq!((list.contents().priorities(), *changes.borrow()), (vec![1, 0, 0], 1));
    // Neither the open folders nor the selection change.
    assert_eq!((list.shown().len(), model.is_selected(1)), (3, true));
    run("toggle")?;
    assert_eq!(list.contents().priorities(), [1, 1, 1]);

    list.set_filter("C.B", PatternFormat::PlainText);
    assert_eq!(list.shown(), ["t", "t/sub", "t/sub/c.bin"]);
    list.set_filter("", PatternFormat::PlainText);
    assert_eq!(list.shown(), ["t", "t/sub", "t/b.txt"]);

    model.select_item(2, true);
    run("rename")?;
    let renaming = dialog("Renaming").ok_or("no dialog")?;
    let entry = find::<Entry>(renaming.upcast_ref(), &|_| true).ok_or("no entry")?;
    assert_eq!((entry.text().as_str(), entry.selection_bounds()), ("b.txt", Some((0, 1))));
    entry.set_text("a.txt");
    click(&renaming, "OK")?;
    assert_eq!(list.contents().paths()[0], "t/a.txt");
    assert_eq!(list.shown(), ["t", "t/sub", "t/a.txt"]);

    model.select_item(1, true);
    run("batch-rename")?;
    let batch = dialog("Manage Torrent Content").ok_or("no batch dialog")?;
    let common = find::<Entry>(batch.upcast_ref(), &|_| true).ok_or("no common path")?;
    let is_apply = |button: &Button| button.label().as_deref() == Some("Apply");
    let apply = find::<Button>(batch.upcast_ref(), &is_apply).ok_or("no button to apply")?;
    assert_eq!((common.text().as_str(), apply.is_sensitive()), ("t/sub", false));
    common.set_text("t/new");
    assert!(apply.is_sensitive());
    apply.emit_clicked();
    assert_eq!(list.contents().paths(), ["t/a.txt", "t/new/c.bin", "t/new/d.txt"]);
    assert_eq!((list.shown().len(), apply.is_sensitive()), (3, false));
    common.set_text("/new");
    apply.emit_clicked();
    let message = "Absolute path isn't allowed: '/new/c.bin'.\nThere are 1 more renaming error(s).";
    dismiss(message)?;
    assert!(apply.is_sensitive() && list.contents().paths()[1] == "t/new/c.bin");
    let path_column = |batch: &Window| {
        let table = find::<ColumnView>(batch.upcast_ref(), &|_| true)?;
        table.columns().item(1).and_downcast::<ColumnViewColumn>()
    };
    path_column(&batch).ok_or("no column")?.set_fixed_width(222);
    pause()?;
    click(&batch, "Close")?;
    run("batch-rename")?;
    let batch = dialog("Manage Torrent Content").ok_or("no batch dialog")?;
    assert_eq!(path_column(&batch).map(|column| column.fixed_width()), Some(222));
    click(&batch, "Close")?;
    let size: String = settings.get("GUI/Layout/TorrentContentDialog", String::new());
    assert!(size.contains("\"width\":"), "{size}");

    list.set_all(Priority::Ignored);
    assert_eq!(list.contents().priorities(), [0, 0, 0]);
    window.destroy();
    Ok(())
}

/// Lets the windows work until `check` finds something.
fn wait_for<T>(what: &str, mut check: impl FnMut() -> Option<T>) -> Result<T, String> {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(20) {
        while glib::MainContext::default().iteration(false) {}
        if let Some(found) = check() {
            return Ok(found);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Err(format!("no sign of {what}"))
}

/// Lets the windows and the session work, to see that nothing happens.
fn pause() -> Result<(), String> {
    let start = Instant::now();
    wait_for("the pause", || (start.elapsed() > Duration::from_millis(300)).then_some(()))
}

fn the_log_shows_messages_and_peers() -> Outcome {
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    let session = SessionSettings::new(Arc::clone(&settings), "/downloads".into());
    let main = MainWindow::new(Arc::clone(&settings), session, |_| ());
    main.window.present();
    main.update(&view(vec![torrent(1, |_| ()), torrent(2, |_| ())]));
    let shows = |text: &str| {
        let is_wanted = |label: &Label| label.is_mapped() && label.text() == text;
        find::<Label>(main.window.upcast_ref(), &is_wanted).is_some()
    };
    let run = |action: &str| main.window.activate_action(&format!("win.{action}"), None);
    let log = Log::default();
    log.add(LogKind::Normal, "first");
    log.add(LogKind::Warning, "second");
    main.update_log(&log);
    wait_for("the tab with its count", || shows("Transfers (2)").then_some(()))?;
    assert!(!shows("Execution Log") && shows("Filter by:"));

    run("show-log")?;
    main.update_log(&log);
    wait_for("the messages", || (shows("first") && shows("second")).then_some(()))?;
    assert!(shows("Execution Log") && !shows("Filter by:"));
    assert!(settings.get("GUI/Log/Enabled", false));

    // The newest line is the first, and shows without scrolling.
    for number in 0..200 {
        log.add(LogKind::Info, format!("line {number}"));
    }
    main.update_log(&log);
    wait_for("the newest line", || shows("line 199").then_some(()))?;
    assert!(!shows("first"));
    run("log-info")?;
    wait_for("the other kinds", || (shows("first") && !shows("line 199")).then_some(()))?;
    assert_eq!(settings.get("GUI/Log/Types", 0), -3);

    let list = find::<ListView>(main.window.upcast_ref(), &|list| list.is_mapped()).ok_or("no list")?;
    list.model().ok_or("no model")?.select_all();
    list.activate_action("log.copy", None)?;
    let read = list.clipboard().read_text_future();
    let copied = glib::MainContext::default().block_on(read)?.ok_or("nothing copied")?;
    let lines: Vec<_> = copied.lines().filter_map(|line| line.rsplit(" - ").next()).collect();
    assert_eq!(lines, ["second", "first"]);
    list.activate_action("log.clear", None)?;
    main.update_log(&log);
    wait_for("the empty list", || (!shows("first")).then_some(()))?;

    log.add_peer("10.0.0.1", true, "IP filter");
    log.add_peer("10.0.0.2", false, "");
    main.update_log(&log);
    let is_side = |book: &Notebook| book.tab_pos() == PositionType::Right;
    find::<Notebook>(main.window.upcast_ref(), &is_side).ok_or("no pages")?.set_current_page(Some(1));
    let blocked = "10.0.0.1 was blocked. Reason: IP filter.";
    wait_for("the peers", || (shows(blocked) && shows("10.0.0.2 was banned")).then_some(()))?;

    // A new tab starts with the whole log, but keeps the kinds.
    run("log")?;
    wait_for("the list of torrents", || (!shows("Execution Log") && shows("Filter by:")).then_some(()))?;
    run("show-log")?;
    main.update_log(&log);
    wait_for("the messages again", || (shows("first") && !shows("line 199")).then_some(()))?;
    run("show-transfers")?;
    wait_for("the first tab", || shows("Filter by:").then_some(()))?;
    main.window.destroy();
    Ok(())
}

fn searches_run_and_come_back() -> Outcome {
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    settings.set("Search/StoreSearchJobs", &true);
    settings.set("Search/StoreSearchJobResults", &true);
    let data = Utf8PathBuf::try_from(folder.path().join("data"))?;
    let runtime = TestRuntime::new()?;
    let log = Arc::new(Log::default());
    let downloader = mr_net::Downloader::new(Arc::clone(&settings));
    let plugins = SearchPlugins::new(Arc::clone(&settings), Arc::clone(&log), downloader, &data);
    let store = Arc::new(TabStore::new(&data, Arc::clone(&log)));
    let magnet = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567";
    let found =
        SearchResult { file_name: "an old film".to_owned(), file_url: magnet.to_owned(), ..SearchResult::default() };
    let old = SavedTab { id: "7".to_owned(), pattern: "film".to_owned(), results: vec![found] };
    store.save_results(&old.id, &old.results);
    store.save(&SavedTabs { current: old.id.clone(), tabs: vec![old] });

    let commands: Rc<RefCell<Vec<Asked>>> = Rc::default();
    let sent = Rc::clone(&commands);
    let session = SessionSettings::new(Arc::clone(&settings), "/downloads".into());
    let main = MainWindow::new(Arc::clone(&settings), session, move |command| sent.borrow_mut().push(command));
    main.window.present();
    let engine = SearchEngine {
        plugins: Arc::clone(&plugins),
        store: Arc::clone(&store),
        log: Arc::clone(&log),
        runtime: runtime.handle().clone(),
    };
    main.offer_search(engine);
    let shows = |text: &str| {
        let is_wanted = |label: &Label| label.is_mapped() && label.text() == text;
        find::<Label>(main.window.upcast_ref(), &is_wanted).is_some()
    };
    let wait = |text: &str| wait_for(text, || shows(text).then_some(()));
    let run = |action: &str| main.window.activate_action(&format!("win.{action}"), None);
    run("show-search")?;
    wait(
        "There aren't any search plugins installed.\nClick the \"Search plugins...\" button at the bottom right of \
        the window to install some.",
    )?;
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/parity/fixtures/search/fixture.py");
    runtime.block_on(plugins.install(fixture));

    // The search of the last time is there, and a link goes to the session.
    wait("Results (showing 1 out of 1):")?;
    let table = || {
        let is_wanted = |table: &ColumnView| table.is_mapped();
        find::<ColumnView>(main.window.upcast_ref(), &is_wanted).ok_or("no table")
    };
    let results = table()?;
    results.model().ok_or("no model")?.select_all();
    for (action, skips_dialog) in [("download", None), ("open-download", Some(false)), ("skip-dialog", Some(true))] {
        results.activate_action(&format!("table.{action}"), None)?;
        assert_eq!(commands.take(), [Asked::AddFound(magnet.to_owned(), skips_dialog)]);
    }
    let name = |label: &Label| label.text() == "an old film";
    let name = find::<Label>(results.upcast_ref(), &name).ok_or("no name")?;
    assert!(name.has_css_class("dim-label"), "a result that was downloaded is gray");

    let entry = |hint: Option<&str>| {
        let is_wanted = |entry: &Entry| entry.is_mapped() && entry.placeholder_text().as_deref() == hint;
        find::<Entry>(main.window.upcast_ref(), &is_wanted).ok_or("no entry")
    };
    let pattern = entry(None)?;
    assert_eq!(pattern.text(), "film");
    let search = |text: &str| {
        pattern.set_text(text);
        pattern.emit_activate();
    };
    let tab_with = |state: &str| {
        let is_wanted = |title: &gtk4::Box| title.is_mapped() && title.tooltip_text().as_deref() == Some(state);
        find::<gtk4::Box>(main.window.upcast_ref(), &is_wanted)
    };
    search("show");
    wait("Results (showing 5 out of 5):")?;
    wait_for("the end", || tab_with("Search has finished"))?;
    wait("3: show in all")?;
    wait("fixture")?;
    let filter = entry(Some("Filter search results..."))?;
    filter.set_text("3?*show");
    wait("Results (showing 1 out of 5):")?;
    filter.set_text("");
    let seeds = |spin: &SpinButton| spin.tooltip_text().as_deref() == Some("Minimum number of seeds");
    find::<SpinButton>(main.window.upcast_ref(), &|spin| spin.is_mapped() && seeds(spin))
        .ok_or("no seeds")?
        .set_value(40.0);
    wait("Results (showing 2 out of 5):")?;

    // The name has none of the words, so only the other mode shows it.
    search("slow");
    wait("Results (showing 0 out of 1):")?;
    assert!(tab_with("Searching...").is_some());
    let modes = |field: &DropDown| field.is_mapped() && field.tooltip_text().is_some();
    find::<DropDown>(main.window.upcast_ref(), &modes).ok_or("no modes")?.set_selected(1);
    wait("Results (showing 1 out of 1):")?;
    assert_eq!(settings.get("Search/FilteringMode", String::new()), "Everywhere");
    click(&main.window, "Stop")?;
    wait_for("the stop", || tab_with("Search aborted"))?;
    search("none");
    wait_for("nothing", || tab_with("Search returned no results"))?;
    // A new tab starts with the mode that was chosen last.
    assert_eq!(find::<DropDown>(main.window.upcast_ref(), &modes).map(|mode| mode.selected()), Some(1));
    search("fail");
    pause()?;
    pattern.activate_action("search.close", None)?;
    search(" ");
    dismiss("Empty search pattern")?;

    let more = |label: &Label| label.is_mapped() && label.text() == "Search plugins...";
    let more = find::<Label>(main.window.upcast_ref(), &more).ok_or("no button for plugins")?;
    more.ancestor(Button::static_type()).and_downcast::<Button>().ok_or("no button")?.emit_clicked();
    let dialog = wait_for("the plugins", || window_with("Installed search plugins:"))?;
    let has = |text: &str| find::<Label>(dialog.upcast_ref(), &|label| label.text() == text).is_some();
    wait_for("the plugin", || (has("Fixture Search") && has("1.2") && has("Yes")).then_some(()))?;
    let list = find::<ColumnView>(dialog.upcast_ref(), &|_| true).ok_or("no list")?;
    list.model().ok_or("no model")?.select_all();
    list.activate_action("plugin.enabled", None)?;
    wait_for("the disabled plugin", || has("No").then_some(()))?;
    assert_eq!(settings.get("SearchEngines/disabledEngines", String::new()), "fixture");
    runtime.block_on(plugins.install(fixture));
    dismiss("Search plugin update")?;
    list.model().ok_or("no model")?.select_all();
    list.activate_action("table.uninstall", None)?;
    dismiss("Uninstall success")?;
    assert!(!has("Fixture Search"));
    dialog.close();
    assert!(!pattern.is_sensitive());

    // Closing the tab waits until everything is written.
    run("search")?;
    let saved = store.load(true);
    let kept: Vec<_> = saved.tabs.iter().map(|tab| (tab.pattern.as_str(), tab.results.len())).collect();
    assert_eq!(kept, [("film", 1), ("show", 5), ("slow", 1), ("none", 0)]);
    assert_eq!(store.load_history(), ["show", "slow", "none", "fail"]);
    main.window.destroy();
    runtime.block_on(plugins.stop());
    Ok(())
}

/// Answers every request with the feed, or with a picture if the path ends so. Returns its address.
/// Returns the address and how often a feed was read.
fn serve_feed() -> Result<(String, Arc<std::sync::atomic::AtomicUsize>), Box<dyn std::error::Error>> {
    const FEED: &str = "<rss version='2.0'><channel><title>Shows</title>
        <item><title>Old film</title><guid>1</guid><pubDate>Tue, 01 Dec 2026 10:00:00 GMT</pubDate>
        <link>http://a.example/1</link><author>Someone</author><enclosure url='http://a.example/1.torrent'
        type='application/x-bittorrent'/><description>&lt;p>A &lt;b>bold&lt;/b> &lt;a href='/2.torrent'>link&lt;/a>
        &lt;img src='{url}/a.svg'>&lt;/p></description></item>
        <item><title>New film</title><guid>2</guid><pubDate>Tue, 01 Dec 2026 12:00:00 GMT</pubDate>
        <link>file:///etc/passwd</link><description>Plain</description></item></channel></rss>";
    let picture = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../../vendor/upstream/src/icons/loading.svg"))?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let url = format!("http://{}", listener.local_addr()?);
    let feed = FEED.replace("{url}", &url);
    let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = Arc::clone(&reads);
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut lines = BufReader::new(&stream).lines().map_while(Result::ok);
            let first = lines.next().unwrap_or_default();
            lines.take_while(|line| !line.is_empty()).for_each(drop);
            let body = if first.contains(".svg") {
                &picture[..]
            } else {
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                feed.as_bytes()
            };
            let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            // The program may have given up.
            let _ = stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(body));
        }
    });
    Ok((url, reads))
}

fn feeds_can_be_read_and_changed() -> Outcome {
    const SETTINGS: &str = "[Network]\nPortForwardingEnabled=false\n\n[BitTorrent]\nSession\\InterfaceAddress=127.0.0.1\n\
        Session\\Port=0\nSession\\DHTEnabled=false\nSession\\LSDEnabled=false\n\n[RSS]\nSession\\FetchDelay=0\n";
    let folder = tempfile::tempdir()?;
    let root = Utf8PathBuf::try_from(folder.path().to_owned())?;
    std::fs::create_dir_all(root.join("test/config"))?;
    std::fs::write(root.join("test/config/test.conf"), SETTINGS)?;
    let options = ProfileOptions { root: Some(root), ..ProfileOptions::default() };
    let profile = Arc::new(Profile::open("test", &options)?);
    let settings = Arc::new(SettingsStore::open(profile.settings_path())?);
    let (log, downloader) = (Arc::new(Log::default()), mr_net::Downloader::new(Arc::clone(&settings)));
    let config = CoreConfig {
        profile: Arc::clone(&profile),
        settings: Arc::clone(&settings),
        log: Arc::clone(&log),
        identity: Identity { fingerprint: "-MR0100-".to_owned(), user_agent: "Millrace/test".to_owned() },
        downloader: downloader.clone(),
        torrenting_port: None,
    };
    let runtime = TestRuntime::new()?;
    let core = runtime.block_on(Core::start(config))?;
    let start = Rss::start(core.handle.clone(), &profile, Arc::clone(&settings), downloader.clone(), Arc::clone(&log));
    let rss = runtime.block_on(start)?;

    let commands: Rc<RefCell<Vec<Asked>>> = Rc::default();
    let engine = RssEngine {
        rss: rss.clone(),
        images: Arc::new(Images::new(&profile.directories.cache, downloader)),
        log: Arc::clone(&log),
        runtime: runtime.handle().clone(),
    };
    let open = || {
        let sent = Rc::clone(&commands);
        let session = SessionSettings::new(Arc::clone(&settings), "/downloads".into());
        let main = MainWindow::new(Arc::clone(&settings), session, move |command| sent.borrow_mut().push(command));
        main.window.present();
        main.offer_rss(engine.clone());
        main
    };
    // The tab is there if the last window had it, and so are its open folders.
    settings.set("GUI/RSSWidget/Enabled", &true);
    settings.set("GUI/RSSWidget/OpenedFolders", &vec!["open".to_owned()]);
    for path in ["open", "open\\inner", "closed", "closed\\hidden"] {
        rss.add_folder(path)?;
    }
    let main = open();
    main.window.activate_action("win.show-rss", None)?;
    pause()?;
    let shown = ["RSS (0)", "open  (0)", "inner  (0)", "closed  (0)", "hidden  (0)"].map(|text| {
        let is_wanted = |label: &Label| label.is_mapped() && label.text() == text;
        find::<Label>(main.window.upcast_ref(), &is_wanted).is_some()
    });
    main.window.destroy();
    ["open", "closed"].into_iter().try_for_each(|path| rss.remove_item(path))?;
    settings.set("GUI/RSSWidget/OpenedFolders", &Vec::<String>::new());
    settings.set("GUI/RSSWidget/Enabled", &false);
    let main = open();
    // The session has to end before an error can be shown, because dropping it while it runs blocks.
    let outcome = feeds_and_rules_work(&main, &rss, &commands, &profile, &settings, folder.path());
    main.window.destroy();
    runtime.block_on(rss.stop());
    runtime.block_on(core.shut_down());
    assert_eq!(shown, [true, true, true, true, false]);
    outcome
}

fn feeds_and_rules_work(
    main: &MainWindow,
    rss: &Rss,
    commands: &RefCell<Vec<Asked>>,
    profile: &Profile,
    settings: &SettingsStore,
    folder: &std::path::Path,
) -> Outcome {
    let label = |text: &str| {
        let is_wanted = |label: &Label| label.is_mapped() && label.text() == text;
        find::<Label>(main.window.upcast_ref(), &is_wanted)
    };
    let wait = |text: &str| wait_for(text, || label(text));
    let bar = find::<gtk4::PopoverMenuBar>(main.window.upcast_ref(), &|_| true).ok_or("no menu bar")?;
    let bar = bar.menu_model().ok_or("no menus")?;
    for is_shown in [true, false] {
        choose_entry(&bar, &main.window, "_RSS Reader")?;
        pause()?;
        assert_eq!(settings.get("GUI/RSSWidget/Enabled", !is_shown), is_shown);
        assert_eq!(label("RSS (0)").is_some(), is_shown);
    }
    main.window.activate_action("win.show-rss", None)?;
    wait("Fetching of RSS feeds is disabled now! You can enable it in application settings.")?;
    let list = || {
        let is_wanted = |list: &ListBox| list.is_mapped() && list.selection_mode() == gtk4::SelectionMode::Multiple;
        find::<ListBox>(main.window.upcast_ref(), &is_wanted).ok_or("no list of feeds")
    };
    let feeds = list()?;
    let run = |action: &str| feeds.activate_action(&format!("feeds.{action}"), None);
    let select = |text: &str| -> Outcome {
        let row = wait(text)?.ancestor(ListBoxRow::static_type()).and_downcast::<ListBoxRow>().ok_or("no row")?;
        feeds.unselect_all();
        feeds.select_row(Some(&row));
        Ok(())
    };
    let fill = |title: &str, texts: &[&str]| -> Outcome {
        let window = wait_for(title, || dialog(title))?;
        let mut entries = Vec::new();
        all::<Entry>(window.upcast_ref(), &mut entries);
        assert_eq!(entries.len(), texts.len());
        entries.iter().zip(texts).for_each(|(entry, text)| entry.set_text(text));
        Ok(click(&window, "OK")?)
    };

    run("new-folder")?;
    fill("Please choose a folder name", &["films"])?;
    wait("films  (0)")?;
    // The folder is selected now, so the feed goes into it. It takes the title of the feed as its name.
    let (url, reads) = serve_feed()?;
    press(&main.window, "feeds.new-feed")?;
    fill("RSS Feed Options", &[&url])?;
    wait_for("the feed", || rss.view().item(&format!("films\\{url}")).map(|_| ()))?;
    run("new-feed")?;
    fill("RSS Feed Options", &[&url])?;
    dismiss(&format!("RSS feed with given URL already exists: {url}."))?;
    dialog("RSS Feed Options").ok_or("the dialog closed")?.close();
    run("update")?;
    wait("Shows  (2)")?;
    wait("films  (2)")?;
    wait("RSS (2)")?;
    let left = |text: &str| Some(label(text)?.compute_bounds(&feeds)?.x());
    let is_indented = || (left("Shows  (2)")? > left("films  (2)")?).then_some(());
    wait_for("the feed to the right of its folder", is_indented)?;
    assert_eq!(settings.get("GUI/RSSWidget/OpenedFolders", Vec::<String>::new()), ["films"]);

    // The newest article is the first. It counts as read once the next one shows.
    let table = || {
        let is_wanted = |table: &ColumnView| table.is_mapped();
        find::<ColumnView>(main.window.upcast_ref(), &is_wanted).ok_or("no articles")
    };
    let model = table()?.model().ok_or("no model")?;
    wait_for("the articles", || (model.n_items() == 2).then_some(()))?;
    let body = || {
        let text = find::<TextView>(main.window.upcast_ref(), &|text: &TextView| text.is_mapped())?;
        let buffer = text.buffer();
        Some(buffer.text(&buffer.start_iter(), &buffer.end_iter(), false).to_string())
    };
    let unread = icons::name("rss_unread_article");
    let is_unread = |image: &Image| image.is_mapped() && image.icon_name().as_deref() == Some(unread.as_str());
    wait_for("the icon of an article", || find::<Image>(main.window.upcast_ref(), &is_unread))?;
    model.select_item(0, true);
    assert_eq!(body().as_deref(), Some("Plain"));
    model.select_item(1, true);
    assert_eq!(body().as_deref().map(str::trim_end), Some("A bold link"));
    wait("Author: Someone")?;
    assert!(label("Feed: Shows").is_none(), "the feed is known from the list");
    wait("Shows  (1)")?;
    let is_loaded = |picture: &gtk4::Picture| picture.paintable().is_some_and(|picture| picture.intrinsic_width() > 0);
    wait_for("the picture", || find::<gtk4::Picture>(main.window.upcast_ref(), &is_loaded))?;
    assert_eq!(std::fs::read_dir(profile.directories.cache.join("rss"))?.count(), 1);
    wait(&format!("Date: {}", mr_net::time::short_date(1_796_119_200)))?;

    // The link in the text is relative to the article, and leads to a torrent.
    let text = find::<TextView>(main.window.upcast_ref(), &|text: &TextView| text.is_mapped()).ok_or("no text")?;
    let place = text.iter_location(&text.buffer().iter_at_offset(8));
    let (x, y) = text.buffer_to_window_coords(gtk4::TextWindowType::Widget, place.x() + 1, place.y() + 1);
    let clicks = text.observe_controllers().iter::<glib::Object>().flatten().collect::<Vec<_>>();
    let mut clicks = clicks.into_iter().filter_map(|found| found.downcast::<GestureClick>().ok());
    let gesture = clicks.find(|click| click.button() == gdk::BUTTON_PRIMARY).ok_or("no click")?;
    gesture.emit_by_name::<()>("released", &[&1_i32, &f64::from(x), &f64::from(y)]);
    assert_eq!(commands.take(), [Asked::Add(vec!["http://a.example/2.torrent".to_owned()])]);

    // A torrent goes to the session, but a file of the user does not.
    model.select_all();
    table()?.activate_action("table.download", None)?;
    assert_eq!(commands.take(), [Asked::Add(vec!["http://a.example/1.torrent".to_owned()])]);
    dismiss(
        "Blocked adding torrent from RSS article. The following article has an unsupported torrent URL and it may be \
        malicious behaviour:\nNew film",
    )?;
    wait("RSS (0)")?;

    // Read articles show in the list of all, but not in that of unread ones.
    select("Unread  (0)")?;
    assert_eq!(model.n_items(), 0);
    select("All")?;
    assert_eq!(model.n_items(), 2);
    let filter = |entry: &Entry| entry.placeholder_text().as_deref() == Some("Filter feed items...");
    let filter = find::<Entry>(main.window.upcast_ref(), &filter).ok_or("no filter")?;
    filter.set_text("OLD");
    assert_eq!(model.n_items(), 1);
    model.select_item(0, true);
    wait("Feed: Shows")?;

    select("Shows  (0)")?;
    run("rename")?;
    fill("Please choose a new name for this RSS feed", &["series"])?;
    wait("series  (0)")?;
    run("edit")?;
    let window = wait_for("the options", || dialog("RSS Feed Options"))?;
    let interval = find::<SpinButton>(window.upcast_ref(), &|_| true).ok_or("no interval")?;
    assert_eq!(interval.text(), "Default");
    interval.set_value(90.0);
    click(&window, "OK")?;
    let interval = || rss.view().item("films\\series")?.feed.as_ref().map(|feed| feed.refresh_interval);
    assert_eq!(interval(), Some(90));
    rules_can_be_edited(main, rss, &url)?;
    every_field_of_a_rule_counts(main, rss, folder)?;

    // The menus of a feed, of an article and of the free place below the feeds.
    filter.set_text("");
    let row_menu = |text: &str| -> Result<gio::MenuModel, Box<dyn std::error::Error>> {
        pause()?;
        Ok(context_menu(&feeds, &wait(text)?)?)
    };
    choose_entry(&row_menu("series  (0)")?, &feeds, "Copy feed URL")?;
    let copied = glib::MainContext::default().block_on(main.window.clipboard().read_text_future())?;
    assert_eq!(copied.as_deref(), Some(url.as_str()));
    wait_for("the articles", || (model.n_items() == 2).then_some(()))?;
    let articles = table()?;
    for (title, link) in [("Old film", Some("http://a.example/1")), ("New film", None)] {
        pause()?;
        let is_title = |label: &Label| label.is_mapped() && label.text() == title;
        let cell = find::<Label>(articles.upcast_ref(), &is_title).ok_or("no such article")?;
        choose_entry(&context_menu(&articles, &cell)?, &articles, "Open news URL")?;
        match link {
            Some(link) => wait_for_link(link)?,
            None => dismiss(
                "Blocked opening RSS article URL. The following article URL is pointing to local file and it may be \
                malicious behaviour:\nNew film",
            )?,
        }
    }
    // The header of an article has the link, too.
    let link = "http://a.example/1";
    model.select_item(1, true);
    let (before, header) = (times_opened(link), wait("Open link")?);
    assert!(header.label().contains(&format!("<a href=\"{link}\">")), "{}", header.label());
    assert!(header.emit_by_name::<bool>("activate-link", &[&link]));
    wait_for("the page", || (times_opened(link) > before).then_some(()))?;
    let reads = || reads.load(std::sync::atomic::Ordering::SeqCst);
    let below = || context_menu_at(&feeds, 5.0, feeds.height() as f32 - 2.0);
    for is_button in [true, false] {
        // A feed that is still being read is not read again.
        pause()?;
        let before = reads();
        if is_button {
            press(&main.window, "feeds.update-all")?;
        } else {
            choose_entry(&below()?, &feeds, "Update all feeds")?;
        }
        wait_for("the update", || (reads() > before).then_some(()))?;
    }
    for (number, is_button) in [(2, true), (3, false)] {
        let address = format!("{url}/{number}");
        select("films  (0)")?;
        press(&main.window, "feeds.new-feed")?;
        fill("RSS Feed Options", &[&address])?;
        let added = || {
            let view = rss.view();
            let is_it = |item: &&mr_rss::ItemView| item.feed.as_ref().is_some_and(|feed| feed.url == address);
            view.items.iter().find(is_it).map(|item| item.name().to_owned())
        };
        wait_for("the new feed", added)?;
        press(&main.window, "feeds.update-all")?;
        wait_for("its articles", || (rss.view().unread() == 2).then_some(()))?;
        pause()?;
        let shown = format!("{}  (2)", added().ok_or("no feed")?);
        select(&shown)?;
        if is_button {
            press(&main.window, "feeds.mark-read")?;
        } else {
            choose_entry(&row_menu(&shown)?, &feeds, "Mark items read")?;
        }
        wait_for("no unread articles", || (rss.view().unread() == 0).then_some(()))?;
        wait("films  (0)")?;
    }
    select("films  (0)")?;
    run("delete")?;
    let question = "Are you sure you want to delete the selected RSS feeds?";
    click(&wait_for("the question", || window_with(question))?, "Yes")?;
    wait_for("the end of the folder", || rss.view().items.is_empty().then_some(()))?;
    wait_for("an empty list", || label("films  (0)").is_none().then_some(()))?;
    Ok(())
}

/// The feed `series` has an article with the title "Old film".
fn rules_can_be_edited(main: &MainWindow, rss: &Rss, url: &str) -> Outcome {
    press(&main.window, "win.rss-rules")?;
    let window = wait_for("the rules", || dialog("RSS Downloader"))?;
    let name = |title: &str, name: &str| -> Outcome {
        let asking = wait_for(title, || dialog(title))?;
        find::<Entry>(asking.upcast_ref(), &|_| true).ok_or("no entry")?.set_text(name);
        Ok(click(&asking, "OK")?)
    };
    let rule = |name: &str| rss.rule_list().into_iter().find(|rule| rule.name == name).ok_or("no rule");
    let check = |title: &str| {
        let is_wanted = |check: &CheckButton| check.label().as_deref() == Some(title);
        find::<CheckButton>(window.upcast_ref(), &is_wanted).ok_or("no check button")
    };
    press(&window, "rules.new")?;
    name("New rule name", "mine")?;
    let mut entries = Vec::new();
    all::<Entry>(window.upcast_ref(), &mut entries);
    let [must_contain, must_not_contain, _, save_path, ..] = &entries[..] else { return Err("no fields".into()) };

    // The matches follow what the user types.
    let table = find::<ColumnView>(window.upcast_ref(), &|_| true).ok_or("no matches")?;
    let matches = table.model().ok_or("no model")?;
    check("series")?.set_active(true);
    wait_for("the feed and both articles", || (matches.n_items() == 3).then_some(()))?;
    must_contain.set_text("old");
    wait_for("the feed and one article", || (matches.n_items() == 2).then_some(()))?;
    let has_sign = || {
        let is_sign = |image: &Image| image.icon_name().as_deref() == Some("mr-dialog-warning") && image.is_visible();
        find::<Image>(window.upcast_ref(), &is_sign).is_some()
    };
    assert!(!has_sign());
    check("Use Regular Expressions")?.set_active(true);
    must_contain.set_text("(");
    assert!(has_sign());
    must_contain.set_text("^old");
    assert!(!has_sign());
    assert_eq!(matches.n_items(), 2);
    let mode = find::<DropDown>(window.upcast_ref(), &|_| true).ok_or("no mode")?;
    assert!(!save_path.is_sensitive());
    mode.set_selected(1);
    save_path.set_text("/tv");

    press(&window, "rules.rename")?;
    name("Rule renaming", "films")?;
    press(&window, "rules.clone")?;
    name("Rule cloning", "films")?;
    dismiss("A rule with this name already exists, please choose another name.")?;
    name("Rule cloning", "copy")?;
    let (films, copy) = (rule("films")?, rule("copy")?);
    assert_eq!((films.must_contain.as_str(), films.uses_regex, films.is_enabled), ("^old", true, true));
    assert_eq!((films.add.auto_tmm, films.add.save_path.as_str()), (Some(false), "/tv"));
    assert_eq!(films.feeds, [url]);
    assert_eq!((copy.add, copy.feeds, copy.is_enabled), (films.add, films.feeds, false));
    assert!(rule("mine").is_err());

    // The copy is selected. Feeds can be changed for several rules at once.
    must_not_contain.set_text("new");
    let is_wanted = |list: &ListBox| list.selection_mode() == gtk4::SelectionMode::Multiple;
    let list = find::<ListBox>(window.upcast_ref(), &is_wanted).ok_or("no list of rules")?;
    let mut checks = Vec::new();
    all::<CheckButton>(list.upcast_ref(), &mut checks);
    assert_eq!(checks.iter().map(CheckButton::is_active).collect::<Vec<_>>(), [false, true], "the copy is off");
    list.select_all();
    assert_eq!(rule("copy")?.must_not_contain, "new");
    assert_eq!(rule("films")?.must_not_contain, "");
    assert!(check("series")?.is_active() && !must_contain.is_sensitive());
    check("series")?.set_active(false);
    assert!(rule("copy")?.feeds.is_empty() && rule("films")?.feeds.is_empty());
    list.unselect_all();
    list.select_row(list.row_at_index(0).as_ref());
    press(&window, "rules.delete")?;
    let question = "Are you sure you want to remove the download rule named 'copy'?";
    click(&wait_for("the question", || window_with(question))?, "Yes")?;
    wait_for("one rule", || (rss.rule_list().len() == 1).then_some(()))?;

    // Closing the window saves, too.
    list.select_row(list.row_at_index(0).as_ref());
    must_not_contain.set_text("last");
    click(&window, "Close")?;
    wait_for("the saved rule", || (rule("films").ok()?.must_not_contain == "last").then_some(()))?;
    Ok(())
}

/// Uses the rule `films`, which is the only one.
fn every_field_of_a_rule_counts(main: &MainWindow, rss: &Rss, folder: &std::path::Path) -> Outcome {
    let mut known = view(vec![torrent(1, |torrent| torrent.tags.extend(Tag::new("old")))]);
    Arc::make_mut(&mut known.categories).add("music", CategoryOptions::default());
    main.update(&known);
    let open = || -> Result<(Window, ListBox), Box<dyn std::error::Error>> {
        press(&main.window, "win.rss-rules")?;
        let window = wait_for("the rules", || dialog("RSS Downloader"))?;
        let is_wanted = |list: &ListBox| list.selection_mode() == gtk4::SelectionMode::Multiple;
        let list = find::<ListBox>(window.upcast_ref(), &is_wanted).ok_or("no list of rules")?;
        list.select_row(list.row_at_index(0).as_ref());
        Ok((window, list))
    };
    let rule = |name: &str| rss.rule_list().into_iter().find(|rule| rule.name == name).ok_or("no rule");
    let fields = |window: &Window| {
        let (mut entries, mut choices, mut numbers) = (Vec::new(), Vec::new(), Vec::new());
        all::<Entry>(window.upcast_ref(), &mut entries);
        all::<DropDown>(window.upcast_ref(), &mut choices);
        all::<SpinButton>(window.upcast_ref(), &mut numbers);
        let entries = <[Entry; 6]>::try_from(entries).map_err(|found| format!("{} entries", found.len()))?;
        let choices = <[DropDown; 12]>::try_from(choices).map_err(|found| format!("{} choices", found.len()))?;
        let numbers = <[SpinButton; 5]>::try_from(numbers).map_err(|found| format!("{} numbers", found.len()))?;
        Ok::<_, String>((entries, choices, numbers))
    };
    let titles = [
        "Torrent Management Mode:",
        "Use another path for incomplete torrents:",
        "Category:",
        "Content layout:",
        "Start torrent:",
        "Stop condition:",
        "Add to top of queue:",
        "Ratio:",
        "Seeding time:",
        "Inactive seeding time:",
        "Mode:",
        "Action when the limit is reached:",
    ];
    // Manual, yes, music, no subfolder, no, files checked, yes, three limits, match all, stop.
    let chosen = [1, 1, 1, 3, 2, 3, 1, 2, 2, 2, 2, 1];
    let values = [-7.0, 12.0, 2.5, 60.0, 30.0];

    let (window, _) = open()?;
    let ([_, _, episodes, save, download, tags], choices, numbers) = fields(&window)?;
    for ((choice, title), index) in choices.iter().zip(titles).zip(chosen) {
        assert_eq!(title_of(choice.upcast_ref()), title);
        choice.set_selected(index);
    }
    numbers.iter().zip(values).for_each(|(number, value)| number.set_value(value));
    save.set_text("/new");
    download.set_text("/partial");
    let has_sign = || {
        let is_sign = |image: &Image| image.icon_name().as_deref() == Some("mr-dialog-warning") && image.is_visible();
        find::<Image>(window.upcast_ref(), &is_sign).is_some()
    };
    episodes.set_text("1x2");
    assert!(has_sign());
    episodes.set_text("1x2;");
    assert!(!has_sign());
    for title in ["Use Smart Episode Filter", "Seed mode"] {
        let field = find_check(&window, title)?;
        assert!(!field.is_active(), "{title}");
        field.set_active(true);
    }
    let is_edit = |button: &Button| button.tooltip_text().as_deref() == Some("Add/remove tags");
    find::<Button>(window.upcast_ref(), &is_edit).ok_or("no button for the tags")?.emit_clicked();
    let tagging = wait_for("the tags", || dialog("Torrent Tags"))?;
    find_check(&tagging, "old")?.set_active(true);
    click(&tagging, "OK")?;
    assert_eq!(tags.text(), "old");
    click(&window, "Close")?;
    wait_for("the end of the window", || dialog("RSS Downloader").is_none().then_some(()))?;
    let films = rule("films")?;
    assert_eq!((films.priority, films.ignore_days, films.is_smart), (-7, 12, true));
    assert_eq!(films.episode_filter, "1x2;");
    let expected = AddOptions {
        category: "music".to_owned(),
        tags: Tag::new("old").into_iter().collect(),
        save_path: "/new".into(),
        use_download_path: Some(true),
        download_path: "/partial".into(),
        to_queue_top: Some(true),
        stopped: Some(true),
        stop_condition: Some(StopCondition::FilesChecked),
        seed_mode: true,
        content_layout: Some(mr_core::ContentLayout::NoSubfolder),
        auto_tmm: Some(false),
        share_limits: ShareLimits {
            ratio: 2.5,
            seeding_minutes: 60,
            inactive_seeding_minutes: 30,
            mode: ShareLimitsMode::MatchAll,
            action: ShareLimitAction::Stop,
        },
        ..AddOptions::default()
    };
    assert_eq!(films.add, expected);

    // Everything shows again.
    let (window, list) = open()?;
    let ([_, _, episodes, save, download, tags], choices, numbers) = fields(&window)?;
    let texts = [episodes, save, download, tags].map(|entry| entry.text().to_string());
    assert_eq!(texts, ["1x2;", "/new", "/partial", "old"]);
    // The category of the rule is the first one offered now.
    let category = choices[2].selected_item().and_downcast::<StringObject>().map(|text| text.string());
    assert_eq!(category.as_deref(), Some("music"));
    let mut shown = choices.map(|choice| choice.selected());
    assert_eq!(std::mem::replace(&mut shown[2], chosen[2]), 0);
    assert_eq!(shown, chosen);
    assert_eq!(numbers.map(|number| number.value()), values);
    assert!(
        find_check(&window, "Use Smart Episode Filter")?.is_active() && find_check(&window, "Seed mode")?.is_active()
    );

    let file = folder.join("in.json");
    std::fs::write(&file, r#"{"imported": {"mustContain": "x", "previouslyMatchedEpisodes": ["1x2"]}}"#)?;
    click(&window, "_Import...")?;
    choose_file("Import RSS rules", &file)?;
    wait_for("the imported rule", || rule("imported").ok())?;
    let episodes = || rss.rules()["imported"]["previouslyMatchedEpisodes"].as_array().map(Vec::len);
    assert_eq!(episodes(), Some(1));
    click(&window, "_Export...")?;
    choose_file("Export RSS rules", &folder.join("out"))?;
    let file = folder.join("out.json");
    let exported = || serde_json::from_slice::<serde_json::Value>(&std::fs::read(&file).ok()?).ok();
    assert_eq!(wait_for("the exported rules", exported)?, rss.rules());

    let menu = |name: &str| -> Result<gio::MenuModel, Box<dyn std::error::Error>> {
        pause()?;
        let is_name = |label: &Label| label.is_mapped() && label.text() == name;
        Ok(context_menu(&list, &find::<Label>(list.upcast_ref(), &is_name).ok_or("no such rule")?)?)
    };
    choose_entry(&menu("imported")?, &list, "Clear downloaded episodes...")?;
    let question = "Are you sure you want to clear the list of downloaded episodes for the selected rule?";
    click(&wait_for("the question", || window_with(question))?, "Yes")?;
    wait_for("no episodes", || (episodes() == Some(0)).then_some(()))?;
    list.select_all();
    choose_entry(&menu("films")?, &list, "Delete selected rules")?;
    let question = "Are you sure you want to remove the selected download rules?";
    click(&wait_for("the question", || window_with(question))?, "Yes")?;
    wait_for("no rules", || rss.rule_list().is_empty().then_some(()))?;
    click(&window, "Close")?;
    wait_for("the end of the window", || dialog("RSS Downloader").is_none().then_some(()))?;
    Ok(())
}

/// The windows for questions have no title.
fn window_with(text: &str) -> Option<Window> {
    let windows = Window::list_toplevels().into_iter().filter_map(|window| window.downcast::<Window>().ok());
    let is_wanted = |label: &Label| label.text() == text;
    windows.filter(|window| window.is_visible()).find(|window| find(window.upcast_ref(), &is_wanted).is_some())
}

/// Closes an alert. GTK lets go of it a little later, and must do so before the window behind it closes.
fn dismiss(message: &str) -> Result<(), String> {
    click(&wait_for(message, || window_with(message))?, "_Close")?;
    while glib::MainContext::default().iteration(false) {}
    Ok(())
}

/// The label of a check button, or else the nearest text before the field.
fn title_of(field: &Widget) -> String {
    let own = field.downcast_ref::<CheckButton>().map(check_text).filter(|text| !text.is_empty());
    if let Some(text) = own {
        return text;
    }
    let is_text = |label: &Label| !label.text().is_empty();
    for at in std::iter::successors(Some(field.clone()), |at| at.parent()) {
        let mut before = std::iter::successors(at.prev_sibling(), |sibling| sibling.prev_sibling());
        if let Some(label) = before.find_map(|sibling| find::<Label>(&sibling, &is_text)) {
            return label.text().to_string();
        }
    }
    String::new()
}

/// Everything that the user can fill in, in the order of the window.
fn inputs(parent: &Widget, found: &mut Vec<Widget>) {
    let types = [CheckButton::static_type(), SpinButton::static_type(), DropDown::static_type()];
    if types.contains(&parent.type_()) || parent.is::<Entry>() || parent.is::<TextView>() {
        found.push(parent.clone());
        return;
    }
    std::iter::successors(parent.first_child(), |child| child.next_sibling()).for_each(|child| inputs(&child, found));
}

/// What the fields of the options show. Fields that do not count now, and passwords for the Web UI, are left out.
fn shown_options(window: &Window) -> Vec<(String, String)> {
    let mut fields = Vec::new();
    inputs(window.upcast_ref(), &mut fields);
    let is_secret = |entry: &Entry| entry.placeholder_text().as_deref() == Some("Change current password");
    fields.retain(|field| field.is_sensitive() && !field.downcast_ref::<Entry>().is_some_and(is_secret));
    let shown = |field: &Widget| {
        if let Some(check) = field.downcast_ref::<CheckButton>() {
            check.is_active().to_string()
        } else if let Some(number) = field.downcast_ref::<SpinButton>() {
            number.value().to_string()
        } else if let Some(choice) = field.downcast_ref::<DropDown>() {
            choice.selected_item().and_downcast::<StringObject>().map_or_else(String::new, |text| text.string().into())
        } else if let Some(entry) = field.downcast_ref::<Entry>() {
            entry.text().into()
        } else {
            let text = field.downcast_ref::<TextView>().map(TextView::buffer);
            text.map_or_else(String::new, |text| text.text(&text.start_iter(), &text.end_iter(), false).into())
        }
    };
    fields.iter().map(|field| (title_of(field), shown(field))).collect()
}

/// Gives every field another value, and all check buttons the same.
fn change_options(window: &Window, is_on: bool) {
    let mut fields = Vec::new();
    inputs(window.upcast_ref(), &mut fields);
    for field in fields {
        if let Some(check) = field.downcast_ref::<CheckButton>() {
            check.set_active(is_on);
        } else if let Some(number) = field.downcast_ref::<SpinButton>() {
            let old = number.value();
            number.set_value(old + 3.0);
            if number.value() == old {
                number.set_value(old - 3.0);
            }
        } else if let Some(choice) = field.downcast_ref::<DropDown>() {
            let count = choice.model().map_or(0, |model| model.n_items());
            choice.set_selected(if choice.selected() + 1 < count { choice.selected() + 1 } else { 0 });
        } else if let Some(entry) = field.downcast_ref::<Entry>().filter(|entry| entry.is_editable()) {
            // An address comes back in its normal form, so this has to be one.
            let is_address = title_of(&field).starts_with("IP address reported to trackers");
            let address = if is_on { "10.0.0.7" } else { "10.0.0.8" };
            entry.set_text(&if is_address { address.to_owned() } else { format!("{}7777777", entry.text()) });
        } else if let Some(text) = field.downcast_ref::<TextView>().filter(|text| text.is_editable()) {
            text.buffer().set_text("x7");
        }
    }
}

fn the_options_reach_the_settings() -> Outcome {
    let folder = tempfile::tempdir()?;
    let root = Utf8PathBuf::try_from(folder.path().to_owned())?;
    std::fs::create_dir_all(root.join("test/config"))?;
    std::fs::write(root.join("test/config/test.conf"), OFFLINE)?;
    let options = ProfileOptions { root: Some(root), ..ProfileOptions::default() };
    let profile = Arc::new(Profile::open("test", &options)?);
    let settings = Arc::new(SettingsStore::open(profile.settings_path())?);
    let (log, downloader) = (Arc::new(Log::default()), mr_net::Downloader::new(Arc::clone(&settings)));
    let runtime = TestRuntime::new()?;
    let _guard = runtime.enter();
    let core = runtime.block_on(Core::start(CoreConfig {
        profile: Arc::clone(&profile),
        settings: Arc::clone(&settings),
        log: Arc::clone(&log),
        identity: Identity { fingerprint: "-MR0100-".to_owned(), user_agent: "Millrace/test".to_owned() },
        downloader: downloader.clone(),
        torrenting_port: None,
    }))?;
    let data = &profile.directories.data;
    let start = Rss::start(core.handle.clone(), &profile, Arc::clone(&settings), downloader.clone(), Arc::clone(&log));
    let rss = runtime.block_on(start)?;
    let plugins = SearchPlugins::new(Arc::clone(&settings), Arc::clone(&log), downloader.clone(), data);
    let web = WebUi::new(WebConfig {
        core: core.handle.clone(),
        settings: Arc::clone(&settings),
        profile: Arc::clone(&profile),
        log: Arc::clone(&log),
        watched_folders: WatchedFolders::load(&profile, &settings, Arc::clone(&log)),
        downloader: downloader.clone(),
        services: Arc::new(mr_net::Services::new(
            Arc::clone(&settings),
            downloader,
            log.reporter(),
            mr_net::Sites::at("http://127.0.0.1:1"),
            data.clone(),
        )),
        rss: rss.clone(),
        search: SearchJobs::load(plugins, Arc::clone(&settings), Arc::clone(&log), data),
        upstream_version: "5.3.1",
        upstream_api_version: "2.16.2",
        launch_time: 0,
        is_enabled_by_default: false,
        apply_log_settings: Box::new(|| ()),
        shut_down: Box::new(|| ()),
        temporary_password: None,
    });
    let session = SessionSettings::new(Arc::clone(&settings), "/downloads".into());
    let main = MainWindow::new(Arc::clone(&settings), session, |_| ());
    main.window.present();
    main.offer_options(OptionsEngine {
        preferences: web.preferences(),
        core: core.handle.clone(),
        runtime: runtime.handle().clone(),
    });
    let open = |action: &str| -> Result<Window, Box<dyn std::error::Error>> {
        main.window.activate_action(&format!("win.{action}"), None)?;
        Ok(wait_for("the options", || dialog("Preferences"))?)
    };
    let close = |window: &Window, button: &str| -> Outcome {
        click(window, button)?;
        Ok(wait_for("the end of the dialog", || dialog("Preferences").is_none().then_some(()))?)
    };

    // Nothing is written unless the user changes it.
    let before = settings.get("BitTorrent/Session/MaxConnections", -7);
    close(&open("options")?, "OK")?;
    assert_eq!(settings.get("BitTorrent/Session/MaxConnections", -7), before);

    let window = open("options")?;
    let pages = find::<ListBox>(window.upcast_ref(), &|_| true).ok_or("no list of pages")?;
    let shown_page = || pages.selected_row().map(|row| row.index());
    let check = |title: &str| {
        let is_wanted = |check: &CheckButton| check.label().as_deref() == Some(title);
        find::<CheckButton>(window.upcast_ref(), &is_wanted).ok_or_else(|| format!("no check button {title}"))
    };
    let is_apply = |button: &Button| button.label().as_deref() == Some("Apply");
    let apply = find::<Button>(window.upcast_ref(), &is_apply).ok_or("no button")?;
    assert_eq!(shown_page(), Some(0));
    let mut labels = Vec::new();
    all::<Label>(window.upcast_ref(), &mut labels);
    let wiki = "<a href=\"https://github.com/qbittorrent/qBittorrent/wiki/List-of-known-alternate-WebUIs\">List of \
        alternative WebUI</a>";
    assert!(labels.iter().any(|label| label.label() == wiki), "no link to the list of other WebUIs");
    assert!(!apply.is_sensitive());
    check("Append .!qB extension to incomplete files")?.set_active(true);
    assert!(apply.is_sensitive());
    check("Enable recursive download dialog")?.set_active(false);
    check("Enable anonymous mode")?.set_active(true);
    apply.emit_clicked();
    let is_saved = || settings.get("BitTorrent/Session/AddExtensionToIncompleteFiles", false).then_some(());
    wait_for("the change", is_saved)?;
    assert!(settings.get("BitTorrent/Session/AnonymousModeEnabled", false));
    assert!(settings.get("Preferences/Advanced/DisableRecursiveDownload", false));
    assert!(!apply.is_sensitive());

    // A login that is too short keeps the dialog open, on its page.
    check("Web User Interface (Remote control)")?.set_active(true);
    click(&window, "OK")?;
    dismiss("The WebUI password must be at least 6 characters long.")?;
    assert_eq!(shown_page(), Some(7));
    check("Web User Interface (Remote control)")?.set_active(false);

    // Addresses are banned as soon as the list is accepted.
    window.activate_action("options.ban-list", None)?;
    let bans = wait_for("the ban list", || dialog("List of banned IP addresses"))?;
    let entry = find::<Entry>(bans.upcast_ref(), &|_| true).ok_or("no entry")?;
    let is_add = |button: &Button| button.label().as_deref() == Some("Ban IP");
    let add = find::<Button>(bans.upcast_ref(), &is_add).ok_or("no button")?;
    entry.set_text("10.0.0");
    assert!(!add.is_sensitive());
    for text in ["10.0.0.1", "10.0.0.1 - 10.0.0.9"] {
        entry.set_text(text);
        assert!(add.is_sensitive());
        add.emit_clicked();
    }
    entry.set_text("10.0.0.1");
    add.emit_clicked();
    dismiss("The entered IP is already banned.")?;
    click(&bans, "OK")?;
    let banned = || core.handle.settings().banned_addresses();
    wait_for("the bans", || (banned() == ["10.0.0.1", "10.0.0.1 - 10.0.0.9"]).then_some(()))?;

    window.activate_action("options.subnets", None)?;
    let subnets = wait_for("the subnets", || dialog("List of whitelisted IP subnets"))?;
    find::<Entry>(subnets.upcast_ref(), &|_| true).ok_or("no entry")?.set_text("172.17.32.9/24");
    click(&subnets, "Add subnet")?;
    click(&subnets, "OK")?;
    assert_eq!(settings.get("WebUI/AuthSubnetWhitelist", Vec::<String>::new()), ["172.17.32.0/24"]);
    close(&window, "OK")?;
    assert_eq!(settings.get("OptionsDialog/LastViewedPage", -1), 7);
    let window = open("options")?;
    let pages = find::<ListBox>(window.upcast_ref(), &|_| true).ok_or("no list of pages")?;
    assert_eq!(pages.selected_row().map(|row| row.index()), Some(7));
    close(&window, "Cancel")?;

    // A new cookie comes after the selected one.
    let downloader = core.handle.downloader();
    let cookie = |name: &str| mr_net::Cookie { name: name.to_owned(), ..mr_net::Cookie::default() };
    downloader.set_cookies(vec![cookie("first"), cookie("last")]);
    main.window.activate_action("win.cookies", None)?;
    let window = wait_for("the cookies", || dialog("Manage Cookies"))?;
    let labels = || {
        let mut labels = Vec::new();
        all::<EditableLabel>(window.upcast_ref(), &mut labels);
        labels.into_iter().filter(|label| label.is_mapped()).collect::<Vec<_>>()
    };
    wait_for("two rows", || (labels().len() == 10).then_some(()))?;
    let press = |tooltip: &str| -> Outcome {
        let is_wanted = |button: &Button| button.tooltip_text().as_deref() == Some(tooltip);
        find::<Button>(window.upcast_ref(), &is_wanted).ok_or("no button")?.emit_clicked();
        Ok(())
    };
    press("Add cookie")?;
    wait_for("three rows", || (labels().len() == 15).then_some(()))?;
    let is_dated = |label: &EditableLabel| label.text().starts_with("20");
    assert_eq!(labels().iter().filter(|label| is_dated(label)).count(), 1);
    let is_empty_row = |label: &EditableLabel| {
        let row = label.parent().and_then(|cell| cell.parent());
        let mut cells = Vec::new();
        row.inspect(|row| all::<EditableLabel>(row, &mut cells));
        cells.iter().any(is_dated)
    };
    let name = labels().into_iter().filter(is_empty_row).nth(2).ok_or("no new row")?;
    name.start_editing();
    name.set_text("middle");
    name.stop_editing(true);
    click(&window, "OK")?;
    let names = || downloader.cookies().into_iter().map(|cookie| cookie.name).collect::<Vec<_>>();
    assert_eq!(names(), ["first", "middle", "last"]);
    main.window.activate_action("win.cookies", None)?;
    let window = wait_for("the cookies", || dialog("Manage Cookies"))?;
    let is_wanted = |button: &Button| button.tooltip_text().as_deref() == Some("Delete selected cookies");
    find::<Button>(window.upcast_ref(), &is_wanted).ok_or("no button")?.emit_clicked();
    click(&window, "OK")?;
    assert_eq!(names(), ["middle", "last"]);

    main.window.activate_action("win.about", None)?;
    let window = wait_for("the dialog", || dialog("About Millrace"))?;
    let has = |wanted: &str| find::<Label>(window.upcast_ref(), &|label: &Label| label.text() == wanted).is_some();
    let gtk = format!("{}.{}.{}", gtk4::major_version(), gtk4::minor_version(), gtk4::micro_version());
    assert!(has(&gtk) && has(&mr_engine::versions().libtorrent));
    let mut texts = Vec::new();
    all::<TextView>(window.upcast_ref(), &mut texts);
    let texts: Vec<_> = texts.iter().map(TextView::buffer).collect();
    let starts = |index: usize, start: &str| {
        let text = texts[index].text(&texts[index].start_iter(), &texts[index].end_iter(), false);
        text.trim_start().starts_with(start)
    };
    assert_eq!(texts.len(), 3);
    assert!(starts(0, "I would first like to thank") && starts(1, "I would like to thank the people"));
    assert!(starts(2, "GNU GENERAL PUBLIC LICENSE"));
    window.close();

    main.window.activate_action("win.create-torrent", None)?;
    wait_for("the creator", || dialog("Torrent Creator"))?.close();
    wait_for("its end", || dialog("Torrent Creator").is_none().then_some(()))?;
    let source = Utf8PathBuf::try_from(folder.path().join("shared"))?;
    std::fs::create_dir(&source)?;
    std::fs::write(source.join("large"), vec![1; 40_000])?;
    std::fs::write(source.join(".hidden"), "hidden")?;
    let handle = &core.handle;
    wait_for("the session", || handle.view().is_restored.then_some(()))?;
    let creator = CreatorDialog::new(&main.window, &settings, handle.clone(), runtime.handle().clone());
    creator.window.present();
    let window = creator.window.clone();
    creator.set_source(source.as_str());
    let mut choices = Vec::new();
    all::<DropDown>(window.upcast_ref(), &mut choices);
    assert_eq!(choices.iter().map(DropDown::selected).collect::<Vec<_>>(), [1, 0]);
    // V1 with pieces of 16 KiB.
    choices[0].set_selected(2);
    choices[1].set_selected(1);
    click(&window, "Calculate number of pieces:")?;
    // The window goes on while the files are read.
    let is_calculating = |label: &Label| label.text() == "Calculating...";
    assert!(find::<Label>(window.upcast_ref(), &is_calculating).is_some());
    let has = |wanted: &str| find::<Label>(window.upcast_ref(), &|label: &Label| label.text() == wanted).is_some();
    wait_for("the count", || has("3").then_some(()))?;
    let mut texts = Vec::new();
    all::<TextView>(window.upcast_ref(), &mut texts);
    texts[0].buffer().set_text("http://127.0.0.1:1/a\n\nhttp://127.0.0.1:1/b\n");
    texts[2].buffer().set_text("a comment");
    let limits = find_check(&window, "Ignore share ratio limits for this torrent")?;
    assert!(!limits.is_sensitive());
    find_check(&window, "Start seeding immediately")?.set_active(true);
    limits.set_active(true);
    creator.create(source.with_file_name("made"));
    let file = source.with_file_name("made.torrent");
    dismiss(&format!("Torrent created:\n{file}"))?;
    let made = || handle.view().torrents.values().find(|torrent| torrent.name == "shared").cloned();
    let torrent = wait_for("the torrent", || made().filter(|torrent| torrent.state == TorrentState::StalledUploading))?;
    assert_eq!(torrent.save_path, folder.path().to_str().ok_or("no path")?);
    assert_eq!(torrent.share_limits.ratio, -1.0);
    let read = AddParams::from_torrent(&std::fs::read(&file)?, handle.load_limits())?;
    let trackers: Vec<_> = read.fields().trackers.into_iter().map(|tracker| (tracker.url, tracker.tier)).collect();
    assert_eq!(trackers, [("http://127.0.0.1:1/a".to_owned(), 0), ("http://127.0.0.1:1/b".to_owned(), 1)]);
    // Without its content, there is nothing to make.
    creator.set_source(source.join(".hidden").as_str());
    creator.create(source.with_file_name("other.torrent"));
    let reason =
        "Create new torrent file failed. Reason: All files have been filtered out by 'Ignore dotfiles' option.";
    dismiss(reason)?;
    window.close();
    assert_eq!(settings.get("TorrentCreator/TorrentFormat", 0), 2);
    assert_eq!(settings.get("TorrentCreator/Comments", String::new()), "a comment");

    // The connection button of the status bar leads to its page.
    let window = open("connection-options")?;
    let pages = find::<ListBox>(window.upcast_ref(), &|_| true).ok_or("no list of pages")?;
    assert_eq!(pages.selected_row().map(|row| row.index()), Some(2));
    close(&window, "Cancel")?;

    // So does the notice that stands in for the speed graphs.
    settings.set("SpeedWidget/Enabled", &false);
    main.window.activate_action("win.tab-5", None)?;
    let is_notice = |label: &Label| label.is_mapped() && label.text().contains("Speed graphs are disabled");
    // Without news from the session, the tab looks at its setting only with its next sample.
    let notice = wait_for("the notice", || find::<Label>(main.window.upcast_ref(), &is_notice))?;
    assert!(notice.emit_by_name::<bool>("activate-link", &[&"options"]));
    let window = wait_for("the options", || dialog("Preferences"))?;
    let pages = find::<ListBox>(window.upcast_ref(), &|_| true).ok_or("no list of pages")?;
    assert_eq!(pages.selected_row().map(|row| row.index()), Some(8));
    close(&window, "Cancel")?;
    settings.set("SpeedWidget/Enabled", &true);

    main.offer_rss(RssEngine {
        rss: rss.clone(),
        images: Arc::new(Images::new(&profile.directories.cache, core.handle.downloader().clone())),
        log: Arc::clone(&log),
        runtime: runtime.handle().clone(),
    });
    let read = || runtime.block_on(web.preferences().read()).map_err(|error| error.to_string());
    let watched = web.preferences().watched_folders().clone();
    let outcome = option_buttons_work(&open, &close, &settings, &read, &watched, folder.path())
        .and_then(|()| options_come_back(&open, &close));
    main.window.destroy();
    runtime.block_on(web.stop());
    runtime.block_on(rss.stop());
    runtime.block_on(core.shut_down());
    // Its last pass turned everything on.
    assert!(outcome.is_err() || settings.get("WebUI/Enabled", false));
    outcome
}

type ReadPreferences<'a> = &'a dyn Fn() -> Result<serde_json::Map<String, serde_json::Value>, String>;

/// Accepts one connection after the other. Returns the address and how often a client came.
fn serve(answer: &'static str) -> Result<(String, Arc<std::sync::atomic::AtomicUsize>), std::io::Error> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?.to_string();
    let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = Arc::clone(&count);
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if answer.starts_with("HTTP") {
                BufReader::new(&stream)
                    .lines()
                    .map_while(Result::ok)
                    .take_while(|line| !line.is_empty())
                    .for_each(drop);
            }
            // The program may have given up.
            let _ = stream.write_all(answer.as_bytes());
        }
    });
    Ok((address, count))
}

/// The buttons that act at once, and what the round trip cannot compare.
fn option_buttons_work(
    open: OpenWindow,
    close: &dyn Fn(&Window, &str) -> Outcome,
    settings: &SettingsStore,
    read: ReadPreferences,
    watched: &WatchedFolders,
    folder: &std::path::Path,
) -> Outcome {
    let field = |window: &Window, title: &str| {
        let mut fields = Vec::new();
        inputs(window.upcast_ref(), &mut fields);
        fields.into_iter().find(|field| title_of(field) == title).ok_or_else(|| format!("no field {title}"))
    };
    let hinted = |window: &Window, hint: &str| {
        let is_wanted = |entry: &Entry| entry.placeholder_text().as_deref() == Some(hint);
        find::<Entry>(window.upcast_ref(), &is_wanted).ok_or_else(|| format!("no entry {hint}"))
    };

    let (mail_server, mails) = serve("554 no\r\n")?;
    settings.set("Preferences/MailNotification/enabled", &true);
    settings.set("Preferences/MailNotification/smtp_server", &mail_server);
    settings.set("Preferences/MailNotification/SMTPEncryptionType", &"None".to_owned());
    settings.set("Preferences/MailNotification/email", &"you@example.org".to_owned());
    let filter = folder.join("filter.p2p");
    std::fs::write(&filter, "bad:1.2.3.4-1.2.3.5\n")?;
    let monitored = Utf8PathBuf::try_from(folder.join("monitored"))?;
    std::fs::create_dir(&monitored)?;
    watched.update(|folders| {
        folders.insert(monitored.clone(), Default::default());
    });

    // What these do is up to other tests.
    for (title, key, is_on) in [
        ("Inhibit system sleep when torrents are downloading", "General/PreventFromSuspendWhenDownloading", false),
        ("Inhibit system sleep when torrents are seeding", "General/PreventFromSuspendWhenSeeding", false),
        ("Minimize Millrace to notification area", "General/MinimizeToTray", false),
        ("Close Millrace to notification area", "General/CloseToTray", true),
        ("Show Millrace in notification area", "General/SystrayEnabled", true),
        ("Bring torrent dialog to the front", "", true),
        ("Use icons from system theme", "Advanced/useSystemIconTheme", false),
        ("Display notifications", "", true),
        ("Display notifications for added torrents", "", false),
    ] {
        let key = match title {
            "Bring torrent dialog to the front" => "AddNewTorrentDialog/TopLevel".to_owned(),
            "Display notifications" => "GUI/Notifications/Enabled".to_owned(),
            "Display notifications for added torrents" => "Application/GUI/Notifications/TorrentAdded".to_owned(),
            _ => format!("Preferences/{key}"),
        };
        for is_on in [!is_on, is_on] {
            let window = open("options")?;
            let field = field(&window, title).or_else(|_| find_check(&window, title).map(|check| check.upcast()))?;
            let check = field.downcast::<CheckButton>().map_err(|_| format!("{title} is no check button"))?;
            assert_eq!(check.is_active(), !is_on, "{title}");
            check.set_active(is_on);
            close(&window, "OK")?;
            wait_for(title, || (settings.get(&key, !is_on) == is_on).then_some(()))?;
        }
    }
    let window = open("options")?;
    let timeout = field(&window, "Notification timeout [0: infinite, -1: system default]")?;
    timeout.downcast::<SpinButton>().map_err(|_| "no number")?.set_value(7000.0);
    let style = field(&window, "Tray icon style:")?;
    style.downcast::<DropDown>().map_err(|_| "no choice")?.set_selected(1);
    // The first of the schemes is the dark one.
    let scheme = field(&window, "Color scheme:")?;
    scheme.downcast::<DropDown>().map_err(|_| "no choice")?.set_selected(0);
    close(&window, "OK")?;
    let is_saved = || {
        let style = settings.get("Appearance/TrayIconStyle", String::new());
        let scheme = settings.get("Appearance/ColorScheme", String::new());
        let is_saved = style == "Monochrome" && scheme == "Dark";
        (settings.get("GUI/Notifications/Timeout", -1) == 7000 && is_saved).then_some(())
    };
    wait_for("the timeout, the style and the scheme", is_saved)?;

    let window = open("options")?;
    let hint = |entry: Entry| entry.tooltip_text().unwrap_or_default().to_string();
    assert_eq!(hint(hinted(&window, "Millrace_notification@example.com")?), "Provide the sending email address.");
    assert!(hint(hinted(&window, "smtp.example.com:465")?).contains("on port 465"));
    let is_group = |frame: &gtk4::Frame| frame.label().as_deref() == Some("Status Bar");
    let group = find::<gtk4::Frame>(window.upcast_ref(), &is_group).ok_or("no group for the status bar")?;
    let mut checks = Vec::new();
    all::<CheckButton>(group.upcast_ref(), &mut checks);
    assert_eq!(checks.iter().map(check_text).collect::<Vec<_>>(), ["Show free disk space", "Show external IP"]);
    let siblings = |frame: &gtk4::Frame| -> Vec<String> {
        let first = frame.parent().and_then(|parent| parent.first_child());
        let frames = std::iter::successors(first, |widget| widget.next_sibling());
        frames.filter_map(|widget| Some(widget.downcast::<gtk4::Frame>().ok()?.label()?.into())).collect()
    };
    let groups = ["Interface", "Transfer List", "Torrent Content View", "Status Bar", "Desktop", "Power Management"];
    assert_eq!(siblings(&group)[..6], groups);
    let is_group = |frame: &gtk4::Frame| frame.label().as_deref() == Some("When adding a duplicate torrent");
    let group = find::<gtk4::Frame>(window.upcast_ref(), &is_group).ok_or("no group for duplicates")?;
    let mut checks = Vec::new();
    all::<CheckButton>(group.upcast_ref(), &mut checks);
    let duplicates = ["Merge trackers to existing torrent", "Ask to merge trackers for manually added torrent"];
    assert_eq!(checks.iter().map(check_text).collect::<Vec<_>>(), duplicates);

    // Quotes around the path of a program are no part of it, so no file has that name.
    let python = hinted(&window, "(Auto detect if empty)")?;
    let warning = || python.icon_tooltip_text(gtk4::EntryIconPosition::Secondary).map(String::from);
    let file = filter.to_str().ok_or("no path")?;
    for (path, expected) in [
        (format!("\"{file}\""), Some("Path does not exist")),
        (folder.to_string_lossy().into_owned(), Some("Path does not point to a file")),
        (file.to_owned(), None),
    ] {
        python.set_text(&path);
        assert_eq!(warning().as_deref(), expected, "{path}");
    }
    python.set_text("");
    let port =
        field(&window, "Port used for incoming connections:")?.downcast::<SpinButton>().map_err(|_| "no number")?;
    port.set_value(0.0);
    click(&window, "Random")?;
    assert!((1024.0..=65_535.0).contains(&port.value()));

    window.activate_action("options.test-mail", None)?;
    dismiss(
        "Attempted to send test email.\nCheck your inbox to confirm success.\nCheck the Execution Log for errors.",
    )?;
    wait_for("the mail", || (mails.load(std::sync::atomic::Ordering::SeqCst) > 0).then_some(()))?;

    let mut entries = Vec::new();
    all::<Entry>(window.upcast_ref(), &mut entries);
    let is_filter = |entry: &&Entry| title_of(entry.upcast_ref()) == "Filter path (.dat, .p2p, .p2b):";
    entries.iter().find(is_filter).ok_or("no filter")?.set_text(filter.to_str().ok_or("no path")?);
    window.activate_action("options.reload-filter", None)?;
    dismiss("Successfully parsed the provided IP filter: 1 rules were applied.")?;

    window.activate_action("options.rss-rules", None)?;
    wait_for("the rules", || dialog("RSS Downloader"))?.close();
    wait_for("their end", || dialog("RSS Downloader").is_none().then_some(()))?;

    // The key counts at once, and the user sees only its ends.
    let key = hinted(&window, "Generate a key")?;
    let saved = || -> Result<String, String> {
        Ok(read()?.get("web_ui_api_key").and_then(|key| key.as_str()).unwrap_or_default().to_owned())
    };
    let answer = |action: &str, question: &str| -> Outcome {
        window.activate_action(&format!("options.{action}"), None)?;
        Ok(click(&wait_for(question, || window_with(question))?, "Yes")?)
    };
    assert!(key.text().is_empty());
    answer("renew-api-key", "Generate an API key? This key can be used to interact with Millrace's API.")?;
    wait_for("the key", || (!key.text().is_empty()).then_some(()))?;
    let (first, shown) = (saved()?, key.text());
    assert!(
        !first.is_empty() && shown != first && shown[..4] == first[..4] && shown.ends_with(&first[first.len() - 6..])
    );
    window.activate_action("options.copy-api-key", None)?;
    let copied = glib::MainContext::default().block_on(window.clipboard().read_text_future())?;
    assert_eq!(copied.as_deref(), Some(first.as_str()));
    let question =
        "Rotate this API key? The current key will immediately stop working and a new key will be generated.";
    answer("renew-api-key", question)?;
    wait_for("another key", || (key.text() != shown).then_some(()))?;
    assert_ne!(saved()?, first);
    answer("delete-api-key", "Delete this API key? The current key will immediately stop working.")?;
    wait_for("no key", || key.text().is_empty().then_some(()))?;
    assert_eq!(saved()?, "");

    let (list, _) = serve("HTTP/1.1 200 OK\r\nContent-Length: 22\r\nConnection: close\r\n\r\nhttp://127.0.0.1:1/ann")?;
    find_check(&window, "Automatically append trackers from URL to new downloads:")?.set_active(true);
    let url = field(&window, "URL:")?.downcast::<Entry>().map_err(|_| "no entry")?;
    url.set_text(&format!("http://{list}/"));

    let password = || settings.get("WebUI/Password_PBKDF2", Vec::<u8>::new());
    let old = password();
    let typed = hinted(&window, "Change current password")?;
    typed.set_text("long password");

    let row = |window: &Window| -> Option<ListBoxRow> {
        let is_wanted = |label: &Label| label.text() == monitored.as_str();
        find::<Label>(window.upcast_ref(), &is_wanted)?.ancestor(ListBoxRow::static_type()).and_downcast()
    };
    let choose = |window: &Window| -> Outcome {
        let row = row(window).ok_or("no watched folder")?;
        row.parent().and_downcast::<ListBox>().ok_or("no list")?.select_row(Some(&row));
        Ok(())
    };
    choose(&window)?;
    click(&window, "Options..")?;
    let asking = wait_for("the options of the folder", || dialog("Watched Folder Options"))?;
    find_check(&asking, "Recursive mode")?.set_active(true);
    click(&asking, "OK")?;
    click(&window, "Apply")?;
    wait_for("the password", || (password() != old).then_some(()))?;
    let new = password();
    // An empty field leaves the password as it is, and is no reason to complain.
    typed.set_text("");
    close(&window, "OK")?;
    wait_for("the watched folder", || {
        watched.folders().get(&monitored).is_some_and(|options| options.recursive).then_some(())
    })?;
    let fetched = || {
        Some(read().ok()?.get("add_trackers_url_list")?.as_str()?.contains("127.0.0.1:1/ann")).filter(|found| *found)
    };
    wait_for("the fetched trackers", fetched)?;

    let window = open("options")?;
    let is_fetched = |text: &TextView| {
        let buffer = text.buffer();
        buffer.text(&buffer.start_iter(), &buffer.end_iter(), false).contains("127.0.0.1:1/ann")
    };
    find::<TextView>(window.upcast_ref(), &is_fetched).ok_or("the fetched trackers do not show")?;
    find_check(&window, "Automatically append trackers from URL to new downloads:")?.set_active(false);
    choose(&window)?;
    let is_remove = |button: &Button| button.label().as_deref() == Some("Remove");
    find::<Button>(window.upcast_ref(), &is_remove).ok_or("no button")?.emit_clicked();
    assert!(row(&window).is_none());
    close(&window, "OK")?;
    wait_for("the end of the watched folder", || watched.folders().is_empty().then_some(()))?;
    pause()?;
    assert!(window_with("WebUI password must be at least 6 characters long").is_none());
    assert_eq!(password(), new);

    let window = open("options")?;
    let is_add = |button: &Button| {
        let next = button.next_sibling().and_downcast::<Button>().and_then(|next| next.label());
        button.label().as_deref() == Some("Add...") && next.as_deref() == Some("Options..")
    };
    find::<Button>(window.upcast_ref(), &is_add).ok_or("no button to add a folder")?.emit_clicked();
    choose_file("Select folder to monitor", monitored.as_std_path())?;
    let asking = wait_for("the options of the new folder", || dialog("Watched Folder Options"))?;
    find_check(&asking, "Recursive mode")?.set_active(true);
    let ratio = find::<SpinButton>(asking.upcast_ref(), &|_| true).ok_or("no ratio")?;
    let own_ratio = ratio.parent().and_then(|value| value.prev_sibling()).and_downcast::<DropDown>();
    own_ratio.ok_or("no choice for the ratio")?.set_selected(2);
    ratio.set_value(3.0);
    click(&asking, "OK")?;
    assert!(row(&window).is_some() && watched.folders().is_empty());
    assert_eq!(settings.get("Preferences/Downloads/ScanDirsLastPath", String::new()), monitored.as_str());
    find::<Button>(window.upcast_ref(), &is_add).ok_or("no button to add a folder")?.emit_clicked();
    chooser_starts_in("Select folder to monitor", folder)?;
    find_check(&window, "Update my dynamic domain name")?.set_active(true);
    let service = field(&window, "Service:")?.downcast::<DropDown>().map_err(|_| "no choice")?;
    for (index, link) in [(0, "https://account.dyn.com/entrance/"), (1, "https://www.noip.com/remote-access")] {
        service.set_selected(index);
        click(&window, "Register")?;
        wait_for_link(link)?;
    }
    find_check(&window, "Update my dynamic domain name")?.set_active(false);
    service.set_selected(0);
    close(&window, "OK")?;
    let is_watched = || watched.folders().get(&monitored).is_some_and(|options| options.recursive).then_some(());
    wait_for("the new watched folder", is_watched)?;
    assert_eq!(watched.folders()[&monitored].add.share_limits.ratio, 3.0);
    watched.update(|folders| folders.clear());
    Ok(())
}

/// Every field shows again what the user left there.
fn options_come_back(open: OpenWindow, close: &dyn Fn(&Window, &str) -> Outcome) -> Outcome {
    // Only the third proxy type has every field, and that is the choice of the third pass.
    for is_on in [true, false, true] {
        let window = open("options")?;
        change_options(&window, is_on);
        let expected = shown_options(&window);
        let least = if is_on { 200 } else { 100 };
        if expected.len() < least {
            return Err(format!("only {} fields", expected.len()).into());
        }
        close(&window, "OK")?;
        // The settings are written in the background.
        let mut shown = Vec::new();
        for _ in 0..10 {
            pause()?;
            let window = open("options")?;
            shown = shown_options(&window);
            close(&window, "Cancel")?;
            if shown == expected {
                break;
            }
        }
        if shown != expected {
            let missing: Vec<_> = expected.iter().filter(|field| !shown.contains(field)).collect();
            let unexpected: Vec<_> = shown.iter().filter(|field| !expected.contains(field)).collect();
            let counts = (expected.len(), shown.len());
            return Err(
                format!("switches {is_on}, fields {counts:?}, set: {missing:#?}\nshown: {unexpected:#?}").into()
            );
        }
    }
    Ok(())
}

fn the_window_starts_as_the_user_wants() -> Outcome {
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    let open = || {
        let session = SessionSettings::new(Arc::clone(&settings), "/downloads".into());
        let main = MainWindow::new(Arc::clone(&settings), session, |_| ());
        main.start();
        main
    };
    let state = |main: &MainWindow| Some(main.window.surface()?.downcast::<gdk::Toplevel>().ok()?.state());
    let is_minimized = |main: &MainWindow| state(main).map(|state| state.contains(gdk::ToplevelState::MINIMIZED));

    let main = open();
    pause()?;
    assert!(main.window.is_visible());
    assert_eq!(is_minimized(&main), Some(false));
    // The name of the instance shows at once, also while nothing happens in the session.
    let title = || main.window.title().unwrap_or_default().to_string();
    let plain = title();
    settings.set("Application/InstanceName", &"home".to_owned());
    main.configure();
    assert_eq!(title(), format!("{plain} \u{2014} home"));
    // Only a window manager can minimize, and the display of the tests has none.
    main.window.minimize();
    pause()?;
    let can_minimize = is_minimized(&main) == Some(true);
    if !can_minimize {
        println!("no window manager, so the minimized state is not checked");
    }
    main.window.destroy();

    // Nothing could bring back a hidden window as long as there is no tray icon.
    for wanted in ["Minimized", "Hidden"] {
        settings.set("GUI/StartUpWindowState", &wanted.to_owned());
        let main = open();
        pause()?;
        assert!(main.window.is_visible());
        assert_eq!(is_minimized(&main), Some(can_minimize), "{wanted}");
        main.window.destroy();
    }
    Ok(())
}

fn the_rows_follow_the_options() -> Outcome {
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    let list = TransferList::new(&settings);
    let window = Window::builder().default_width(1200).default_height(400).child(&list.widget).build();
    window.present();
    let in_state = |number, state| torrent(number, |torrent| (torrent.state, torrent.progress) = (state, 0.5));
    list.update(&view(vec![
        in_state(1, TorrentState::Downloading),
        in_state(2, TorrentState::StoppedDownloading),
        in_state(3, TorrentState::Error),
    ]));
    let cell = |text: &str| {
        let is_wanted = |label: &Label| label.is_mapped() && label.text() == text;
        find::<Label>(list.table.upcast_ref(), &is_wanted)
    };
    let color = |text: &str| {
        let color = cell(text)?.color();
        Some([color.red(), color.green(), color.blue()].map(|part| (part * 255.0).round() as u8))
    };
    let wait_for_color = |text: &str, wanted: [u8; 3]| {
        wait_for(&format!("{text} in {wanted:?}"), || (color(text) == Some(wanted)).then_some(()))
    };
    wait_for_color("torrent 1", [0x1a, 0x7f, 0x37])?;
    wait_for_color("torrent 2", [0x57, 0x60, 0x6a])?;
    wait_for_color("torrent 3", [0xcf, 0x22, 0x2e])?;

    // Equal places in the queue leave the order to the names. The second row is marked.
    let is_odd = |text: &str| cell(text)?.parent()?.parent().map(|row| row.has_css_class("odd"));
    assert_eq!(["torrent 1", "torrent 2", "torrent 3"].map(is_odd), [Some(false), Some(true), Some(false)]);
    assert!(list.table.has_css_class("striped"));

    // A new first row moves the others down, which changes their look.
    list.update(&view(vec![
        in_state(0, TorrentState::Downloading),
        in_state(1, TorrentState::Downloading),
        in_state(2, TorrentState::StoppedDownloading),
        in_state(3, TorrentState::Error),
    ]));
    wait_for("the new row", || cell("torrent 0"))?;
    let marks = || ["torrent 0", "torrent 1", "torrent 2", "torrent 3"].map(is_odd);
    let expected = [Some(false), Some(true), Some(false), Some(true)];
    wait_for("the moved stripes", || (marks() == expected).then_some(()))?;

    // A new state brings a new color.
    list.update(&view(vec![
        in_state(1, TorrentState::StoppedUploading),
        in_state(2, TorrentState::StoppedDownloading),
        in_state(3, TorrentState::Error),
    ]));
    wait_for_color("torrent 1", [0x82, 0x50, 0xdf])?;

    let empty_speeds = || {
        let mut labels = Vec::new();
        all::<Label>(list.table.upcast_ref(), &mut labels);
        labels.iter().filter(|label| label.text().starts_with("0") && label.text().ends_with("B/s")).count()
    };
    assert_eq!(empty_speeds(), 6);
    settings.set("Preferences/General/HideZeroValues", &true);
    settings.set("Preferences/General/HideZeroComboValues", &1);
    list.configure();
    assert_eq!(empty_speeds(), 4);
    settings.set("Preferences/General/HideZeroComboValues", &0);
    list.configure();
    assert_eq!(empty_speeds(), 0);

    // The bars follow the colors of the texts only if the user wants that.
    let bar_has = |wanted: [u8; 3]| {
        let mut bars = Vec::new();
        all::<ProgressBar>(list.table.upcast_ref(), &mut bars);
        let mut shown = bars.iter().filter(|bar| bar.is_mapped()).filter_map(|bar| pixels(bar).ok());
        shown.any(|data| data.as_chunks::<4>().0.iter().any(|pixel| [pixel[2], pixel[1], pixel[0]] == wanted))
    };
    // The bar of an error would be paler than its text, because such a torrent does nothing.
    const COMPLETED: [u8; 3] = [0x82, 0x50, 0xdf];
    assert!(!bar_has(COMPLETED));
    settings.set("GUI/TransferList/ProgressBarFollowsTextColor", &true);
    list.configure();
    wait_for("a bar in the color of its state", || bar_has(COMPLETED).then_some(()))?;
    // There is a gap between the bars of two rows.
    let is_bar = |bar: &ProgressBar| bar.is_mapped();
    let bar = find::<ProgressBar>(list.table.upcast_ref(), &is_bar).ok_or("no bar")?;
    let trough = bar.last_child().ok_or("no trough")?;
    let row = bar.parent().and_then(|cell| cell.parent()).ok_or("no row")?;
    assert!(trough.height() < row.height(), "{} of {}", trough.height(), row.height());

    settings.set("GUI/TransferList/UseTorrentStatesColors", &false);
    settings.set("Preferences/General/AlternatingRowColors", &false);
    list.configure();
    assert!(!list.table.has_css_class("striped") && !list.table.has_css_class("bar-colors"));
    wait_for("one color for all", || (color("torrent 1") == color("torrent 3")).then_some(()))?;
    window.destroy();
    Ok(())
}

fn the_window_acts_when_downloads_finish() -> Outcome {
    const SETTINGS: &str = "[Network]\nPortForwardingEnabled=false\n\n[BitTorrent]\nSession\\InterfaceAddress=127.0.0.1\n\
        Session\\Port=0\nSession\\DHTEnabled=false\nSession\\LSDEnabled=false\nSession\\RefreshInterval=100\n";
    const EXITS: &str = "Preferences/Downloads/AutoShutDownqBTOnCompletion";
    let folder = tempfile::tempdir()?;
    let root = Utf8PathBuf::try_from(folder.path().to_owned())?;
    std::fs::create_dir_all(root.join("test/config"))?;
    std::fs::write(root.join("test/config/test.conf"), SETTINGS)?;
    let options = ProfileOptions { root: Some(root.clone()), ..ProfileOptions::default() };
    let profile = Arc::new(Profile::open("test", &options)?);
    let settings = Arc::new(SettingsStore::open(profile.settings_path())?);
    let runtime = TestRuntime::new()?;
    let core = runtime.block_on(Core::start(CoreConfig {
        profile,
        settings: Arc::clone(&settings),
        log: Arc::default(),
        identity: Identity { fingerprint: "-MR0100-".to_owned(), user_agent: "Millrace/test".to_owned() },
        downloader: mr_net::Downloader::new(Arc::clone(&settings)),
        torrenting_port: None,
    }))?;
    let handle = core.handle.clone();
    let manager = AddManager::new(handle.clone(), Arc::clone(&settings), runtime.handle().clone());
    let window = Window::new();
    window.present();
    let exits = Rc::new(Cell::new(0));
    let done = Rc::new(Cell::new(None));
    let (counted, wanted) = (Rc::clone(&exits), Rc::clone(&done));
    let quit = Rc::new(move |action| {
        counted.set(counted.get() + 1);
        wanted.set(action);
    });
    let nowhere = Desktop::at("unix:path=/nowhere", "unix:path=/nowhere", "false");
    let notices = {
        let _guard = runtime.enter();
        Rc::new(Notices::new(Notifier::new(&nowhere).0, Arc::clone(&settings)))
    };
    let (own_settings, adding) = (Arc::clone(&settings), Rc::clone(&manager));
    let following =
        glib::spawn_future_local(follow_downloads(handle.clone(), own_settings, adding, window.clone(), notices, quit));
    wait_for("the session", || handle.view().is_restored.then_some(()))?;
    // The window has to see that as well before the first torrent finishes.
    pause()?;

    // The content is there already, so a torrent finishes once it is checked.
    let content = root.join("content");
    let create = |path: &str, data: &[u8]| -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let file = content.join(path);
        std::fs::create_dir_all(file.parent().ok_or("no folder")?)?;
        std::fs::write(file, data)?;
        let request = CreateRequest {
            parent_path: content.to_string(),
            files: vec![NewFile { path: path.to_owned(), size: data.len().try_into()?, is_executable: false }],
            piece_size: 65536,
            format: TorrentFormat::V1,
            trackers: Vec::new(),
            url_seeds: Vec::new(),
            creator: String::new(),
            comment: String::new(),
            source: String::new(),
            is_private: false,
        };
        Ok(create_torrent(&request, |_, _| true)?.data)
    };
    let add = |name: &str, torrent: Vec<u8>| -> Outcome {
        let file = root.join(name);
        std::fs::write(&file, torrent)?;
        let options = AddOptions { save_path: content.clone(), ..AddOptions::default() };
        manager.add(Addition { sources: vec![file.into_string()], options, skips_dialog: Some(true) });
        Ok(())
    };
    let question = |name: &str| {
        format!("The torrent '{name}' contains .torrent files, do you want to proceed with their downloads?")
    };
    let inner = create("inner.bin", b"inner")?;
    add("outer.torrent", create("outer/inner.torrent", &inner)?)?;
    let asking = wait_for("the question", || window_with(&question("outer")))?;
    pause()?;
    assert!(dialog("Exit confirmation").is_none());
    settings.set(EXITS, &true);
    click(&asking, "Yes")?;
    let find = |name: &str| handle.view().torrents.values().find(|torrent| torrent.name == name).cloned();
    assert_eq!(wait_for("the inner torrent", || find("inner.bin"))?.save_path, content);

    // The inner torrent was the last one to finish.
    let first = wait_for("the countdown", || dialog("Exit confirmation"))?;
    let seconds = |seconds: u32| {
        window_with(&format!("Millrace will now exit.\nYou can cancel the action within {seconds} seconds."))
    };
    wait_for("the next second", || seconds(14))?;
    click(&first, "Cancel")?;
    pause()?;
    assert!(dialog("Exit confirmation").is_none());
    assert_eq!(exits.get(), 0);

    // Nobody answers this time.
    add("other.torrent", create("other/inner.torrent", &inner)?)?;
    click(&wait_for("the question", || window_with(&question("other")))?, "Never")?;
    let is_off = || settings.get("Preferences/Advanced/DisableRecursiveDownload", false).then_some(());
    wait_for("the setting", is_off)?;
    let second = wait_for("the countdown", || dialog("Exit confirmation"))?;
    find_check(&second, "Don't show again")?.set_active(true);
    wait_for("the end of the countdown", || (exits.get() == 1).then_some(()))?;
    assert!(dialog("Exit confirmation").is_none());

    // The user wants neither of the questions any more.
    add("last.torrent", create("last/inner.torrent", &inner)?)?;
    wait_for("the exit", || (exits.get() == 2).then_some(()))?;
    assert!(window_with(&question("last")).is_none() && dialog("Exit confirmation").is_none());
    assert_eq!(done.get(), None);

    // The computer never does anything without a question, and only once.
    let key = |name: &str| format!("Preferences/Downloads/Auto{name}OnCompletion");
    let actions = [
        ("Suspend", "Suspend", "enter suspend mode", PowerAction::Suspend),
        ("Hibernate", "Hibernate", "enter hibernation mode", PowerAction::Hibernate),
        ("ShutDown", "Shutdown", "shutdown", PowerAction::ShutDown),
        ("Reboot", "Reboot", "reboot", PowerAction::Reboot),
    ];
    for (count, (name, label, news, action)) in (3..).zip(actions) {
        settings.set("ShutdownConfirmDlg/DontConfirmAutoExit", &true);
        settings.set(&key(name), &true);
        add(&format!("{name}.torrent"), create(&format!("{name}.bin"), name.as_bytes())?)?;
        let title = format!("{label} confirmation");
        let asking = wait_for(&title, || dialog(&title))?;
        let text = format!("The computer is going to {news}.\nYou can cancel the action within 15 seconds.");
        assert!(window_with(&text).is_some(), "{text}");
        assert!(!find_check(&asking, "Don't show again")?.is_visible());
        assert_eq!(exits.get(), count - 1);
        click(&asking, &format!("_{label} Now"))?;
        assert_eq!((exits.get(), done.get()), (count, Some(action)));
        assert!(!settings.get(&key(name), true) && settings.get(EXITS, false), "{name}");
    }

    following.abort();
    window.destroy();
    runtime.block_on(core.shut_down());
    Ok(())
}

/// The label as the user reads it, without the mark of a mnemonic.
fn check_text(check: &CheckButton) -> String {
    let text = check.label().map(String::from).unwrap_or_default();
    if check.uses_underline() { text.replace('_', "") } else { text }
}

fn find_check(window: &Window, title: &str) -> Result<CheckButton, String> {
    let is_wanted = |check: &CheckButton| check_text(check) == title;
    find::<CheckButton>(window.upcast_ref(), &is_wanted).ok_or_else(|| format!("no check button {title}"))
}

fn lua_plugins_can_be_managed_and_run() -> Outcome {
    let folder = tempfile::tempdir()?;
    let root = Utf8PathBuf::try_from(folder.path().to_owned())?;
    std::fs::create_dir_all(root.join("test/config"))?;
    std::fs::write(root.join("test/config/test.conf"), OFFLINE)?;
    let options = ProfileOptions { root: Some(root.clone()), ..ProfileOptions::default() };
    let profile = Arc::new(Profile::open("test", &options)?);
    let settings = Arc::new(SettingsStore::open(profile.settings_path())?);
    let runtime = TestRuntime::new()?;
    let _guard = runtime.enter();
    let (log, downloader) = (Arc::new(Log::default()), mr_net::Downloader::new(Arc::clone(&settings)));
    let core = runtime.block_on(Core::start(CoreConfig {
        profile: Arc::clone(&profile),
        settings: Arc::clone(&settings),
        log: Arc::clone(&log),
        identity: Identity { fingerprint: "-MR0100-".to_owned(), user_agent: "Millrace/test".to_owned() },
        downloader: downloader.clone(),
        torrenting_port: None,
    }))?;
    let sites = mr_net::Sites::at("http://127.0.0.1:1");
    let data = profile.directories.data.clone();
    let services = mr_net::Services::new(Arc::clone(&settings), downloader, log.reporter(), sites, data);
    let services = mr_plugins::Services {
        core: core.handle.clone(),
        log: Arc::clone(&log),
        mailer: services.mailer.clone(),
        execute: |_| false,
    };
    let plugins = mr_plugins::Plugins::start(services, profile)?;
    let session = SessionSettings::new(Arc::clone(&settings), "/downloads".into());
    let main = MainWindow::new(Arc::clone(&settings), session, |_| ());
    main.window.present();
    main.offer_plugins(PluginEngine { plugins: plugins.clone(), runtime: runtime.handle().clone() });
    wait_for("the session", || core.handle.view().is_restored.then_some(()))?;

    let file = root.join("hello.lua");
    let write = |version: &str| {
        let text = "function invoke() qBittorrent.log('hello from Lua') end";
        std::fs::write(&file, format!("NAME = 'Say_hello'\nVERSION = '{version}'\n{text}\n"))
    };
    main.window.activate_action("win.plugins", None)?;
    let window = wait_for("the plugins", || dialog("Plugins"))?;
    let drop_file = || {
        let controllers = window.observe_controllers();
        let target =
            controllers.iter::<glib::Object>().flatten().find_map(|object| object.downcast::<DropTarget>().ok());
        let value = glib::BoxedValue(file.as_str().to_value());
        target.is_some_and(|target| target.emit_by_name::<bool>("drop", &[&value, &0.0, &0.0]))
    };
    write("1.0")?;
    assert!(drop_file());
    dismiss("Plugin 'hello' installed.")?;
    assert!(drop_file());
    let same = "The same version of plugin 'hello' is already installed.";
    dismiss(&format!("Couldn't update plugin 'hello' from file '{file}'.\n{same}"))?;
    write("1.1")?;
    assert!(drop_file());
    dismiss("Plugin 'hello' updated to version 1.1.")?;
    let has = |wanted: &str| find::<Label>(window.upcast_ref(), &|label: &Label| label.text() == wanted).is_some();
    wait_for("the new version", || (has("1.1") && has("Say_hello") && has("No")).then_some(()))?;

    // It only shows in the menu while it is enabled.
    let bar = find::<gtk4::PopoverMenuBar>(main.window.upcast_ref(), &|_| true).ok_or("no menu bar")?;
    let bar = bar.menu_model().ok_or("no menus")?;
    let label = |menu: &gio::MenuModel, item: i32| {
        menu.item_attribute_value(item, "label", None).and_then(|label| label.get::<String>())
    };
    let place = (0..bar.n_items()).find(|item| label(&bar, *item).as_deref() == Some("_Plugins")).ok_or("no menu")?;
    let menu = bar.item_link(place, "submenu").and_then(|menu| menu.item_link(1, "section")).ok_or("no section")?;
    assert_eq!(menu.n_items(), 0);
    let table = find::<ColumnView>(window.upcast_ref(), &|_| true).ok_or("no table")?;
    table.model().ok_or("no rows")?.select_item(0, true);
    table.emit_by_name::<()>("activate", &[&0_u32]);
    // GTK does not check the place of an entry.
    let has_entry = || menu.n_items() == 1 && label(&menu, 0).as_deref() == Some("Say__hello");
    wait_for("the entry", || has_entry().then_some(()))?;
    main.window.activate_action("win.invoke-plugin", Some(&"hello".to_variant()))?;
    let said = || log.since(None).iter().any(|message| message.text.contains("hello from Lua")).then_some(());
    wait_for("the message", said)?;

    let scrolled = table.parent().ok_or("no parent")?;
    scrolled.activate_action("table.uninstall", None)?;
    dismiss("Plugin 'hello' uninstalled.")?;
    wait_for("the end of the entry", || (menu.n_items() == 0).then_some(()))?;
    let closed = window.downgrade();
    window.close();
    drop(window);
    // The engine still runs, and must not hold the dialog.
    wait_for("the end of the dialog", || closed.upgrade().is_none().then_some(()))?;
    main.window.destroy();
    runtime.block_on(async {
        plugins.stop().await;
        core.shut_down().await;
    });
    Ok(())
}

fn the_toolbar_shows_icons_or_text() -> Outcome {
    const STYLE: &str = "Toolbar/textPosition";
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    let session = SessionSettings::new(Arc::clone(&settings), "/downloads".into());
    let main = MainWindow::new(Arc::clone(&settings), session, |_| ());
    main.window.present();
    let shown = |tooltip: &str| {
        let is_wanted = |button: &Button| button.tooltip_text().as_deref() == Some(tooltip);
        let content = find::<Button>(main.window.upcast_ref(), &is_wanted)?.child().and_downcast::<gtk4::Box>()?;
        let is_visible = |child: Option<Widget>| child.is_some_and(|child| child.get_visible());
        let is_vertical = content.orientation() == gtk4::Orientation::Vertical;
        Some((is_visible(content.first_child()), is_visible(content.last_child()), is_vertical))
    };
    let looks =
        [(true, false, false), (false, true, false), (true, true, false), (true, true, true), (true, false, false)];
    assert_eq!(shown("Open Destination Folder"), Some(looks[4]));
    let buttons = ["Add Torrent File...", "Add Torrent Link...", "Remove", "Start", "Stop", "Open Destination Folder"];
    let first = |button: &Button| button.tooltip_text().as_deref() == Some(buttons[0]);
    let first = find::<Button>(main.window.upcast_ref(), &first).ok_or("no button to add a file")?;
    let row = std::iter::successors(Some(first.upcast::<Widget>()), |widget| widget.next_sibling());
    let hints: Vec<_> = row.filter_map(|widget| widget.downcast::<Button>().ok()?.tooltip_text()).collect();
    assert_eq!(hints[..6], buttons);
    assert_eq!(hints[6..], ["Torrent Creator", "Preferences"]);
    for (style, look) in (0_i32..).zip(looks) {
        main.window.activate_action("win.toolbar-style", Some(&style.to_variant()))?;
        // The second one is in the group that only shows with a queue.
        for tooltip in ["Open Destination Folder", "Move up in the queue"] {
            assert_eq!(shown(tooltip), Some(look), "{tooltip} {style}");
        }
        assert_eq!(settings.get(STYLE, -1), style);
        // Text must not push the window off the screen.
        assert!(main.window.measure(gtk4::Orientation::Horizontal, -1).0 <= 1024, "{style}");
    }
    main.window.destroy();
    Ok(())
}

fn statistics_and_speed_limits_open() -> Outcome {
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    settings.set("BitTorrent/Session/GlobalDLSpeedLimit", &20_000);
    let commands: Rc<RefCell<Vec<Asked>>> = Rc::default();
    let sent = Rc::clone(&commands);
    let session = SessionSettings::new(Arc::clone(&settings), "/downloads".into());
    let store = Arc::clone(&settings);
    let main = MainWindow::new(settings, session, move |command| sent.borrow_mut().push(command));
    main.window.present();
    let mut view = view(Vec::new());
    view.status.all_time_upload = 3 << 20;
    view.status.all_time_download = 2 << 20;
    main.update(&view);
    let run = |action: &str| main.window.activate_action(&format!("win.{action}"), None);

    run("statistics")?;
    let window = wait_for("the statistics", || dialog("Statistics"))?;
    let has = |text: &str| {
        let is_wanted = |label: &Label| label.text().replace('\u{a0}', " ") == text;
        find::<Label>(window.upcast_ref(), &is_wanted).is_some()
    };
    assert!(has("3.0 MiB") && has("1.50"));

    // The status bar has these only if the user wants them.
    (view.status.free_disk_space, view.status.external_ipv4) = (2048, "192.0.2.1".to_owned());
    for is_on in [false, true] {
        store.set("Preferences/General/StatusbarFreeDiskSpaceDisplayed", &is_on);
        store.set("Preferences/General/StatusbarExternalIPDisplayed", &is_on);
        main.update(&view);
        for text in ["Free space: 2.0 KiB", "External IP: 192.0.2.1"] {
            let is_wanted = |label: &Label| label.is_mapped() && label.text().replace('\u{a0}', " ") == text;
            let is_shown = || (find::<Label>(main.window.upcast_ref(), &is_wanted).is_some() == is_on).then_some(());
            wait_for(&format!("{text}: {is_on}"), is_shown)?;
        }
    }
    view.status.peers = 4;
    view.status.disk_read_queue = 1;
    view.status.queued_tracker_announces = 17;
    view.status.request_latency = 19;
    main.update(&view);
    assert!(has("25.00%") && has("17") && has("19 μs"));
    // On a small screen the figures scroll, and the button below them stays.
    window.set_default_size(360, 200);
    let area = find::<gtk4::ScrolledWindow>(window.upcast_ref(), &|_| true).ok_or("nothing scrolls")?;
    let scrolls = || (area.vadjustment().upper() > area.vadjustment().page_size()).then_some(());
    wait_for("the small window", || (window.height() <= 200).then_some(()))?;
    wait_for("the scroll bar", scrolls)?;
    click(&window, "Close")?;
    run("statistics")?;
    wait_for("new statistics", || dialog("Statistics"))?.close();

    run("speed-limits")?;
    let window = wait_for("the limits", || dialog("Global Speed Limits"))?;
    let mut fields = Vec::new();
    all::<SpinButton>(window.upcast_ref(), &mut fields);
    let mut sliders = Vec::new();
    all::<gtk4::Scale>(window.upcast_ref(), &mut sliders);
    let texts: Vec<_> = fields.iter().map(|field| field.text().to_string()).collect();
    assert_eq!(texts, ["∞", "20000", "10", "10"]);
    assert_eq!(sliders[1].value(), 20_000.0);
    sliders[0].set_value(300.0);
    assert_eq!(fields[0].text(), "300");
    fields[3].set_value(15_000.0);
    assert_eq!(sliders[3].value(), 15_000.0);
    click(&window, "OK")?;
    let changes = [
        SpeedLimits { is_alternative: false, download: None, upload: Some(300 * 1024) },
        SpeedLimits { is_alternative: true, download: Some(15_000 * 1024), upload: None },
    ];
    assert_eq!(commands.take(), changes.map(Asked::LimitSpeed));
    main.window.destroy();
    Ok(())
}

fn the_manager_looks_after_its_dialogs() -> Outcome {
    const SETTINGS: &str = "[Network]\nPortForwardingEnabled=false\n\n[BitTorrent]\nSession\\InterfaceAddress=127.0.0.1
        Session\\Port=0\nSession\\DHTEnabled=false\nSession\\LSDEnabled=false\nSession\\RefreshInterval=100\n";
    let folder = tempfile::tempdir()?;
    let root = Utf8PathBuf::try_from(folder.path().to_owned())?;
    std::fs::create_dir_all(root.join("test/config"))?;
    std::fs::write(root.join("test/config/test.conf"), SETTINGS.replace("        ", ""))?;
    let options = ProfileOptions { root: Some(root.clone()), ..ProfileOptions::default() };
    let profile = Arc::new(Profile::open("test", &options)?);
    let settings = Arc::new(SettingsStore::open(profile.settings_path())?);
    let config = CoreConfig {
        profile,
        settings: Arc::clone(&settings),
        log: Arc::default(),
        identity: Identity { fingerprint: "-MR0100-".to_owned(), user_agent: "Millrace/test".to_owned() },
        downloader: mr_net::Downloader::new(Arc::clone(&settings)),
        torrenting_port: None,
    };
    let runtime = TestRuntime::new()?;
    let core = runtime.block_on(Core::start(config))?;
    let handle = core.handle.clone();
    let manager = AddManager::new(handle.clone(), Arc::clone(&settings), runtime.handle().clone());
    let add = |source: &str, skips_dialog: Option<bool>| {
        manager.add(Addition { sources: vec![source.to_owned()], skips_dialog, ..Addition::default() });
    };

    // A new dialog takes the focus only if the user wants that.
    for (comes_to_front, digit) in [(false, "2"), (true, "3")] {
        settings.set("AddNewTorrentDialog/TopLevel", &comes_to_front);
        add(&format!("magnet:?xt=urn:btih:{}&dn=placed", digit.repeat(40)), None);
        let placed = wait_for("the dialog", || dialog("placed"))?;
        pause()?;
        assert_eq!(placed.is_active(), comes_to_front);
        click(&placed, "Cancel")?;
    }

    // A dialog belongs to the main window only if the user wants that.
    let main = Window::new();
    main.present();
    manager.set_parent(&main);
    for (is_attached, digit) in [(false, "4"), (true, "5")] {
        settings.set("AddNewTorrentDialog/Attached", &is_attached);
        add(&format!("magnet:?xt=urn:btih:{}&dn=attached", digit.repeat(40)), None);
        let attached = wait_for("the dialog", || dialog("attached"))?;
        assert_eq!(attached.transient_for().as_ref() == Some(&main), is_attached);
        click(&attached, "Cancel")?;
    }

    // Only one dialog opens for a torrent, and to close it ends the search for its metadata.
    let magnet = format!("magnet:?xt=urn:btih:{}&dn=linked", "1".repeat(40));
    let hashes = AddParams::from_magnet(&magnet)?.info().info_hashes;
    let is_known = || runtime.block_on(handle.call(move |session| session.is_known(&hashes)));
    add(&magnet, None);
    let first = wait_for("the dialog", || dialog("linked"))?;
    wait_for("the search", || is_known().filter(|known| *known))?;
    add(&magnet, None);
    pause()?;
    click(&first, "Cancel")?;
    assert!(dialog("linked").is_none());
    wait_for("the end of the search", || is_known().filter(|known| !known))?;

    let file = |name: &str, private: &str| -> Result<(String, String), Box<dyn std::error::Error>> {
        let info = format!("d6:lengthi5e4:name1:{name}12:piece lengthi16384e6:pieces20:{}{private}e", "a".repeat(20));
        let data = format!("d4:info{info}e");
        let path = root.join(format!("{name}.torrent"));
        std::fs::write(&path, &data)?;
        let limits =
            SessionSettings::new(Arc::new(SettingsStore::open(root.join("none"))?), root.clone()).load_limits();
        let hashes = AddParams::from_torrent(data.as_bytes(), limits)?.info().info_hashes;
        Ok((path.to_string(), hashes.v1.iter().map(|byte| format!("{byte:02x}")).collect()))
    };
    let trackers = |name: &str| {
        let view = handle.view();
        let torrent = view.torrents.values().find(|torrent| torrent.name == name)?;
        Some(torrent.trackers.iter().map(|tracker| tracker.url.clone()).collect::<Vec<_>>())
    };
    let (shared, hash) = file("s", "")?;
    add(&shared, Some(true));
    wait_for("the torrent", || trackers("s"))?;
    let tracker = "http://127.0.0.1:9/announce";
    let question = "Torrent 's' is already in the transfer list. Do you want to merge trackers from new source?";
    let again = format!("magnet:?xt=urn:btih:{hash}&tr={tracker}");
    add(&again, None);
    click(&wait_for("the question", || window_with(question))?, "No")?;
    pause()?;
    assert_eq!(trackers("s"), Some(Vec::new()));
    add(&again, None);
    click(&wait_for("the question", || window_with(question))?, "Yes")?;
    wait_for("the tracker", || trackers("s").filter(|urls| *urls == [tracker]))?;

    // Without the question nothing is merged, as in upstream unless the session merges on its own.
    settings.set("GUI/ConfirmActions/MergeTrackers", &false);
    add(&format!("magnet:?xt=urn:btih:{hash}&tr=http://127.0.0.1:9/other"), None);
    pause()?;
    assert!(window_with(question).is_none());
    assert_eq!(trackers("s"), Some(vec![tracker.to_owned()]));
    settings.set("GUI/ConfirmActions/MergeTrackers", &true);

    // The dialog belongs to the window only if the user wants that.
    let parent = Window::new();
    parent.present();
    manager.set_parent(&parent);
    for (is_attached, digit) in [(false, "4"), (true, "5")] {
        settings.set("AddNewTorrentDialog/Attached", &is_attached);
        add(&format!("magnet:?xt=urn:btih:{}&dn=attached", digit.repeat(40)), None);
        let adding = wait_for("the dialog", || dialog("attached"))?;
        assert_eq!(adding.transient_for().as_ref(), is_attached.then_some(&parent));
        click(&adding, "Cancel")?;
    }
    parent.destroy();

    let (private, _) = file("p", "7:privatei1e")?;
    add(&private, Some(true));
    wait_for("the private torrent", || trackers("p"))?;
    add(&private, None);
    let refusal = "Trackers cannot be merged because it is a private torrent.";
    dismiss(refusal)?;
    runtime.block_on(core.shut_down());
    Ok(())
}

fn the_add_dialog_collects_options() -> Outcome {
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    let session = SessionSettings::new(Arc::clone(&settings), "/downloads".into());
    let limits =
        LoadLimits { max_buffer_size: 1 << 20, max_pieces: 1 << 16, max_decode_depth: 100, max_decode_tokens: 1 << 20 };
    let mut data = b"d4:infod5:filesld6:lengthi5e4:pathl5:a.txteed6:lengthi7e4:pathl3:sub5:b.txteee".to_vec();
    data.extend(b"4:name1:t12:piece lengthi16384e6:pieces20:aaaaaaaaaaaaaaaaaaaaee");
    let whole = AddParams::from_torrent(&data, limits)?;
    let hash: String = whole.info().info_hashes.v1.iter().map(|byte| format!("{byte:02x}")).collect();
    let magnet = AddParams::from_magnet(&format!("magnet:?xt=urn:btih:{hash}&dn=linked"))?;

    let answers: Rc<RefCell<Vec<Option<AddOptions>>>> = Rc::default();
    let open = |params: AddParams, given: AddOptions| {
        let answers = Rc::clone(&answers);
        let (settings, session) = (Arc::clone(&settings), session.clone());
        let on_done = move |_, options| answers.borrow_mut().push(options);
        let dialog = AddDialog::new(None, settings, session, Arc::default(), params.into(), given, on_done);
        dialog.window.present();
        dialog
    };
    let check = |dialog: &AddDialog, label: &str| {
        let is_wanted = |check: &CheckButton| check.label().as_deref() == Some(label);
        find::<CheckButton>(dialog.window.upcast_ref(), &is_wanted).ok_or_else(|| format!("no check {label}"))
    };

    let dialog = open(whole.clone(), AddOptions::default());
    assert_eq!(dialog.window.title().as_deref(), Some("t"));
    assert_eq!(dialog.files().shown(), ["t", "t/sub", "t/a.txt"]);
    click(&dialog.window, "Cancel")?;
    assert_eq!(answers.take(), [None]);

    // A magnet link can say which files it is for.
    let some = AddParams::from_magnet(&format!("magnet:?xt=urn:btih:{hash}&so=1"))?;
    let dialog = open(some, AddOptions::default());
    dialog.set_metadata(&whole.metadata().ok_or("no metadata")?);
    click(&dialog.window, "OK")?;
    let priorities = answers.take().pop().flatten().ok_or("no options")?.file_priorities;
    assert!(priorities[0] == 0 && priorities[1] > 0, "{priorities:?}");

    // The metadata arrives while the dialog is open.
    settings.set("BitTorrent/Session/TorrentStopCondition", &StopCondition::MetadataReceived);
    let given = AddOptions { category: "films".to_owned(), seed_mode: true, ..AddOptions::default() };
    let dialog = open(magnet, given);
    assert_eq!(dialog.window.title().as_deref(), Some("linked"));
    assert!(dialog.files().shown().is_empty() && check(&dialog, "Start torrent")?.is_active());
    dialog.set_metadata(&whole.metadata().ok_or("no metadata")?);
    assert_eq!((dialog.window.title().as_deref(), dialog.files().shown().len()), (Some("t"), 3));
    // It has nothing to wait for any more.
    assert!(!check(&dialog, "Start torrent")?.is_active());
    let is_path = |entry: &Entry| entry.text() == "/downloads";
    find::<Entry>(dialog.window.upcast_ref(), &is_path).ok_or("no save path")?.set_text("/films");
    check(&dialog, "Download in sequential order")?.set_active(true);
    check(&dialog, "Never show again")?.set_active(true);
    click(&dialog.window, "Select None")?;
    click(&dialog.window, "OK")?;
    let answers = answers.take();
    let [Some(options)] = &answers[..] else { return Err("one answer expected".into()) };
    assert_eq!((options.save_path.as_str(), options.auto_tmm), ("/films", Some(false)));
    assert_eq!((options.stopped, options.stop_condition), (Some(true), Some(StopCondition::None)));
    assert_eq!((options.sequential, &options.file_priorities[..]), (true, &[0, 0][..]));
    assert_eq!(options.file_paths, ["t/a.txt", "t/sub/b.txt"]);
    assert_eq!((options.category.as_str(), options.seed_mode), ("films", true));
    assert_eq!(settings.get("AddNewTorrentDialog/SavePathHistory", Vec::<String>::new()), ["/films", "/downloads"]);
    assert!(!settings.get("AddNewTorrentDialog/Enabled", true));
    Ok(())
}

/// Answers a file chooser. Without a portal, GTK shows its own.
#[allow(deprecated)]
fn choose_file(title: &str, path: &std::path::Path) -> Outcome {
    let window = wait_for(title, || dialog(title))?;
    let chooser = window.clone().dynamic_cast::<gtk4::FileChooser>().map_err(|_| "not a file chooser")?;
    let choose = || -> Outcome {
        if chooser.action() == gtk4::FileChooserAction::Save {
            chooser.set_current_folder(path.parent().map(gio::File::for_path).as_ref())?;
            chooser.set_current_name(path.file_name().and_then(|name| name.to_str()).ok_or("no name")?);
        } else {
            chooser.set_file(&gio::File::for_path(path))?;
        }
        Ok(())
    };
    choose()?;
    // The chooser forgets the file if it was still loading its first folder.
    let mut chosen_at = Instant::now();
    let is_chosen = || {
        if chooser.file().and_then(|file| file.path()).is_some_and(|chosen| chosen == path) {
            return Some(Ok(()));
        }
        if chosen_at.elapsed() > Duration::from_secs(1) {
            chosen_at = Instant::now();
            return choose().err().map(Err);
        }
        None
    };
    wait_for("the chosen file", is_chosen)??;
    window.downcast::<gtk4::Dialog>().map_err(|_| "not a dialog")?.response(gtk4::ResponseType::Accept);
    wait_for("the end of the chooser", || dialog(title).is_none().then_some(()))?;
    Ok(())
}

/// Leaves a file chooser once it shows this folder.
#[allow(deprecated)]
fn chooser_starts_in(title: &str, folder: &std::path::Path) -> Outcome {
    let window = wait_for(title, || dialog(title))?;
    let chooser = window.clone().dynamic_cast::<gtk4::FileChooser>().map_err(|_| "not a file chooser")?;
    let is_there = || chooser.current_folder()?.path().filter(|shown| shown == folder).map(drop);
    wait_for("the first folder", is_there)?;
    window.downcast::<gtk4::Dialog>().map_err(|_| "not a dialog")?.response(gtk4::ResponseType::Cancel);
    wait_for("the end of the chooser", || dialog(title).is_none().then_some(()))?;
    Ok(())
}

/// Whether the torrent file stays, and the options unless the user rejected the torrent.
type KeptAndOptions = (bool, Option<AddOptions>);

fn every_field_of_the_add_dialog_counts() -> Outcome {
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    settings.set("Core/AutoDeleteAddedTorrentFile", &"Always".to_owned());
    let session = SessionSettings::new(Arc::clone(&settings), "/downloads".into());
    let limits =
        LoadLimits { max_buffer_size: 1 << 20, max_pieces: 1 << 16, max_decode_depth: 100, max_decode_tokens: 1 << 20 };
    let mut data = b"d4:infod5:filesld6:lengthi5e4:pathl5:a.txteed6:lengthi7e4:pathl3:sub5:b.txteee".to_vec();
    data.extend(b"4:name1:t12:piece lengthi16384e6:pieces20:aaaaaaaaaaaaaaaaaaaaee");
    let whole = AddParams::from_torrent(&data, limits)?;
    let hash: String = whole.info().info_hashes.v1.iter().map(|byte| format!("{byte:02x}")).collect();
    let magnet = AddParams::from_magnet(&format!("magnet:?xt=urn:btih:{hash}&dn=linked"))?;
    let mut known = view(vec![torrent(1, |torrent| torrent.tags.extend(Tag::new("old")))]);
    let films = CategoryOptions { save_path: "/films".into(), ..CategoryOptions::default() };
    Arc::make_mut(&mut known.categories).add("films", films);
    let known = Arc::new(known);

    let answers: Rc<RefCell<Vec<KeptAndOptions>>> = Rc::default();
    let open = |params: AddParams| {
        let answers = Rc::clone(&answers);
        let on_done = move |torrent: mr_core::LoadedTorrent, options| {
            answers.borrow_mut().push((torrent.keeps_file, options));
        };
        let (settings, session, known) = (Arc::clone(&settings), session.clone(), Arc::clone(&known));
        let dialog = AddDialog::new(None, settings, session, known, params.into(), AddOptions::default(), on_done);
        dialog.window.present();
        dialog
    };
    let accept = |dialog: &AddDialog| -> Result<(bool, AddOptions), Box<dyn std::error::Error>> {
        click(&dialog.window, "OK")?;
        match answers.take().pop() {
            Some((keeps_file, Some(options))) => Ok((keeps_file, options)),
            _ => Err("no answer".into()),
        }
    };
    let choice = |dialog: &AddDialog, title: &str| {
        let is_wanted = |choice: &DropDown| title_of(choice.upcast_ref()) == title;
        find::<DropDown>(dialog.window.upcast_ref(), &is_wanted).ok_or_else(|| format!("no choice {title}"))
    };
    let entries = |dialog: &AddDialog| {
        let mut found = Vec::new();
        all::<Entry>(dialog.window.upcast_ref(), &mut found);
        <[Entry; 4]>::try_from(found).map_err(|found| format!("{} entries", found.len()))
    };

    let dialog = open(whole.clone());
    let [save, download, tags, _] = entries(&dialog)?;
    for title in [
        "Remember last used save path",
        "Set as default category",
        "Add to top of queue",
        "Download first and last pieces first",
        "Do not delete .torrent file",
    ] {
        let field = find_check(&dialog.window, title)?;
        assert!(!field.is_active(), "{title}");
        field.set_active(true);
    }
    assert!(!download.is_sensitive());
    find_check(&dialog.window, "Use another path for incomplete torrent")?.set_active(true);
    assert!(download.is_sensitive());
    save.set_text("/saved");
    download.set_text("/partial");
    // The first category is none.
    choice(&dialog, "Category:")?.set_selected(1);
    choice(&dialog, "Stop condition:")?.set_selected(1);
    choice(&dialog, "Content layout:")?.set_selected(2);
    let is_edit = |button: &Button| button.tooltip_text().as_deref() == Some("Add/remove tags");
    find::<Button>(dialog.window.upcast_ref(), &is_edit).ok_or("no button for the tags")?.emit_clicked();
    let tagging = wait_for("the tags", || self::dialog("Torrent Tags"))?;
    find_check(&tagging, "old")?.set_active(true);
    find::<Entry>(tagging.upcast_ref(), &|_| true).ok_or("no new tag")?.set_text("new");
    click(&tagging, "+")?;
    click(&tagging, "OK")?;
    assert_eq!(tags.text(), "new, old");
    click(&dialog.window, "Select None")?;
    assert_eq!(dialog.files().contents().priorities(), [0, 0]);
    click(&dialog.window, "Select All")?;
    let (keeps_file, options) = accept(&dialog)?;
    assert!(keeps_file);
    let expected = AddOptions {
        category: "films".to_owned(),
        tags: ["new", "old"].into_iter().filter_map(Tag::new).collect(),
        save_path: "/saved".into(),
        use_download_path: Some(true),
        download_path: "/partial".into(),
        first_last_piece_priority: true,
        to_queue_top: Some(true),
        stopped: Some(false),
        stop_condition: Some(StopCondition::FilesChecked),
        file_paths: vec!["a.txt".into(), "sub/b.txt".into()],
        file_priorities: vec![1, 1],
        content_layout: Some(mr_core::ContentLayout::NoSubfolder),
        auto_tmm: Some(false),
        ..AddOptions::default()
    };
    assert_eq!(options, expected);

    // The next dialog starts with what was remembered. In automatic mode, the category decides.
    let paths = |name: &str| settings.get(&format!("AddNewTorrentDialog/{name}"), Vec::<String>::new());
    assert_eq!(
        (paths("SavePathHistory"), paths("DownloadPathHistory")),
        (vec!["/saved".into()], vec!["/partial".into()])
    );
    assert!(settings.get("AddNewTorrentDialog/RememberLastSavePath", false));
    assert_eq!(settings.get("AddNewTorrentDialog/DefaultCategory", String::new()), "films");
    let dialog = open(whole.clone());
    let [save, download, _, filter] = entries(&dialog)?;
    assert_eq!((save.text().as_str(), download.text().as_str()), ("/saved", "/partial"));
    let category = choice(&dialog, "Category:")?.selected_item().and_downcast::<StringObject>();
    assert_eq!(category.ok_or("no category")?.string(), "films");
    choice(&dialog, "Torrent Management Mode:")?.set_selected(1);
    assert_eq!((save.text().as_str(), save.is_sensitive()), ("/films", false));
    let menu = filter.extra_menu().ok_or("no formats")?;
    filter.set_text("a?txt");
    save.grab_focus();
    press_keys(&dialog.window, "<Control>f")?;
    assert!(filter.focus_child().is_some());
    assert_eq!(filter.selection_bounds(), Some((0, 5)));
    for (format, shows_a, shows_sub) in
        [("Plain text", false, false), ("Wildcards", true, false), ("Regular expression", true, true)]
    {
        choose_entry(&menu, &filter, format)?;
        let saved: String = settings.get("GUI/AddNewTorrentDialog/FilterPatternFormat", String::new());
        assert_eq!(saved, format.replace("Plain text", "PlainText").replace("Regular expression", "Regex"));
        let shown = dialog.files().shown();
        let has = |path: &str| shown.iter().any(|shown| shown.as_str() == path);
        assert_eq!((has("t/a.txt"), has("t/sub")), (shows_a, shows_sub), "{format}: {shown:?}");
    }
    let (keeps_file, options) = accept(&dialog)?;
    assert!(!keeps_file);
    assert_eq!((options.auto_tmm, options.save_path.as_str(), options.use_download_path), (Some(true), "", None));
    assert_eq!(options.category, "films");

    // The history is as long as the user wants.
    settings.set("AddNewTorrentDialog/SavePathHistoryLength", &2);
    settings.set("AddNewTorrentDialog/SavePathHistory", &["/a", "/b", "/c"].map(str::to_owned).to_vec());
    let dialog = open(whole.clone());
    let [save, _, _, filter] = entries(&dialog)?;
    assert_eq!(save.text(), "/a");
    // It still takes the filter for a regular expression. No other format finds the folder.
    filter.set_text("a?txt");
    assert!(dialog.files().shown().iter().any(|shown| shown == "t/sub"));
    save.set_text("/new");
    accept(&dialog)?;
    assert_eq!(paths("SavePathHistory"), ["/new", "/a"]);

    // Only a torrent with metadata can be saved.
    let dialog = open(magnet);
    let is_waiting = || {
        let is_text = |label: &Label| label.is_mapped() && label.text() == "Retrieving metadata...";
        find::<Label>(dialog.window.upcast_ref(), &is_text).is_some()
    };
    let is_save = |button: &Button| button.label().as_deref() == Some("Save as .torrent file...");
    let save = find::<Button>(dialog.window.upcast_ref(), &is_save).ok_or("no button to save")?;
    pause()?;
    assert!(is_waiting() && !save.is_visible());
    dialog.set_metadata(&whole.metadata().ok_or("no metadata")?);
    pause()?;
    assert!(!is_waiting() && save.is_visible());
    save.emit_clicked();
    choose_file("Save as torrent file", &folder.path().join("saved"))?;
    let file = folder.path().join("saved.torrent");
    let written = wait_for("the file", || std::fs::read(&file).ok().filter(|data| !data.is_empty()))?;
    assert_eq!(AddParams::from_torrent(&written, limits)?.info().info_hashes.v1, whole.info().info_hashes.v1);
    click(&dialog.window, "Cancel")?;
    Ok(())
}

fn the_sidebar_keeps_its_state() -> Outcome {
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    let session = view(vec![torrent(1, |torrent| torrent.tags.extend(Tag::new("linux")))]);
    let filters: Rc<RefCell<Vec<TorrentFilter>>> = Rc::default();
    let seen = Rc::clone(&filters);
    let sidebar = Sidebar::new(Arc::clone(&settings), move |filter| seen.borrow_mut().push(filter.clone()));
    sidebar.update(&session);
    assert!(filters.borrow().is_empty());
    assert!(!section(&sidebar, "Tracker status")?.0.get_visible());
    choose(&sidebar, "Status", "Completed (0)")?;
    choose(&sidebar, "Tags", "linux (1)")?;
    section(&sidebar, "Categories")?.0.set_expanded(false);
    assert_eq!(settings.get("TransferListFilters/selectedFilterIndex", 0), 3);
    assert_eq!(filters.borrow().len(), 2);

    let completed = TorrentFilter { status: StatusFilter::Completed, ..TorrentFilter::default() };
    sidebar.set_visible(false);
    assert_eq!(sidebar.filter(), completed);
    sidebar.set_visible(true);
    assert_eq!(sidebar.filter().tag.as_deref(), Some("linux"));

    settings.set("TransferListFilters/SeparateTrackerStatusFilter", &true);
    let next = Sidebar::new(Arc::clone(&settings), |_| ());
    assert_eq!(next.filter(), completed);
    next.update(&session);
    assert_eq!(next.filter(), completed);
    assert!(!section(&next, "Categories")?.0.is_expanded());
    assert!(section(&next, "Tracker status")?.0.get_visible());
    let trackers = texts(&section(&next, "Trackers")?.1);
    assert_eq!(trackers, ["All (1)", "Trackerless (1)"]);

    // Each section has a key of its own.
    let sections = [
        ("Status", "statusFilterState"),
        ("Categories", "CategoryFilterState"),
        ("Tags", "TagFilterState"),
        ("Tracker status", "TrackerStatusFilterState"),
        ("Trackers", "trackerFilterState"),
    ];
    section(&next, "Categories")?.0.set_expanded(true);
    for (title, name) in sections {
        let key = format!("TransferListFilters/{name}");
        settings.set(&key, &false);
        let sidebar = Sidebar::new(Arc::clone(&settings), |_| ());
        for (other, _) in sections {
            assert_eq!(section(&sidebar, other)?.0.is_expanded(), other != title, "{other} without {title}");
        }
        section(&sidebar, title)?.0.set_expanded(true);
        assert!(settings.get(&key, false), "{key}");
    }

    choose(&next, "Status", "All (1)")?;
    let has_empty =
        || -> Result<bool, String> { Ok(texts(&section(&next, "Status")?.1).iter().any(|text| text.ends_with("(0)"))) };
    assert!(has_empty()?);
    settings.set("TransferListFilters/HideZeroStatusFilters", &true);
    next.update(&session);
    assert!(!has_empty()?);
    Ok(())
}
