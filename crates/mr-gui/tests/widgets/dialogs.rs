//! Tests of the dialogs whose fields the other tests leave out.

use mr_core::CoreHandle;
use mr_engine::TorrentFlags;

use super::*;

type Sent = Rc<RefCell<Vec<Asked>>>;

/// The action that opens a list, the title of its window, what is saved, and the entries in their order.
type AddressList<'a> = (&'a str, &'a str, &'a dyn Fn() -> Vec<String>, [&'a str; 3]);

/// The main window with a session that is offline.
pub struct Program {
    pub main: MainWindow,
    pub settings: Arc<SettingsStore>,
    pub core: CoreHandle,
    pub rss: RssEngine,
}

/// Runs `test` and ends the session before it returns, also after an error. The next program in this folder has
/// the settings of the last one.
pub fn with_program(folder: &tempfile::TempDir, test: impl FnOnce(&Program) -> Outcome) -> Outcome {
    let root = Utf8PathBuf::try_from(folder.path().join("profile"))?;
    std::fs::create_dir_all(root.join("test/config"))?;
    let file = root.join("test/config/test.conf");
    if !file.exists() {
        std::fs::write(file, OFFLINE)?;
    }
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
    let engine = RssEngine {
        rss: rss.clone(),
        images: Arc::new(Images::new(&profile.directories.cache, downloader.clone())),
        log: Arc::clone(&log),
        runtime: runtime.handle().clone(),
    };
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
    let program = Program { main, settings, core: core.handle.clone(), rss: engine };
    let outcome = test(&program);
    program.main.window.destroy();
    runtime.block_on(web.stop());
    runtime.block_on(rss.stop());
    runtime.block_on(core.shut_down());
    outcome
}

/// A window with some torrents, all of them selected, and the commands that it sends.
fn with_torrents(
    settings: &Arc<SettingsStore>,
    torrents: Vec<TorrentView>,
) -> Result<(MainWindow, Sent), Box<dyn std::error::Error>> {
    let commands = Sent::default();
    let sent = Rc::clone(&commands);
    let session = SessionSettings::new(Arc::clone(settings), "/downloads".into());
    let main = MainWindow::new(Arc::clone(settings), session, move |command| sent.borrow_mut().push(command));
    main.window.present();
    main.update(&view(torrents));
    main.list().table.model().ok_or("no model")?.select_all();
    Ok((main, commands))
}

fn found<T: IsA<Widget>>(window: &Window) -> Vec<T> {
    let mut found = Vec::new();
    all::<T>(window.upcast_ref(), &mut found);
    found
}

fn button(window: &Window, label: &str) -> Result<Button, String> {
    let is_wanted = |button: &Button| button.label().as_deref() == Some(label);
    find::<Button>(window.upcast_ref(), &is_wanted).ok_or_else(|| format!("no button {label}"))
}

fn ends(title: &str) -> Result<(), String> {
    wait_for(&format!("the end of {title}"), || dialog(title).is_none().then_some(()))
}

pub fn the_creator_writes_what_was_filled_in() -> Outcome {
    let folder = tempfile::tempdir()?;
    with_program(&folder, |program| fill_in_the_creator(program, folder.path()))?;
    // The runtime has waited for its threads, so nothing is still being written.
    assert!(folder.path().join("full.torrent").exists() && !folder.path().join("cancelled.torrent").exists());
    Ok(())
}

fn fill_in_the_creator(program: &Program, folder: &std::path::Path) -> Outcome {
    const TITLE: &str = "Torrent Creator";
    const PRIVATE: &str = "Private torrent (Won't distribute on DHT network)";
    let single = folder.join("single");
    std::fs::write(&single, vec![1; 40_000])?;
    let shared = folder.join("shared");
    std::fs::create_dir(&shared)?;
    std::fs::write(shared.join("a"), "a")?;
    std::fs::write(shared.join("b"), "b")?;
    let open = || -> Result<Window, Box<dyn std::error::Error>> {
        program.main.window.activate_action("win.create-torrent", None)?;
        Ok(wait_for("the creator", || dialog(TITLE))?)
    };
    let choose = |window: &Window, title: &str, path: &std::path::Path| -> Outcome {
        click(window, title)?;
        choose_file(title, path)?;
        let is_shown = || (*found::<Entry>(window)[0].text() == *path.to_string_lossy()).then_some(());
        Ok(wait_for("the chosen path", is_shown)?)
    };
    let save_as = |window: &Window, path: &std::path::Path| -> Outcome {
        click(window, "Create Torrent")?;
        choose_file("Select where to save the new torrent", path)
    };
    let create = |window: &Window, name: &str| -> Result<AddParams, Box<dyn std::error::Error>> {
        save_as(window, &folder.join(name))?;
        let file = folder.join(format!("{name}.torrent"));
        dismiss(&format!("Torrent created:\n{}", file.display()))?;
        Ok(AddParams::from_torrent(&std::fs::read(file)?, program.core.load_limits())?)
    };
    let contains = |data: &[u8], wanted: &[u8]| data.windows(wanted.len()).any(|part| part == wanted);

    let window = open()?;
    let progress = found::<ProgressBar>(&window).pop().ok_or("no progress")?;
    let sizes = found::<DropDown>(&window)[1].model().ok_or("no sizes")?;
    let size = |index| sizes.item(index).and_downcast::<gtk4::StringObject>().map(|size| size.string());
    assert_eq!(size(sizes.n_items() - 1).map(|size| size.replace('\u{a0}', " ")).as_deref(), Some("128 MiB"));
    choose(&window, "Select file", &single)?;
    assert_eq!(progress.fraction(), 0.0);
    let plain = create(&window, "plain")?;
    assert_eq!(progress.fraction(), 1.0);
    let info = plain.metadata().ok_or("no metadata")?;
    let metadata = info.describe()?;
    assert_eq!((metadata.name.as_str(), metadata.is_private), ("single", false));
    assert!(plain.fields().url_seeds.is_empty() && !contains(&info.info_section(), b"6:source"));

    choose(&window, "Select folder", &shared)?;
    assert_eq!(progress.fraction(), 0.0);
    find_check(&window, PRIVATE)?.set_active(true);
    let web_seeds = "http://127.0.0.1:1/a/\n\nhttp://127.0.0.1:1/b/";
    found::<TextView>(&window)[1].buffer().set_text(web_seeds);
    found::<Entry>(&window)[1].set_text("a source");
    let full = create(&window, "full")?;
    let info = full.metadata().ok_or("no metadata")?;
    let metadata = info.describe()?;
    let files: Vec<_> = metadata.files.iter().filter(|file| !file.is_pad).map(|file| file.path.as_str()).collect();
    assert_eq!((files, metadata.is_private), (vec!["shared/a", "shared/b"], true));
    assert_eq!(full.fields().url_seeds, ["http://127.0.0.1:1/a/", "http://127.0.0.1:1/b/"]);
    assert!(contains(&info.info_section(), b"6:source8:a source"));

    // This takes long enough to watch it, and to change one's mind.
    let huge = folder.join("huge");
    std::fs::File::create(&huge)?.set_len(8 << 30)?;
    choose(&window, "Select file", &huge)?;
    let accept = button(&window, "Create Torrent")?;
    save_as(&window, &folder.join("cancelled"))?;
    wait_for("some progress", || (progress.fraction() > 0.0).then_some(()))?;
    assert!(progress.fraction() < 1.0 && !accept.is_sensitive());
    click(&window, "Cancel")?;
    ends(TITLE)?;

    // The next dialog starts with the same fields.
    let window = open()?;
    let buffer = found::<TextView>(&window)[1].buffer();
    assert_eq!(buffer.text(&buffer.start_iter(), &buffer.end_iter(), false), web_seeds);
    assert_eq!(found::<Entry>(&window)[1].text(), "a source");
    assert!(find_check(&window, PRIVATE)?.is_active() && button(&window, "Create Torrent")?.is_sensitive());
    click(&window, "Cancel")?;
    Ok(ends(TITLE)?)
}

/// What a field shows.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Shown {
    Flag(bool),
    Number(f64),
    Choice(&'static str),
}

use Shown::{Choice, Flag, Number};

/// The options that only the window knows: the title, upstream's key, what shows in a new profile, another value and
/// what upstream writes for that.
const WINDOW_OPTIONS: [(&str, &str, Shown, Shown, &str); 34] = [
    ("Use alternating row colors", "Preferences/General/AlternatingRowColors", Flag(true), Flag(false), "false"),
    (
        "Use different text colors by torrent states",
        "GUI/TransferList/UseTorrentStatesColors",
        Flag(true),
        Flag(false),
        "false",
    ),
    (
        "Make progress bars follow text colors",
        "GUI/TransferList/ProgressBarFollowsTextColor",
        Flag(false),
        Flag(true),
        "true",
    ),
    ("Hide zero and infinity values", "Preferences/General/HideZeroValues", Flag(false), Flag(true), "true"),
    (
        "Hide zero and infinity values",
        "Preferences/General/HideZeroComboValues",
        Choice("Always"),
        Choice("Stopped torrents only"),
        "1",
    ),
    (
        "Downloading torrents:",
        "Preferences/Downloads/DblClOnTorDl",
        Choice("Start / stop torrent"),
        Choice("No action"),
        "3",
    ),
    (
        "Completed torrents:",
        "Preferences/Downloads/DblClOnTorFn",
        Choice("Open destination folder"),
        Choice("Open torrent options dialog"),
        "4",
    ),
    ("Auto hide zero status filters", "TransferListFilters/HideZeroStatusFilters", Flag(false), Flag(true), "true"),
    (
        "Use separate \"Tracker status\" filter",
        "TransferListFilters/SeparateTrackerStatusFilter",
        Flag(false),
        Flag(true),
        "true",
    ),
    ("Drag content from Millrace", "Preferences/General/TorrentContentDragEnabled", Flag(false), Flag(true), "true"),
    ("Show free disk space", "Preferences/General/StatusbarFreeDiskSpaceDisplayed", Flag(false), Flag(true), "true"),
    (
        "Inhibit system sleep when torrents are downloading",
        "Preferences/General/PreventFromSuspendWhenDownloading",
        Flag(false),
        Flag(true),
        "true",
    ),
    (
        "Inhibit system sleep when torrents are seeding",
        "Preferences/General/PreventFromSuspendWhenSeeding",
        Flag(false),
        Flag(true),
        "true",
    ),
    ("Show splash screen on start up", "Preferences/General/NoSplashScreen", Flag(false), Flag(true), "false"),
    ("Window state on start up:", "GUI/StartUpWindowState", Choice("Normal"), Choice("Hidden"), "Hidden"),
    (
        "Confirmation on exit when torrents are active",
        "Preferences/General/ExitConfirm",
        Flag(true),
        Flag(false),
        "false",
    ),
    (
        "Confirmation on auto-exit when downloads finish",
        "ShutdownConfirmDlg/DontConfirmAutoExit",
        Flag(true),
        Flag(false),
        "true",
    ),
    ("Show Millrace in notification area", "Preferences/General/SystrayEnabled", Flag(true), Flag(false), "false"),
    ("Minimize Millrace to notification area", "Preferences/General/MinimizeToTray", Flag(false), Flag(true), "true"),
    ("Close Millrace to notification area", "Preferences/General/CloseToTray", Flag(true), Flag(false), "false"),
    ("Tray icon style:", "Appearance/TrayIconStyle", Choice("Normal"), Choice("Monochrome"), "Monochrome"),
    (
        "Enable recursive download dialog",
        "Preferences/Advanced/DisableRecursiveDownload",
        Flag(true),
        Flag(false),
        "true",
    ),
    ("Bring torrent dialog to the front", "AddNewTorrentDialog/TopLevel", Flag(true), Flag(false), "false"),
    (
        "Ask to merge trackers for manually added torrent",
        "GUI/ConfirmActions/MergeTrackers",
        Flag(true),
        Flag(false),
        "false",
    ),
    ("History length", "Search/HistoryLength", Number(50.0), Number(7.0), "7"),
    ("Allow closing tabs with middle-click", "Search/CloseSearchTabWithMiddleClick", Flag(true), Flag(false), "false"),
    ("Display notifications", "GUI/Notifications/Enabled", Flag(true), Flag(false), "false"),
    (
        "Display notifications for added torrents",
        "Application/GUI/Notifications/TorrentAdded",
        Flag(false),
        Flag(true),
        "true",
    ),
    (
        "Notification timeout [0: infinite, -1: system default]",
        "GUI/Notifications/Timeout",
        Number(-1.0),
        Number(7000.0),
        "7000",
    ),
    ("Download tracker's favicon", "GUI/DownloadTrackerFavicon", Flag(false), Flag(true), "true"),
    ("Save path history length", "AddNewTorrentDialog/SavePathHistoryLength", Number(8.0), Number(3.0), "3"),
    ("Enable speed graphs", "SpeedWidget/Enabled", Flag(true), Flag(false), "false"),
    ("Enable icons in menus", "Preferences/Advanced/EnableIconsInMenus", Flag(true), Flag(false), "false"),
    (
        "Attach \"Add new torrent\" dialog to main window",
        "AddNewTorrentDialog/Attached",
        Flag(false),
        Flag(true),
        "true",
    ),
];

/// The text of an entry in the settings file, by upstream's name for it.
fn entry_in_file(program: &Program, folder: &tempfile::TempDir, key: &str) -> Option<String> {
    program.settings.save().ok()?;
    let file = std::fs::read_to_string(folder.path().join("profile/test/config/test.conf")).ok()?;
    let (section, name) = key.split_once('/')?;
    let start = format!("{}=", name.replace('/', "\\"));
    let lines = file.lines().skip_while(|line| *line != format!("[{section}]")).skip(1);
    lines.take_while(|line| !line.starts_with('[')).find_map(|line| line.strip_prefix(&start)).map(str::to_owned)
}

/// A new profile shows upstream's defaults. A change reaches the file as upstream writes it, and the next start of the
/// program reads it from there.
pub fn the_options_of_the_window_have_upstreams_keys() -> Outcome {
    let folder = tempfile::tempdir()?;
    let open = |program: &Program| -> Result<Window, Box<dyn std::error::Error>> {
        program.main.window.activate_action("win.options", None)?;
        Ok(wait_for("the options", || dialog("Preferences"))?)
    };
    let field = |window: &Window, title: &str, shown: Shown| {
        let kind = match shown {
            Flag(_) => CheckButton::static_type(),
            Number(_) => SpinButton::static_type(),
            Choice(_) => DropDown::static_type(),
        };
        let mut fields = Vec::new();
        inputs(window.upcast_ref(), &mut fields);
        let is_wanted = |field: &Widget| field.type_() == kind && title_of(field) == title;
        fields.into_iter().find(is_wanted).ok_or_else(|| format!("no field {title}"))
    };
    let shows = |field: &Widget, wanted: Shown| match wanted {
        Flag(is_on) => field.downcast_ref::<CheckButton>().is_some_and(|field| field.is_active() == is_on),
        Number(number) => field.downcast_ref::<SpinButton>().is_some_and(|field| field.value() == number),
        Choice(text) => field
            .downcast_ref::<DropDown>()
            .and_then(|field| field.selected_item().and_downcast::<StringObject>())
            .is_some_and(|chosen| chosen.string() == text),
    };
    let change = |field: &Widget, wanted: Shown| match wanted {
        Flag(is_on) => field.downcast_ref::<CheckButton>().into_iter().for_each(|field| field.set_active(is_on)),
        Number(number) => field.downcast_ref::<SpinButton>().into_iter().for_each(|field| field.set_value(number)),
        Choice(text) => {
            let Some(field) = field.downcast_ref::<DropDown>() else { return };
            let Some(model) = field.model() else { return };
            let text_at = |place| model.item(place).and_downcast::<StringObject>();
            let place = (0..).map_while(text_at).position(|choice| choice.string() == text);
            place.and_then(|place| u32::try_from(place).ok()).inspect(|place| field.set_selected(*place));
        }
    };
    const DIALOG: &str = "AddNewTorrentDialog/Enabled";
    const SHOWS_DIALOG: &str = "Display torrent content and some options";

    with_program(&folder, |program| {
        let window = open(program)?;
        for (title, key, default, other, _) in WINDOW_OPTIONS {
            assert_eq!(entry_in_file(program, &folder, key), None, "{key}");
            let field = field(&window, title, default)?;
            assert!(shows(&field, default), "{title} does not show {default:?}");
            change(&field, other);
            assert!(shows(&field, other), "{title} does not take {other:?}");
        }
        click(&window, "OK")?;
        ends("Preferences")?;
        for (_, key, _, _, text) in WINDOW_OPTIONS {
            wait_for(key, || (entry_in_file(program, &folder, key)? == text).then_some(()))
                .map_err(|error| format!("{error}, but {:?}", entry_in_file(program, &folder, key)))?;
        }
        Ok(())
    })?;
    with_program(&folder, |program| {
        let window = open(program)?;
        for (title, _, _, other, _) in WINDOW_OPTIONS {
            assert!(shows(&field(&window, title, other)?, other), "{title} has lost {other:?}");
        }
        // Without the dialog nobody asks about trackers, but that answer stays.
        let dialog = field(&window, SHOWS_DIALOG, Flag(true))?;
        assert!(shows(&dialog, Flag(true)) && entry_in_file(program, &folder, DIALOG).is_none());
        change(&dialog, Flag(false));
        click(&window, "OK")?;
        ends("Preferences")?;
        wait_for(DIALOG, || (entry_in_file(program, &folder, DIALOG)? == "false").then_some(()))?;
        let merges = entry_in_file(program, &folder, "GUI/ConfirmActions/MergeTrackers");
        assert_eq!(merges.as_deref(), Some("false"));
        Ok(())
    })
}

/// The creator starts with what upstream has saved, and saves its fields in the same form.
#[allow(deprecated)]
pub fn the_creator_remembers_its_fields_as_upstream_does() -> Outcome {
    const TITLE: &str = "Torrent Creator";
    const SAVING: &str = "Select where to save the new torrent";
    const FLAGS: [(&str, &str, bool); 4] = [
        ("Ignore dotfiles", "IgnoreDotfiles", false),
        ("Private torrent (Won't distribute on DHT network)", "PrivateTorrent", true),
        ("Start seeding immediately", "StartSeeding", true),
        ("Ignore share ratio limits for this torrent", "IgnoreRatio", true),
    ];
    let folder = tempfile::tempdir()?;
    let root = folder.path().canonicalize()?;
    let (source, old, new) = (root.join("source"), root.join("old"), root.join("new"));
    std::fs::write(&source, "content")?;
    std::fs::create_dir(&old)?;
    std::fs::create_dir(&new)?;
    let config = root.join("profile/test/config");
    std::fs::create_dir_all(&config)?;
    let flags: String = FLAGS.iter().map(|(_, name, is_on)| format!("{name}={is_on}\n")).collect();
    let saved = format!(
        "[TorrentCreator]\nLastAddPath={}\nLastSavePath={}\nTorrentFormat=2\nPieceSize=3\n{flags}\
        TrackerList=http://127.0.0.1:1/a\\n\\nhttp://127.0.0.1:1/b\nWebSeedList=http://127.0.0.1:1/c\nComments=words\n\
        Source=origin\n",
        source.display(),
        old.display()
    );
    std::fs::write(config.join("test.conf"), format!("{OFFLINE}\n{saved}"))?;

    with_program(&folder, |program| {
        program.main.window.activate_action("win.create-torrent", None)?;
        let window = wait_for("the creator", || dialog(TITLE))?;
        let (choices, texts, entries) =
            (found::<DropDown>(&window), found::<TextView>(&window), found::<Entry>(&window));
        let text = |field: &TextView| {
            let buffer = field.buffer();
            buffer.text(&buffer.start_iter(), &buffer.end_iter(), false).to_string()
        };
        assert_eq!(choices.iter().map(DropDown::selected).collect::<Vec<_>>(), [2, 3]);
        for (title, _, is_on) in FLAGS {
            assert_eq!(find_check(&window, title)?.is_active(), is_on, "{title}");
        }
        let expected = ["http://127.0.0.1:1/a\n\nhttp://127.0.0.1:1/b", "http://127.0.0.1:1/c", "words"];
        assert_eq!(texts.iter().map(text).collect::<Vec<_>>(), expected);
        assert_eq!((entries[0].text().as_str(), entries[1].text().as_str()), (&*source.to_string_lossy(), "origin"));

        // The question where to save starts in the last folder.
        find_check(&window, "Start seeding immediately")?.set_active(false);
        click(&window, "Create Torrent")?;
        let asking = wait_for(SAVING, || dialog(SAVING))?;
        let chooser = asking.dynamic_cast::<gtk4::FileChooser>().map_err(|_| "not a file chooser")?;
        let is_old = || (chooser.current_folder()?.path()? == old).then_some(());
        wait_for("the last folder", is_old)?;
        choose_file(SAVING, &new.join("made"))?;
        dismiss(&format!("Torrent created:\n{}", new.join("made.torrent").display()))?;

        choices[0].set_selected(0);
        choices[1].set_selected(5);
        for (title, _, is_on) in FLAGS {
            find_check(&window, title)?.set_active(!is_on);
        }
        for (field, text) in texts.iter().zip(["http://127.0.0.1:1/d", "http://127.0.0.1:1/e", "others"]) {
            field.buffer().set_text(text);
        }
        entries[1].set_text("elsewhere");
        window.close();
        ends(TITLE)?;
        let (source, new) = (source.to_string_lossy(), new.to_string_lossy());
        for (name, text) in [
            ("LastAddPath", &*source),
            ("LastSavePath", &*new),
            ("TorrentFormat", "0"),
            ("PieceSize", "5"),
            ("IgnoreDotfiles", "true"),
            ("PrivateTorrent", "false"),
            ("StartSeeding", "false"),
            ("IgnoreRatio", "false"),
            ("TrackerList", "http://127.0.0.1:1/d"),
            ("WebSeedList", "http://127.0.0.1:1/e"),
            ("Comments", "others"),
            ("Source", "elsewhere"),
        ] {
            let entry = entry_in_file(program, &folder, &format!("TorrentCreator/{name}"));
            assert_eq!(entry.as_deref(), Some(text), "{name}");
        }
        Ok(())
    })
}

pub fn every_torrent_option_reaches_the_torrents() -> Outcome {
    const TITLE: &str = "Torrent Options";
    const SEQUENTIAL: &str = "Download in sequential order";
    const PEX: &str = "Disable PeX for this torrent";
    const LSD: &str = "Disable LSD for this torrent";
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    settings.set("BitTorrent/Session/GlobalMaxSeedingMinutes", &77);
    let flags = |flags: TorrentFlags| flags.bits();
    let torrents = vec![
        torrent(1, |torrent| {
            torrent.status.flags = flags(TorrentFlags::DISABLE_PEX | TorrentFlags::SEQUENTIAL_DOWNLOAD);
            torrent.share_limits.inactive_seeding_minutes = 60;
        }),
        torrent(2, |torrent| torrent.status.flags = flags(TorrentFlags::SEQUENTIAL_DOWNLOAD)),
    ];
    let (main, commands) = with_torrents(&settings, torrents)?;
    let open = || -> Result<Window, Box<dyn std::error::Error>> {
        main.window.activate_action("torrent.options", None)?;
        pause()?;
        Ok(dialog(TITLE).ok_or("no dialog")?)
    };
    let accept = |window: &Window| -> Result<TorrentOptions, Box<dyn std::error::Error>> {
        click(window, "OK")?;
        ends(TITLE)?;
        match &commands.take()[..] {
            [Asked::Edit(ids, Edit::Options(options))] if ids.len() == 2 => Ok((**options).clone()),
            other => Err(format!("{other:?}").into()),
        }
    };
    // Without a download path before, upstream turns it off again, which changes nothing.
    let untouched = TorrentOptions { download_path: Some("".into()), ..TorrentOptions::default() };

    // The sliders move the numbers.
    let asking = open()?;
    // On a small screen the options scroll, and the buttons below them stay.
    let area = found::<gtk4::ScrolledWindow>(&asking).into_iter().next().ok_or("nothing scrolls")?;
    asking.set_default_size(500, 200);
    wait_for("the small window", || (asking.height() <= 200).then_some(()))?;
    let scrolls = || (area.vadjustment().upper() > area.vadjustment().page_size()).then_some(());
    wait_for("the scroll bar", scrolls)?;
    assert!(!button(&asking, "OK")?.is_ancestor(&area));
    let (sliders, numbers) = (found::<gtk4::Scale>(&asking), found::<SpinButton>(&asking));
    sliders[0].set_value(300.0);
    sliders[1].set_value(400.0);
    assert_eq!((numbers[0].text().as_str(), numbers[1].text().as_str()), ("300", "400"));
    let (sequential, pex, lsd) =
        (find_check(&asking, SEQUENTIAL)?, find_check(&asking, PEX)?, find_check(&asking, LSD)?);
    assert_eq!([&sequential, &pex, &lsd].map(|check| check.is_inconsistent()), [false, true, false]);
    assert_eq!([&sequential, &lsd].map(|check| check.is_active()), [true, false]);
    sequential.set_active(false);
    pex.set_active(true);
    lsd.set_active(true);
    let expected = TorrentOptions {
        upload_limit: Some(300 * 1024),
        download_limit: Some(400 * 1024),
        sequential: Some(false),
        disables_pex: Some(true),
        disables_lsd: Some(true),
        ..untouched.clone()
    };
    assert_eq!(accept(&asking)?, expected);

    // The numbers move the sliders, also beyond their ends.
    let asking = open()?;
    let (sliders, numbers) = (found::<gtk4::Scale>(&asking), found::<SpinButton>(&asking));
    numbers[0].set_text("500");
    numbers[0].update();
    numbers[1].set_text("20000");
    numbers[1].update();
    assert_eq!((sliders[0].value(), sliders[1].value()), (500.0, 20_000.0));
    let expected =
        TorrentOptions { upload_limit: Some(500 * 1024), download_limit: Some(20_000 * 1024), ..untouched.clone() };
    assert_eq!(accept(&asking)?, expected);

    // After the ratio come both times, and the mode before the action.
    let asking = open()?;
    let (choices, numbers) = (found::<DropDown>(&asking), found::<SpinButton>(&asking));
    let (seeding, inactive, mode) = (&choices[1], &choices[2], &choices[3]);
    let titles = [seeding, inactive, mode].map(|choice| title_of(choice.upcast_ref()));
    assert_eq!(titles, ["Seeding time:", "Inactive seeding time:", "Mode:"]);
    let shown = |choice: &DropDown| choice.selected_item().and_downcast::<StringObject>().map(|text| text.string());
    assert_eq!([seeding, inactive].map(|choice| shown(choice).unwrap_or_default()), ["Default", "≠"]);
    // The number of the session shows, but only an own one can be changed.
    assert!(numbers[3].is_visible() && !numbers[3].is_sensitive() && !numbers[4].is_visible());
    assert_eq!(numbers[3].value(), 77.0);
    seeding.set_selected(2);
    inactive.set_selected(2);
    mode.set_selected(2);
    assert_eq!(shown(mode).as_deref(), Some("Match all the limits"));
    assert!(numbers[3].is_sensitive() && numbers[4].is_sensitive());
    assert_eq!((numbers[3].value(), numbers[4].value()), (1440.0, 1440.0));
    numbers[3].set_value(30.0);
    numbers[4].set_text("40");
    let share_limits = ChosenLimits {
        seeding_minutes: Some(30),
        inactive_seeding_minutes: Some(40),
        mode: Some(ShareLimitsMode::MatchAll),
        ..ChosenLimits::default()
    };
    assert_eq!(accept(&asking)?, TorrentOptions { share_limits, ..untouched.clone() });

    let asking = open()?;
    let choices = found::<DropDown>(&asking);
    choices[1].set_selected(1);
    choices[2].set_selected(0);
    choices[3].set_selected(1);
    assert!(!found::<SpinButton>(&asking)[3].is_visible());
    let share_limits = ChosenLimits {
        seeding_minutes: Some(ShareLimits::UNLIMITED),
        inactive_seeding_minutes: Some(ShareLimits::INHERIT),
        mode: Some(ShareLimitsMode::MatchAny),
        ..ChosenLimits::default()
    };
    assert_eq!(accept(&asking)?, TorrentOptions { share_limits, ..untouched });
    main.window.destroy();
    Ok(())
}

pub fn small_dialogs_keep_what_they_are_told() -> Outcome {
    const LIMITS: &str = "Global Speed Limits";
    const REMOVAL: &str = "Remove torrent(s)";
    const REMOVES_CONTENT: &str = "Preferences/General/DeleteTorrentsFilesAsDefault";
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    let (main, commands) = with_torrents(&settings, vec![torrent(1, |_| ())])?;
    let open = |action: &str, title: &str| -> Result<Window, Box<dyn std::error::Error>> {
        main.window.activate_action(&format!("win.{action}"), None)?;
        Ok(wait_for(title, || dialog(title))?)
    };

    // The third pair is for uploads at the alternative limits.
    for by_slider in [true, false] {
        let window = open("speed-limits", LIMITS)?;
        let (slider, number) = (&found::<gtk4::Scale>(&window)[2], &found::<SpinButton>(&window)[2]);
        assert_eq!((slider.value(), number.value()), (10.0, 10.0));
        let limit = if by_slider {
            slider.set_value(500.0);
            assert_eq!(number.text(), "500");
            500
        } else {
            number.set_text("12000");
            number.update();
            assert_eq!(slider.value(), 12_000.0);
            12_000
        };
        click(&window, "OK")?;
        ends(LIMITS)?;
        let limits = SpeedLimits { is_alternative: true, download: None, upload: Some(limit * 1024) };
        assert_eq!(commands.take(), [Asked::LimitSpeed(limits)]);
    }

    click(&open("statistics", "Statistics")?, "Close")?;
    ends("Statistics")?;

    let is_remember = |button: &Button| button.tooltip_text().as_deref() == Some("Remember choice");
    let ask = || -> Result<(Window, CheckButton, Button), Box<dyn std::error::Error>> {
        let window = open("remove", REMOVAL)?;
        let remember = find::<Button>(window.upcast_ref(), &is_remember).ok_or("no button to remember")?;
        let check = find_check(&window, "Also remove the content files")?;
        Ok((window, check, remember))
    };
    for removes_content in [true, false] {
        let (window, check, remember) = ask()?;
        assert_eq!((check.is_active(), remember.is_sensitive()), (!removes_content, false));
        check.set_active(removes_content);
        assert!(remember.is_sensitive());
        assert_eq!(settings.get(REMOVES_CONTENT, false), !removes_content);
        remember.emit_clicked();
        assert_eq!(settings.get(REMOVES_CONTENT, !removes_content), removes_content);
        assert!(!remember.is_sensitive());
        click(&window, "Cancel")?;
        ends(REMOVAL)?;
    }
    assert!(commands.borrow().is_empty());
    main.window.destroy();
    Ok(())
}

pub fn addresses_can_be_taken_off_their_lists() -> Outcome {
    const SUBNETS: &str = "WebUI/AuthSubnetWhitelist";
    let folder = tempfile::tempdir()?;
    with_program(&folder, |program| {
        let bans = ["10.0.0.3", "10.0.0.1", "10.0.0.2"].map(str::to_owned).to_vec();
        program.core.settings().set_banned_addresses(&bans);
        let subnets = ["10.3.0.0/16", "10.1.0.0/16", "10.2.0.0/16"].map(str::to_owned).to_vec();
        program.settings.set(SUBNETS, &subnets);
        program.main.window.activate_action("win.options", None)?;
        let options = wait_for("the options", || dialog("Preferences"))?;
        let saved_bans = || program.core.settings().banned_addresses();
        let saved_subnets = || program.settings.get(SUBNETS, Vec::<String>::new());
        let lists: [AddressList; 2] = [
            ("ban-list", "List of banned IP addresses", &saved_bans, ["10.0.0.1", "10.0.0.2", "10.0.0.3"]),
            (
                "subnets",
                "List of whitelisted IP subnets",
                &saved_subnets,
                ["10.1.0.0/16", "10.2.0.0/16", "10.3.0.0/16"],
            ),
        ];
        for (action, title, saved, sorted) in lists {
            let before = saved();
            for button in ["Cancel", "OK"] {
                options.activate_action(&format!("options.{action}"), None)?;
                let window = wait_for(title, || dialog(title))?;
                let list = find::<ListBox>(window.upcast_ref(), &|_| true).ok_or("no list")?;
                let shown = || -> Vec<String> {
                    let rows = (0..).map_while(|index| list.row_at_index(index));
                    rows.filter_map(|row| Some(row.child()?.downcast::<Label>().ok()?.text().into())).collect()
                };
                assert_eq!(shown(), sorted, "{title}");
                for index in [0, 2] {
                    list.select_row(list.row_at_index(index).as_ref());
                }
                click(&window, "Delete")?;
                assert_eq!(shown(), [sorted[1]], "{title}");
                assert_eq!(saved(), before, "{title}");
                click(&window, button)?;
                ends(title)?;
                if button == "Cancel" {
                    pause()?;
                    assert_eq!(saved(), before, "{title}");
                }
            }
            wait_for("the shorter list", || (saved() == [sorted[1]]).then_some(()))?;
        }
        click(&options, "Cancel")?;
        Ok(ends("Preferences")?)
    })
}

pub fn cookies_can_be_edited_and_versions_copied() -> Outcome {
    let folder = tempfile::tempdir()?;
    with_program(&folder, |program| {
        cookies_can_be_edited(program)?;
        versions_can_be_copied(program)
    })
}

fn cookies_can_be_edited(program: &Program) -> Outcome {
    const TITLE: &str = "Manage Cookies";
    let cookie = |mark: &str| mr_net::Cookie {
        name: format!("name{mark}"),
        domain: format!("domain{mark}"),
        path: format!("/path{mark}"),
        value: format!("value{mark}"),
        expires: None,
    };
    let downloader = program.core.downloader();
    downloader.set_cookies(vec![cookie("1"), cookie("2")]);
    program.main.window.activate_action("win.cookies", None)?;
    let window = wait_for("the cookies", || dialog(TITLE))?;
    let table = find::<ColumnView>(window.upcast_ref(), &|_| true).ok_or("no table")?;
    let columns = table.columns().iter::<ColumnViewColumn>().flatten().collect::<Vec<_>>();
    let titles: Vec<_> = columns.iter().filter_map(ColumnViewColumn::title).collect();
    assert_eq!(titles, ["Domain", "Path", "Name", "Value", "Expiration Date"]);
    let cells = || {
        let labels = found::<EditableLabel>(&window).into_iter().filter(|label| label.is_mapped());
        Some(labels.collect::<Vec<_>>()).filter(|labels| labels.len() == 10)
    };
    let cells = wait_for("two rows", cells)?;
    let texts: Vec<_> = cells.iter().map(|cell| cell.text().to_string()).collect();
    let row = |mark: &str| ["domain", "/path", "name", "value"].map(|text| format!("{text}{mark}")).to_vec();
    assert_eq!((texts[..4].to_vec(), texts[5..9].to_vec()), (row("1"), row("2")));
    for (column, text) in [(0, "domain3"), (1, "/path3"), (3, "value3")] {
        let cell = &cells[5 + column];
        cell.start_editing();
        cell.set_text(text);
        cell.stop_editing(true);
    }
    click(&window, "OK")?;
    ends(TITLE)?;
    assert_eq!(downloader.cookies(), [cookie("1"), mr_net::Cookie { name: "name2".to_owned(), ..cookie("3") }]);
    Ok(())
}

fn versions_can_be_copied(program: &Program) -> Outcome {
    const TITLE: &str = "About Millrace";
    program.main.window.activate_action("win.about", None)?;
    let window = wait_for("the dialog", || dialog(TITLE))?;
    let tabs = find::<Notebook>(window.upcast_ref(), &|_| true).ok_or("no tabs")?;
    let pages: Vec<_> = (0..tabs.n_pages()).filter_map(|index| tabs.nth_page(Some(index))).collect();
    let titles: Vec<_> = pages.iter().filter_map(|page| tabs.tab_label_text(page)).collect();
    assert_eq!(titles, ["About", "Authors", "Special Thanks", "Translators", "License", "Software Used"]);
    // What shows on each page, in a label or in a longer text.
    let starts = [
        "A BitTorrent client",
        "These people wrote",
        "I would first",
        "I would like",
        "GNU GENERAL",
        "Millrace is using",
    ];
    let shown = |start: &str| {
        let is_label = |label: &Label| label.is_mapped() && label.text().trim_start().starts_with(start);
        let is_text = |view: &TextView| {
            let buffer = view.buffer();
            let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
            view.is_mapped() && text.trim_start().starts_with(start)
        };
        find::<Label>(window.upcast_ref(), &is_label).is_some()
            || find::<TextView>(window.upcast_ref(), &is_text).is_some()
    };
    for (index, page) in (0..).zip(&pages) {
        tabs.set_current_page(Some(index));
        wait_for("the page", || page.is_mapped().then_some(()))?;
        let visible: Vec<_> = starts.iter().filter(|start| shown(start)).collect();
        assert_eq!(visible, [&starts[index as usize]], "{}", titles[index as usize]);
    }

    click(&window, "Copy to clipboard")?;
    let copied = glib::MainContext::default().block_on(window.clipboard().read_text_future())?.ok_or("no copy")?;
    let lines: Vec<_> = copied.lines().collect();
    let gtk = format!("GTK: {}.{}.{}", gtk4::major_version(), gtk4::minor_version(), gtk4::micro_version());
    let versions = mr_engine::versions();
    let known = [gtk, format!("libtorrent: {}", versions.libtorrent), format!("OpenSSL: {}", versions.openssl)];
    assert_eq!(lines[..3], known);
    let rust = lines.get(3).and_then(|line| line.strip_prefix("Rust: ")).ok_or("no version of Rust")?;
    assert!(lines.len() == 4 && copied.ends_with('\n') && rust.starts_with("1."), "{copied}");
    click(&window, "Close")?;
    Ok(ends(TITLE)?)
}

pub fn the_text_dialog_grows_with_its_text() -> Outcome {
    const TITLE: &str = "Rename";
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    let long = "a long name ".repeat(9);
    let mut widths = Vec::new();
    for name in ["short", &long] {
        let (main, commands) = with_torrents(&settings, vec![torrent(1, |torrent| torrent.name = name.to_owned())])?;
        let open = || -> Result<(Window, Entry), Box<dyn std::error::Error>> {
            main.window.activate_action("torrent.rename", None)?;
            let window = wait_for("the dialog", || dialog(TITLE))?;
            let entry = find::<Entry>(window.upcast_ref(), &|_| true).ok_or("no entry")?;
            pause()?;
            Ok((window, entry))
        };
        let (window, entry) = open()?;
        assert!(find::<Label>(window.upcast_ref(), &|label: &Label| label.text() == "New name:").is_some());
        let end = i32::try_from(name.chars().count())?;
        assert_eq!((entry.text().as_str(), entry.selection_bounds()), (name, Some((0, end))));
        let needed = entry.create_pango_layout(Some(name)).pixel_size().0;
        assert!(entry.width() >= needed, "{} of {needed}", entry.width());
        widths.push(window.width());
        entry.set_text("other");
        click(&window, "Cancel")?;
        ends(TITLE)?;
        assert!(commands.borrow().is_empty());

        // The enter key does the same as the button.
        for by_key in [false, true] {
            let (window, entry) = open()?;
            entry.set_text("other");
            if by_key {
                let text = entry.delegate().and_downcast::<gtk4::Text>().ok_or("no text")?;
                text.emit_activate();
            } else {
                click(&window, "OK")?;
            }
            ends(TITLE)?;
            match &commands.take()[..] {
                [Asked::Edit(_, Edit::Name(name))] if name == "other" => {}
                other => return Err(format!("{other:?}").into()),
            }
        }
        main.window.destroy();
    }
    assert!(widths[0] < widths[1], "{widths:?}");

    // The extension of a file is not selected, whatever its length.
    let list = FileList::new(settings, || ());
    let window = Window::builder().child(&list.widget).default_width(600).default_height(400).build();
    window.present();
    list.set_contents(Contents::new([("a.b.tar.gz".into(), 1, Priority::Normal)]));
    list.table.model().ok_or("no model")?.select_item(0, true);
    list.table.activate_action("files.rename", None)?;
    let renaming = wait_for("the dialog", || dialog("Renaming"))?;
    let entry = find::<Entry>(renaming.upcast_ref(), &|_| true).ok_or("no entry")?;
    assert_eq!((entry.text().as_str(), entry.selection_bounds()), ("a.b.tar.gz", Some((0, 3))));
    click(&renaming, "Cancel")?;
    window.destroy();
    Ok(())
}
