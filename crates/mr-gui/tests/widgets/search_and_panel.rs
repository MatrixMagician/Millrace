//! The search, the plugins, the panel below the list, the tree of files and the preview.

use std::path::Path;

use mr_parity::World;

use super::*;

type Commands = Rc<RefCell<Vec<Asked>>>;

/// Names the folder for the desktop of `the_desktop_opens_files_and_pages`.
const DESKTOP: &str = "MILLRACE_TEST_DESKTOP";
const MAGNET: &str = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567";

fn window(settings: &Arc<SettingsStore>) -> (MainWindow, Commands) {
    let commands = Commands::default();
    let sent = Rc::clone(&commands);
    let session = SessionSettings::new(Arc::clone(settings), "/downloads".into());
    let main = MainWindow::new(Arc::clone(settings), session, move |command| sent.borrow_mut().push(command));
    main.window.present();
    (main, commands)
}

fn fixtures() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/parity/fixtures")
}

/// The texts on the screen, without the spaces that do not break.
fn shown_texts(parent: &impl IsA<Widget>) -> Vec<String> {
    let mut labels = Vec::new();
    all::<Label>(parent.upcast_ref(), &mut labels);
    let labels = labels.iter().filter(|label| label.is_mapped());
    labels.map(|label| label.text().replace('\u{a0}', " ")).collect()
}

fn shows(parent: &impl IsA<Widget>, text: &str) -> bool {
    shown_texts(parent).iter().any(|shown| shown == text)
}

fn wait_text(parent: &impl IsA<Widget>, text: &str) -> Result<(), String> {
    wait_for(text, || shows(parent, text).then_some(()))
}

fn label(parent: &impl IsA<Widget>, text: &str) -> Result<Label, String> {
    let is_wanted = |label: &Label| label.is_mapped() && label.text() == text;
    find(parent.upcast_ref(), &is_wanted).ok_or_else(|| format!("no text {text}"))
}

/// A click on a button with this text, which may have an icon beside it.
fn press(parent: &impl IsA<Widget>, text: &str) -> Result<(), String> {
    let is_wanted = |button: &Button| button.is_mapped() && shown_texts(button) == [text];
    find(parent.upcast_ref(), &is_wanted).ok_or_else(|| format!("no button {text}"))?.emit_clicked();
    Ok(())
}

/// The labels of a menu, without those of the menus inside it.
fn entries(menu: &gio::MenuModel) -> Vec<String> {
    let entries = (0..menu.n_items()).flat_map(|index| {
        let label = menu.item_attribute_value(index, "label", None).and_then(|label| label.get::<String>());
        let section = menu.item_link(index, "section").map(|section| entries(&section));
        label.into_iter().chain(section.into_iter().flatten())
    });
    entries.collect()
}

fn submenu(menu: &gio::MenuModel, label: &str) -> Option<gio::MenuModel> {
    (0..menu.n_items()).find_map(|index| {
        let text = menu.item_attribute_value(index, "label", None).and_then(|text| text.get::<String>());
        let link = |name| menu.item_link(index, name);
        if text.as_deref() == Some(label) { link("submenu") } else { submenu(&link("section")?, label) }
    })
}

fn copied(widget: &impl IsA<Widget>) -> Result<String, Box<dyn std::error::Error>> {
    let read = widget.clipboard().read_text_future();
    Ok(glib::MainContext::default().block_on(read)?.ok_or("nothing copied")?.into())
}

fn columns(table: &ColumnView) -> Vec<ColumnViewColumn> {
    table.columns().iter::<ColumnViewColumn>().flatten().collect()
}

fn titles(table: &ColumnView) -> Vec<String> {
    columns(table).iter().filter_map(|column| column.title()).map(String::from).collect()
}

/// The menu of a right click on any header.
fn header_menu(table: &ColumnView) -> Result<gio::MenuModel, &'static str> {
    columns(table).first().and_then(|column| column.header_menu()).ok_or("no menu for the headers")
}

/// The first column gets too narrow and the second too wide, until the menu of the headers fits both.
fn columns_can_be_fitted(table: &ColumnView) -> Outcome {
    let visible: Vec<_> = columns(table).into_iter().filter(|column| column.is_visible()).collect();
    let [first, second, ..] = &visible[..] else { return Err("too few columns".into()) };
    first.set_fixed_width(20);
    second.set_fixed_width(500);
    pause()?;
    let is_cut =
        |label: &Label| label.is_mapped() && label.width() < label.measure(gtk4::Orientation::Horizontal, -1).1;
    let cut = || find::<Label>(table.upcast_ref(), &is_cut).map(|label| label.text());
    assert!(cut().is_some(), "a narrow column cuts its text");
    choose_entry(&header_menu(table)?, table, "Resize columns")?;
    pause()?;
    assert_eq!(cut(), None);
    assert!((1..400).contains(&second.fixed_width()), "{}", second.fixed_width());
    Ok(())
}

fn options(field: &DropDown) -> Vec<String> {
    let model = field.model().into_iter().flat_map(|model| model.iter::<glib::Object>().flatten().collect::<Vec<_>>());
    model.filter_map(|text| Some(text.downcast::<StringObject>().ok()?.string().into())).collect()
}

fn pick(field: &DropDown, text: &str) -> Outcome {
    let place = options(field).iter().position(|option| option == text).ok_or_else(|| format!("no option {text}"))?;
    field.set_selected(u32::try_from(place)?);
    Ok(())
}

fn chosen(field: &DropDown) -> Option<String> {
    options(field).into_iter().nth(usize::try_from(field.selected()).ok()?)
}

/// A window with the search, the plugin `fixture` and a tab from the last run of the program.
struct Searching {
    main: MainWindow,
    commands: Commands,
    settings: Arc<SettingsStore>,
    plugins: Arc<SearchPlugins>,
    store: Arc<TabStore>,
    log: Arc<Log>,
    runtime: TestRuntime,
    _folder: tempfile::TempDir,
}

impl Searching {
    fn new(pattern: &str, results: Vec<SearchResult>) -> Result<Self, Box<dyn std::error::Error>> {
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
        if !results.is_empty() {
            let old = SavedTab { id: "7".to_owned(), pattern: pattern.to_owned(), results };
            store.save_results(&old.id, &old.results);
            store.save(&SavedTabs { current: old.id.clone(), tabs: vec![old] });
        }
        runtime.block_on(plugins.install(fixtures().join("search/fixture.py").to_str().ok_or("no path")?));
        let (main, commands) = window(&settings);
        main.offer_search(SearchEngine {
            plugins: Arc::clone(&plugins),
            store: Arc::clone(&store),
            log: Arc::clone(&log),
            runtime: runtime.handle().clone(),
        });
        main.window.activate_action("win.show-search", None)?;
        Ok(Self { main, commands, settings, plugins, store, log, runtime, _folder: folder })
    }

    fn wait(&self, text: &str) -> Result<(), String> {
        wait_text(&self.main.window, text)
    }

    fn field<T: IsA<Widget>>(&self, is_wanted: impl Fn(&T) -> bool) -> Result<T, &'static str> {
        find(self.main.window.upcast_ref(), &|field: &T| field.is_mapped() && is_wanted(field)).ok_or("no such field")
    }

    fn pattern(&self) -> Result<Entry, &'static str> {
        self.field(|entry: &Entry| entry.placeholder_text().is_none())
    }

    /// What to search in: the category and the plugins.
    fn choices(&self) -> Result<[DropDown; 2], &'static str> {
        let after = |field: &Widget| field.next_sibling().and_downcast::<DropDown>().ok_or("no choice");
        let category = after(self.pattern()?.upcast_ref())?;
        let plugins = after(category.upcast_ref())?;
        Ok([category, plugins])
    }

    /// Clicks on the button, which is not there while the same search runs.
    fn search(&self, pattern: &str) -> Outcome {
        self.pattern()?.set_text(pattern);
        Ok(wait_for("the button", || press(&self.main.window, "Search").ok())?)
    }

    fn table(&self) -> Result<ColumnView, &'static str> {
        self.field(|_: &ColumnView| true)
    }

    /// The title of the tab with this search.
    fn tab(&self, pattern: &str) -> Result<gtk4::Box, String> {
        let is_title = |title: &gtk4::Box| {
            title.is_mapped()
                && title.first_child().is_some_and(|icon| icon.is::<Image>())
                && title.last_child().is_some_and(|close| close.is::<Button>())
                && shown_texts(title) == [pattern]
        };
        find(self.main.window.upcast_ref(), &is_title).ok_or_else(|| format!("no tab {pattern}"))
    }

    fn state(&self, pattern: &str) -> Option<String> {
        self.tab(pattern).ok()?.tooltip_text().map(String::from)
    }

    fn end(self) {
        self.main.window.destroy();
        self.runtime.block_on(self.plugins.stop());
    }
}

fn result(name: &str, file_size: i64, seeders: i64) -> SearchResult {
    SearchResult { file_name: name.to_owned(), file_url: MAGNET.to_owned(), file_size, seeders, ..Default::default() }
}

pub fn search_results_can_be_filtered() -> Outcome {
    let (small, middle, large) = ("a film 1", "a film 2", "the film");
    let results = vec![result(small, 600 << 10, 5), result(middle, 5 << 20, 50), result(large, 3 << 30, 500)];
    let rig = Searching::new("film", results)?;
    rig.wait("Results (showing 3 out of 3):")?;
    let table = rig.table()?;
    let shown = || {
        let texts = shown_texts(&table);
        [small, middle, large].into_iter().filter(|name| texts.iter().any(|text| text == name)).collect::<Vec<_>>()
    };
    let check = |names: &[&str]| -> Outcome {
        rig.wait(&format!("Results (showing {} out of 3):", names.len()))?;
        assert_eq!(shown(), names);
        Ok(())
    };
    let number = |tooltip: &str| rig.field(|field: &SpinButton| field.tooltip_text().as_deref() == Some(tooltip));
    check(&[small, middle, large])?;

    let seeds = number("Maximum number of seeds")?;
    assert_eq!((seeds.text().as_str(), seeds.range()), ("∞", (0.0, 1000.0)));
    seeds.set_value(50.0);
    check(&[small, middle])?;
    seeds.set_value(49.0);
    check(&[small])?;
    seeds.set_value(0.0);
    check(&[small, middle, large])?;

    let unit = |size: &SpinButton| size.next_sibling().and_downcast::<DropDown>().ok_or("no unit");
    let least = number("Minimum torrent size")?;
    let least_unit = unit(&least)?;
    let units = ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"];
    assert_eq!((options(&least_unit), chosen(&least_unit).as_deref()), (units.map(String::from).into(), Some("MiB")));
    // Sizes have two decimal places.
    least.set_value(0.5);
    check(&[small, middle, large])?;
    least.set_value(0.75);
    check(&[middle, large])?;
    pick(&least_unit, "GiB")?;
    check(&[large])?;
    pick(&least_unit, "KiB")?;
    check(&[small, middle, large])?;
    least.set_value(0.0);

    let most = number("Maximum torrent size")?;
    let most_unit = unit(&most)?;
    assert_eq!((options(&most_unit), chosen(&most_unit).as_deref()), (units.map(String::from).into(), Some("GiB")));
    assert_eq!(most.text(), "∞");
    most.set_value(2.0);
    check(&[small, middle])?;
    pick(&most_unit, "MiB")?;
    check(&[small])?;
    pick(&most_unit, "B")?;
    check(&[])?;
    most.set_value(0.0);
    check(&[small, middle, large])?;

    // The entry is in the menu of the text field, below those of GTK.
    const USES_REGEX: &str = "SearchTab/UseRegexAsFilteringPattern";
    let filter = rig.field(|entry: &Entry| entry.placeholder_text().is_some())?;
    filter.set_text(r"FILM \d$");
    check(&[])?;
    let menu = filter.extra_menu().ok_or("no menu")?;
    choose_entry(&menu, &filter, "Use regular expressions")?;
    check(&[small, middle])?;
    assert!(rig.settings.get(USES_REGEX, false));
    choose_entry(&menu, &filter, "Use regular expressions")?;
    check(&[])?;
    assert!(!rig.settings.get(USES_REGEX, true));
    rig.end();
    Ok(())
}

pub fn search_results_have_a_menu() -> Outcome {
    let page = "http://site.example/page";
    let link = "http://site.example/b.torrent";
    let results = vec![
        result("film a", 1, 1),
        SearchResult { file_url: link.to_owned(), description_url: page.to_owned(), ..result("film b", 1, 1) },
    ];
    let rig = Searching::new("film", results)?;
    rig.wait("film a")?;
    let table = rig.table()?;
    let model = table.model().ok_or("no model")?;
    // The columns with the links only exist for the menu.
    let visible = ["Name", "Size", "Seeders", "Leechers", "Engine", "Engine URL", "Published On"];
    assert_eq!(titles(&table), visible);
    assert_eq!(entries(&header_menu(&table)?), [&visible[..], &["Resize columns"]].concat());
    assert!(![page, link, MAGNET].iter().any(|link| shows(&table, link)));

    // A click on a row that is selected keeps the others. In a new profile the names go from Z to A.
    model.select_all();
    let menu = context_menu(&table, &label(&table, "film a")?)?;
    let expected = ["Open download window", "Download", "Open description page", "Copy"];
    assert_eq!(entries(&menu), expected);
    let copy = submenu(&menu, "Copy").ok_or("no menu to copy")?;
    assert_eq!(entries(&copy), ["Name", "Download link", "Description page URL"]);
    let both = format!("{link}\n{MAGNET}");
    for (entry, text) in [("Name", "film b\nfilm a"), ("Download link", &both), ("Description page URL", page)] {
        choose_entry(&copy, &table, entry)?;
        assert_eq!(copied(&table)?, text, "{entry}");
    }
    // A click on another row selects only that one.
    model.unselect_all();
    let menu = context_menu(&table, &label(&table, "film a")?)?;
    choose_entry(&menu, &table, "Open download window")?;
    choose_entry(&menu, &table, "Download")?;
    let asked = [Some(false), Some(true)].map(|skips_dialog| Asked::AddFound(MAGNET.to_owned(), skips_dialog));
    assert_eq!(rig.commands.take(), asked);
    columns_can_be_fitted(&table)?;
    rig.end();
    Ok(())
}

pub fn searches_ask_the_chosen_plugins() -> Outcome {
    let rig = Searching::new("", Vec::new())?;
    rig.runtime.block_on(rig.plugins.install(fixtures().join("search/other.py").to_str().ok_or("no path")?));
    let every = ["Only enabled", "All plugins", "Select...", "Fixture Search", "Other & <Söhne>"];
    let choices = wait_for("the plugins", || rig.choices().ok().filter(|choices| options(&choices[1]) == every))?;
    let [category, plugins] = &choices;
    assert_eq!((chosen(category).as_deref(), chosen(plugins).as_deref()), (Some("All categories"), Some(every[0])));
    let categories = ["All categories", "Anime", "Books", "TV shows"];
    assert_eq!(options(category), categories);

    // One plugin, which knows no categories.
    pick(plugins, "Other & <Söhne>")?;
    assert_eq!(options(category), categories[..1]);
    rig.search("show")?;
    rig.wait("Results (showing 2 out of 2):")?;
    pick(plugins, "Fixture Search")?;
    assert_eq!(options(category), categories);
    pick(category, "Books")?;
    rig.search("show")?;
    rig.wait("Results (showing 5 out of 5):")?;
    rig.wait("3: show in books")?;

    // Those that are off have no entry, but are among all plugins.
    rig.runtime.block_on(rig.plugins.enable("fixture", false));
    wait_for("the change", || (options(plugins) == [&every[..3], &every[4..]].concat()).then_some(()))?;
    assert_eq!((chosen(plugins).as_deref(), options(category).len()), (Some("Only enabled"), 1));
    rig.search("show")?;
    rig.wait("Results (showing 2 out of 2):")?;
    pick(plugins, "All plugins")?;
    pick(category, "TV shows")?;
    rig.search("show")?;
    rig.wait("3: show in tv")?;

    assert!(dialog("Search plugins").is_none());
    pick(plugins, "Select...")?;
    wait_for("the list of plugins", || dialog("Search plugins"))?.close();
    rig.end();
    Ok(())
}

/// The action that these keys run in the widget or in one around it. The display of the tests has no keyboard.
fn action_of_keys(widget: &impl IsA<Widget>, keys: &str) -> Option<String> {
    // Two triggers are only equal if they are the same object, so their texts are compared.
    let wanted = gtk4::ShortcutTrigger::parse_string(keys)?.to_str();
    std::iter::successors(Some(widget.clone().upcast::<Widget>()), |at| at.parent()).find_map(|at| {
        let controllers: Vec<_> = at.observe_controllers().iter::<glib::Object>().flatten().collect();
        let controllers = controllers.into_iter().filter_map(|found| found.downcast::<gtk4::ShortcutController>().ok());
        let mut shortcuts = controllers.flat_map(|controller| {
            let found: Vec<_> = controller.iter::<glib::Object>().flatten().collect();
            found.into_iter().filter_map(|found| found.downcast::<gtk4::Shortcut>().ok())
        });
        let shortcut =
            shortcuts.find(|shortcut| shortcut.trigger().is_some_and(|trigger| trigger.to_str() == wanted))?;
        let action = shortcut.action().and_downcast::<gtk4::NamedAction>()?;
        Some(action.action_name().to_string())
    })
}

pub fn search_tabs_can_be_moved_and_closed() -> Outcome {
    let rig = Searching::new("film", vec![result("film", 1, 1)])?;
    rig.wait("Results (showing 1 out of 1):")?;
    wait_for("the plugin", || rig.choices().ok().filter(|choices| options(&choices[0]).len() == 4))?;
    rig.search("fail")?;
    let failed = "An error occurred during search...";
    wait_for("the failure", || (rig.state("fail")? == failed).then_some(()))?;
    let icon = rig.tab("fail")?.first_child().and_downcast::<Image>().ok_or("no icon")?;
    assert_eq!(icon.icon_name().as_deref(), Some(icons::name("error").as_str()));
    rig.search("show")?;
    wait_for("the end", || (rig.state("show")? == "Search has finished").then_some(()))?;

    let saved = || -> Vec<String> { rig.store.load(false).tabs.into_iter().map(|tab| tab.pattern).collect() };
    wait_for("the tabs in their order", || (saved() == ["film", "fail", "show"]).then_some(()))?;
    let title = rig.tab("show")?;
    let pages = title.ancestor(Notebook::static_type()).and_downcast::<Notebook>().ok_or("no tabs")?;
    let page = pages.nth_page(Some(2)).ok_or("no page")?;
    assert!(pages.tab_is_reorderable(&page));
    pages.reorder_child(&page, Some(0));
    wait_for("the new order", || (saved() == ["show", "film", "fail"]).then_some(()))?;

    // The button belongs to the tab, wherever that is now.
    title.last_child().and_downcast::<Button>().ok_or("no button")?.emit_clicked();
    assert!(rig.tab("show").is_err() && rig.tab("film").is_ok() && rig.tab("fail").is_ok());
    wait_for("the rest", || (saved() == ["film", "fail"]).then_some(()))?;

    let keys = action_of_keys(&rig.pattern()?, "<Control>w").ok_or("nothing listens to the keys")?;
    rig.pattern()?.activate_action(&keys, None)?;
    wait_for("the last tab", || (saved().len() == 1).then_some(()))?;
    rig.end();
    Ok(())
}

pub fn a_search_result_cannot_open_a_file_of_the_user() -> Outcome {
    let file = "file:///etc/passwd";
    let results = vec![SearchResult { description_url: file.to_owned(), ..result("film", 1, 1) }];
    let rig = Searching::new("film", results)?;
    rig.wait("Results (showing 1 out of 1):")?;
    let table = rig.table()?;
    table.model().ok_or("no model")?.select_all();
    choose_entry(&context_menu(&table, &label(&table, "film")?)?, &table, "Open description page")?;
    dismiss(
        "Blocked opening search result description page URL. The following result URL is pointing to local file and it \
        may be malicious behaviour:\nfilm",
    )?;
    assert_eq!(times_opened(file), 0);
    rig.end();
    Ok(())
}

pub fn the_search_follows_its_options() -> Outcome {
    const CLOSES: &str = "Search/CloseSearchTabWithMiddleClick";
    let rig = Searching::new("film", vec![result("film", 1, 1)])?;
    rig.wait("Results (showing 1 out of 1):")?;
    let middle_click = || -> Outcome {
        let controllers = rig.tab("film")?.observe_controllers();
        let mut clicks = controllers.iter::<glib::Object>().flatten().filter_map(|found| found.downcast().ok());
        let click = clicks.find(|click: &GestureClick| click.button() == gdk::BUTTON_MIDDLE).ok_or("no click")?;
        click.emit_by_name::<()>("pressed", &[&1_i32, &1.0_f64, &1.0_f64]);
        Ok(())
    };
    rig.settings.set(CLOSES, &false);
    middle_click()?;
    pause()?;
    assert!(rig.tab("film").is_ok());
    rig.settings.set(CLOSES, &true);
    middle_click()?;
    wait_for("the end of the tab", || rig.tab("film").is_err().then_some(()))?;

    // Only the newest patterns are kept.
    rig.settings.set("Search/HistoryLength", &2);
    rig.main.configure();
    for pattern in ["none", "show", "other"] {
        rig.search(pattern)?;
        wait_for(pattern, || rig.tab(pattern).is_ok().then_some(()))?;
    }
    wait_for("the history", || (rig.store.load_history() == ["show", "other"]).then_some(()))?;

    // The next window has the tab only if this one had it.
    const HAS_SEARCH: &str = "Preferences/Search/SearchEnabled";
    assert!(rig.settings.get(HAS_SEARCH, false));
    for is_there in [true, false] {
        rig.settings.set(HAS_SEARCH, &is_there);
        let (next, _) = window(&rig.settings);
        next.offer_search(SearchEngine {
            plugins: Arc::clone(&rig.plugins),
            store: Arc::clone(&rig.store),
            log: Arc::clone(&rig.log),
            runtime: rig.runtime.handle().clone(),
        });
        pause()?;
        assert_eq!(shows(&next.window, "Search"), is_there);
        next.window.activate_action("win.search", None)?;
        assert_eq!(rig.settings.get(HAS_SEARCH, is_there), !is_there);
        next.window.destroy();
    }
    rig.end();
    Ok(())
}

pub fn search_tabs_have_a_menu() -> Outcome {
    let rig = Searching::new("film", vec![result("film", 1, 1)])?;
    rig.wait("Results (showing 1 out of 1):")?;
    wait_for("the plugin", || rig.choices().ok().filter(|choices| options(&choices[0]).len() == 4))?;
    let menu = |pattern: &str| -> Result<gio::MenuModel, String> {
        let title = rig.tab(pattern)?;
        context_menu(&title, &title)
    };
    let run = |pattern: &str, entry: &str| choose_entry(&menu(pattern)?, &rig.tab(pattern)?, entry);
    let click_in_the_middle = |pattern: &str| -> Outcome {
        let controllers = rig.tab(pattern)?.observe_controllers();
        let mut clicks =
            controllers.iter::<glib::Object>().flatten().filter_map(|found| found.downcast::<GestureClick>().ok());
        let click = clicks.find(|click| click.button() == gdk::BUTTON_MIDDLE).ok_or("no middle click")?;
        click.emit_by_name::<()>("pressed", &[&1_i32, &1.0_f64, &1.0_f64]);
        Ok(())
    };

    rig.search("none")?;
    wait_for("the tab", || rig.tab("none").ok())?;
    rig.settings.set("Search/CloseSearchTabWithMiddleClick", &false);
    click_in_the_middle("none")?;
    assert!(rig.tab("none").is_ok());
    rig.settings.set("Search/CloseSearchTabWithMiddleClick", &true);
    click_in_the_middle("none")?;
    assert!(rig.tab("none").is_err() && rig.tab("film").is_ok());

    // The same keys go from one field to the other.
    let (pattern, filter) = (rig.pattern()?, rig.field(|entry: &Entry| entry.placeholder_text().is_some())?);
    filter.grab_focus();
    for is_in_pattern in [true, false, true] {
        rig.main.window.activate_action("win.find", None)?;
        let focus = [&pattern, &filter].map(|entry| entry.focus_child().is_some());
        assert_eq!(focus, [is_in_pattern, !is_in_pattern]);
    }

    rig.search("slow")?;
    rig.wait("Results (showing 0 out of 1):")?;
    assert_eq!(entries(&menu("slow")?), ["Stop search", "Close tab", "Close all tabs"]);
    run("slow", "Stop search")?;
    wait_for("the stop", || (rig.state("slow")? == "Search aborted").then_some(()))?;
    assert_eq!(entries(&menu("slow")?), ["Refresh tab", "Close tab", "Close all tabs"]);

    rig.search("show")?;
    rig.wait("3: show in all")?;
    wait_for("the end", || (rig.state("show")? == "Search has finished").then_some(()))?;
    // The tab keeps its own words, but searches where the fields say now.
    pick(&rig.choices()?[0], "Books")?;
    rig.pattern()?.set_text("something else");
    run("show", "Refresh tab")?;
    rig.wait("3: show in books")?;
    assert!(!shows(&rig.main.window, "3: show in all"));
    // The menu is about the tab below the mouse, and not about the one that shows.
    run("slow", "Refresh tab")?;
    wait_for("the search", || (rig.state("slow")? == "Searching...").then_some(()))?;
    assert!(shows(&rig.main.window, "3: show in books"));

    // The program tells of the end if the user looks at something else.
    assert!(!rig.commands.borrow().iter().any(|command| matches!(command, Asked::Notify(..))));
    rig.main.window.activate_action("win.show-transfers", None)?;
    rig.main.window.activate_action("win.show-search", None)?;
    run("slow", "Stop search")?;
    assert!(rig.commands.take().is_empty());
    run("show", "Refresh tab")?;
    rig.main.window.activate_action("win.show-transfers", None)?;
    wait_for("the news", || {
        (*rig.commands.borrow() == [Asked::Notify("Search Engine".into(), "Search has finished".into())]).then_some(())
    })?;
    rig.main.window.activate_action("win.show-search", None)?;
    pause()?;

    run("film", "Close all tabs")?;
    assert!(["film", "slow", "show"].iter().all(|pattern| rig.tab(pattern).is_err()));
    // The end of the search tab waits until everything is written.
    rig.main.window.activate_action("win.search", None)?;
    assert!(rig.store.load(true).tabs.is_empty());
    rig.end();
    Ok(())
}

pub fn search_plugins_come_from_files_and_links() -> Outcome {
    const SOURCE: &str = "Plugin source";
    const LINK: &str = "New search engine plugin URL";
    let rig = Searching::new("", Vec::new())?;
    rig.runtime.block_on(rig.plugins.uninstall("fixture"));
    // It also answers for the server with the index of the plugins.
    let world = World::bind(0, &fixtures())?;
    let port = world.port()?;
    world.serve();
    rig.settings.set("Network/Proxy/Profiles/Misc", &true);
    rig.settings.set("Network/Proxy/Type", &"HTTP".to_owned());
    rig.settings.set("Network/Proxy/IP", &"127.0.0.1".to_owned());
    rig.settings.set("Network/Proxy/Port", &port);
    rig.settings.set("Preferences/Advanced/IgnoreSSLErrors", &true);

    press(&rig.main.window, "Search plugins...")?;
    let plugins = wait_for("the plugins", || dialog("Search plugins"))?;
    let ask = |source: &str| -> Outcome {
        press(&plugins, "Install a new one")?;
        let asking = wait_for(SOURCE, || dialog(SOURCE))?;
        assert!(shows(&asking, "Search plugin source:"));
        press(&asking, source)?;
        assert!(dialog(SOURCE).is_none());
        Ok(())
    };
    assert!(!shows(&plugins, "Fixture Search"));
    ask("Local file")?;
    let files = tempfile::tempdir()?;
    let file = files.path().canonicalize()?.join("fixture.py");
    std::fs::copy(fixtures().join("search/fixture.py"), &file)?;
    choose_file("Select search plugins", &file)?;
    wait_text(&plugins, "Fixture Search")?;
    assert!(shows(&plugins, "1.2"));

    let entry = |window: &Window| find::<Entry>(window.upcast_ref(), &|_| true).ok_or("no entry");
    plugins.clipboard().set_text("no link");
    ask("Web link")?;
    let asking = wait_for(LINK, || dialog(LINK))?;
    assert_eq!(entry(&asking)?.text(), "http://");
    entry(&asking)?.set_text("http://site.example/plugin.txt");
    click(&asking, "OK")?;
    dismiss("Invalid link")?;
    click(&asking, "Cancel")?;
    // A link to a plugin in the clipboard is filled in.
    let link = format!("http://127.0.0.1:{port}/search/other.py");
    plugins.clipboard().set_text(&link);
    ask("Web link")?;
    let asking = wait_for(LINK, || dialog(LINK))?;
    assert_eq!(entry(&asking)?.text(), link);
    click(&asking, "OK")?;
    wait_text(&plugins, "Other & <Söhne>")?;

    // The index has a newer version of only one of them.
    press(&plugins, "Check for updates")?;
    dismiss("Plugins installed or updated: fixture")?;
    wait_text(&plugins, "Fixture Search (from the index)")?;
    // As in upstream, a version has no zeros at the end.
    assert!(shows(&plugins, "2") && !shows(&plugins, "1.2"), "{:?}", shown_texts(&plugins));
    press(&plugins, "Check for updates")?;
    dismiss("All your plugins are already up to date.")?;

    // Several updates end in one message, which names all of them.
    let older = files.path().join("other.py");
    std::fs::write(
        &older,
        std::fs::read_to_string(fixtures().join("search/other.py"))?.replace("VERSION: 3", "VERSION: 2"),
    )?;
    for (name, file) in [("other", older), ("fixture", fixtures().join("search/older/fixture.py"))] {
        rig.runtime.block_on(rig.plugins.uninstall(name));
        rig.runtime.block_on(rig.plugins.install(file.to_str().ok_or("no path")?));
    }
    wait_text(&plugins, "Fixture Search (older)")?;
    press(&plugins, "Check for updates")?;
    dismiss("Plugins installed or updated: fixture, other")?;
    wait_text(&plugins, "Other (from the index)")?;

    let size = rig.settings.get("GUI/Layout/SearchPluginSourceDialog", String::new());
    assert!(size.contains("\"width\":"), "{size}");
    press(&plugins, "Close")?;
    assert!(dialog("Search plugins").is_none());
    rig.end();
    Ok(())
}

pub fn lua_plugins_come_from_files() -> Outcome {
    let folder = tempfile::tempdir()?;
    let root = Utf8PathBuf::try_from(folder.path().canonicalize()?)?;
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
    let (sites, data) = (mr_net::Sites::at("http://127.0.0.1:1"), profile.directories.data.clone());
    let mailer = mr_net::Services::new(Arc::clone(&settings), downloader, log.reporter(), sites, data).mailer.clone();
    let services = mr_plugins::Services { core: core.handle.clone(), log, mailer, execute: |_| false };
    let plugins = mr_plugins::Plugins::start(services, profile)?;
    let (main, _) = window(&settings);
    main.offer_plugins(PluginEngine { plugins: plugins.clone(), runtime: runtime.handle().clone() });
    // The session has to end before an error can be shown, because dropping it while it runs blocks.
    let outcome = lua_buttons_work(&main, &plugins, &settings, &root);
    main.window.destroy();
    runtime.block_on(async {
        plugins.stop().await;
        core.shut_down().await;
    });
    outcome
}

fn lua_buttons_work(
    main: &MainWindow,
    plugins: &mr_plugins::Plugins,
    settings: &SettingsStore,
    root: &Utf8PathBuf,
) -> Outcome {
    let file = root.join("hello.lua");
    std::fs::write(&file, "NAME = 'Hello'\nVERSION = '1.0'\n")?;
    main.window.activate_action("win.plugins", None)?;
    let window = wait_for("the plugins", || dialog("Plugins"))?;
    press(&window, "Install/Update plugins")?;
    choose_file("Select plugins", file.as_std_path())?;
    dismiss("Plugin 'hello' installed.")?;
    wait_text(&window, "Hello")?;
    // The next choice starts in the same folder.
    assert_eq!(settings.get("PluginsDialog/LastUsedPath", String::new()), root.as_str());
    press(&window, "Install/Update plugins")?;
    chooser_starts_in("Select plugins", root.as_std_path())?;

    let table = find::<ColumnView>(window.upcast_ref(), &|_| true).ok_or("no table")?;
    let is_enabled = || plugins.subscribe().borrow().first().map(|plugin| plugin.is_enabled);
    assert_eq!(is_enabled(), Some(false));
    for expected in [true, false] {
        let menu = context_menu(&table, &label(&table, "Hello")?)?;
        assert_eq!(entries(&menu), ["Enabled", "Uninstall"]);
        choose_entry(&menu, &table, "Enabled")?;
        wait_for("the change", || (is_enabled() == Some(expected)).then_some(()))?;
        // The plugin cannot be invoked, so this is about the other column.
        wait_for("the text", || (shows(&table, "Yes") == expected).then_some(()))?;
    }
    press(&window, "Close")?;
    assert!(dialog("Plugins").is_none());
    Ok(())
}

/// The table of the page below the list.
fn panel_table(main: &MainWindow) -> Result<ColumnView, &'static str> {
    let is_wanted = |table: &ColumnView| table.is_mapped() && *table != main.list().table;
    find(main.window.upcast_ref(), &is_wanted).ok_or("no table")
}

/// Everything but the questions, which come with time.
fn edits(commands: &Commands) -> Vec<Asked> {
    commands.take().into_iter().filter(|command| !matches!(command, Asked::Ask(_))).collect()
}

pub fn the_panel_has_menus() -> Outcome {
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    settings.set("TorrentProperties/SplitterSizes", &"200,300".to_owned());
    let (main, commands) = window(&settings);
    let session = |is_stopped| {
        let tracker = |url: &str, tier| TrackerStatus { url: url.to_owned(), tier, ..TrackerStatus::default() };
        view(vec![torrent(1, |torrent| {
            torrent.is_stopped = is_stopped;
            torrent.trackers = vec![tracker("http://b/", 0), tracker("http://a/", 1)].into();
            torrent.url_seeds = ["http://seed/a%20b".to_owned(), "http://seed/c".to_owned()].into();
        })])
    };
    main.update(&session(false));
    let id = *session(false).torrents.keys().next().ok_or("no torrent")?;
    main.list().table.model().ok_or("no model")?.select_all();
    let edit = |edit| vec![Asked::Edit(vec![id], edit)];

    main.window.activate_action("win.tab-1", None)?;
    pause()?;
    let trackers = panel_table(&main)?;
    let model = trackers.model().ok_or("no model")?;
    let menu = context_menu(&trackers, &label(&trackers, "http://a/")?)?;
    let down = main.window.upcast_ref::<Widget>();
    let down = find::<Button>(down, &|button| {
        let icon = button.child().and_downcast::<Image>().and_then(|image| image.icon_name());
        button.is_mapped() && button.action_name().is_none() && icon.as_deref() == Some(icons::name("go-down").as_str())
    });
    edits(&commands);
    down.ok_or("no button")?.emit_clicked();
    let spec = |url: &str, tier| TrackerSpec { url: url.to_owned(), tier };
    assert_eq!(edits(&commands), edit(Edit::Trackers(vec![spec("http://b/", 0), spec("http://a/", 2)])));
    choose_entry(&menu, &trackers, "Force reannounce to all trackers")?;
    assert_eq!(edits(&commands), edit(Edit::Reannounce));
    // DHT, PeX and LSD have no URL.
    model.select_all();
    choose_entry(&menu, &trackers, "Copy tracker URL")?;
    assert_eq!(copied(&trackers)?, "http://a/\nhttp://b/");
    columns_can_be_fitted(&trackers)?;
    main.update(&session(true));
    let menu = context_menu(&trackers, &label(&trackers, "http://a/")?)?;
    assert!(!entries(&menu).iter().any(|entry| entry.starts_with("Force reannounce")), "a stopped torrent");

    main.window.activate_action("win.tab-2", None)?;
    let peer = |address: &str, port, host_name: &str| {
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
        Peer { view, country: String::new(), host_name: host_name.to_owned() }
    };
    let found = vec![peer("10.0.0.2", 2, "peer.example"), peer("2001:db8::1", 6, "")];
    main.answer(Answer::Peers { torrent: id, peers: found, sources: [(0, 0); 3] });
    pause()?;
    let peers = panel_table(&main)?;
    // The name of the host takes the place of the address, which the menu still knows.
    assert!(shows(&peers, "peer.example") && !shows(&peers, "10.0.0.2"));
    assert_eq!(titles(&peers).iter().filter(|title| title.contains("IP")).count(), 1);
    let menu = context_menu(&peers, &label(&peers, "peer.example")?)?;
    choose_entry(&menu, &peers, "Copy IP:port")?;
    assert_eq!(copied(&peers)?, "10.0.0.2:2");
    edits(&commands);
    choose_entry(&menu, &peers, "Ban peer permanently")?;
    click(&wait_for("the question", || window_with("Ban peer permanently"))?, "Yes")?;
    wait_for("the ban", || (*commands.borrow() == [Asked::Ban(vec!["10.0.0.2".parse().ok()?])]).then_some(()))?;
    let menu = context_menu(&peers, &label(&peers, "2001:db8::1")?)?;
    choose_entry(&menu, &peers, "Copy IP:port")?;
    assert_eq!(copied(&peers)?, "[2001:db8::1]:6");
    columns_can_be_fitted(&peers)?;

    main.window.activate_action("win.tab-3", None)?;
    pause()?;
    let seeds = panel_table(&main)?;
    let model = seeds.model().ok_or("no model")?;
    edits(&commands);
    // The middle of the table is below its rows, where nothing gets selected.
    let menu = context_menu(&seeds, &seeds)?;
    assert_eq!(entries(&menu), ["Add web seed..."]);
    choose_entry(&menu, &seeds, "Add web seed...")?;
    let asking = wait_for("the dialog", || dialog("Add web seed"))?;
    let entry = find::<Entry>(asking.upcast_ref(), &|_| true).ok_or("no entry")?;
    assert_eq!(entry.text(), "http://www.");
    entry.set_text("http://seed/c");
    click(&asking, "OK")?;
    dismiss("This web seed is already in the list.")?;
    entry.set_text("http://seed/new");
    click(&asking, "OK")?;
    let new = vec!["http://seed/new".to_owned()];
    assert_eq!(edits(&commands), edit(Edit::WebSeeds { remove: Vec::new(), add: new }));

    model.select_all();
    let menu = context_menu(&seeds, &label(&seeds, "http://seed/c")?)?;
    let expected = ["Add web seed...", "Remove web seed", "Copy web seed URL", "Edit web seed URL..."];
    assert_eq!(entries(&menu), expected);
    choose_entry(&menu, &seeds, "Copy web seed URL")?;
    assert_eq!(copied(&seeds)?, "http://seed/a b\nhttp://seed/c");
    model.select_item(0, true);
    choose_entry(&menu, &seeds, "Remove web seed")?;
    // The engine knows the seed by its own spelling.
    let old = vec!["http://seed/a%20b".to_owned()];
    assert_eq!(edits(&commands), edit(Edit::WebSeeds { remove: old, add: Vec::new() }));
    main.window.destroy();
    Ok(())
}

/// A torrent with files of these sizes in MiB. All of them are complete.
fn with_files(location: &str, files: &[(&str, i64, u8)]) -> SessionView {
    let metadata = Metadata {
        name: "t".to_owned(),
        info_hashes: InfoHashes::default(),
        total_size: files.iter().map(|(_, size, _)| size << 20).sum(),
        piece_length: 1 << 20,
        num_pieces: 1,
        is_private: false,
        files: Vec::new(),
    };
    let file = |(index, (path, size, priority)): (i32, &(&str, i64, u8))| FileView {
        path: mr_config::Utf8Path::new(path).into(),
        size: size << 20,
        priority: *priority,
        progress: 1.0,
        disk_path: mr_config::Utf8PathBuf::from(format!("{path}.part")).into(),
        engine_index: index,
    };
    view(vec![torrent(1, |torrent| {
        torrent.location = location.into();
        torrent.metadata = Some(Arc::new(metadata));
        torrent.files = (0..).zip(files).map(file).collect();
    })])
}

/// What the window looked like comes back from upstream's keys, and changes go there.
pub fn the_window_remembers_its_state_as_upstream_does() -> Outcome {
    const FORMAT: &str = "GUI/PropertiesWidget/FilterPatternFormat";
    const PERIOD: &str = "SpeedWidget/period";
    const TAB: &str = "TorrentProperties/CurrentTab";
    const WIDTH: &str = "GUI/MainWindow/FiltersSidebarWidth";
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    settings.set("TorrentProperties/SplitterSizes", &"200,300".to_owned());
    settings.set("TorrentProperties/Visible", &true);
    settings.set(TAB, &4);
    settings.set(WIDTH, &260);
    settings.set(FORMAT, &"PlainText".to_owned());
    settings.set(PERIOD, &3);
    let (main, _) = window(&settings);
    main.update(&with_files("/downloads", &[("t/a", 1, 1), ("t/a?", 1, 1)]));
    main.list().table.model().ok_or("no model")?.select_all();
    pause()?;
    let sidebar = main.sidebar().widget.clone();
    let paned = sidebar.ancestor(gtk4::Paned::static_type()).and_downcast::<gtk4::Paned>().ok_or("no splitter")?;
    assert_eq!(paned.position(), 260);
    paned.set_position(300);
    assert_eq!(settings.get(WIDTH, 0), 300);
    let list = main.list().widget.clone();
    let panel = list.ancestor(gtk4::Paned::static_type()).and_downcast::<gtk4::Paned>().ok_or("no splitter")?;
    assert_eq!(panel.position(), 200);
    panel.set_position(180);
    let sizes = settings.get("TorrentProperties/SplitterSizes", String::new());
    assert_eq!(sizes, format!("180,{}", panel.height() - 180));

    // The files are the fifth tab.
    let table = panel_table(&main)?;
    let is_filter = |entry: &Entry| entry.is_mapped() && entry.placeholder_text().as_deref() == Some("Filter files...");
    let filter = find::<Entry>(main.window.upcast_ref(), &is_filter).ok_or("no filter")?;
    filter.set_text("a?");
    wait_for("plain text", || (shows(&table, "a?") && !shows(&table, "a")).then_some(()))?;
    let menu = filter.extra_menu().ok_or("no formats")?;
    for (entry, name) in [("Wildcards", "Wildcards"), ("Regular expression", "Regex"), ("Plain text", "PlainText")] {
        choose_entry(&menu, &filter, entry)?;
        assert_eq!(settings.get(FORMAT, String::new()), name);
    }

    main.window.activate_action("win.tab-5", None)?;
    pause()?;
    assert_eq!(settings.get(TAB, 0), 5);
    let is_period = |field: &DropDown| field.is_mapped() && options(field).iter().any(|text| text == "3 Hours");
    let period = find::<DropDown>(main.window.upcast_ref(), &is_period).ok_or("no period")?;
    assert_eq!(chosen(&period).as_deref(), Some("3 Hours"));
    pick(&period, "24 Hours")?;
    assert_eq!(settings.get(PERIOD, 0), 6);
    main.window.destroy();
    Ok(())
}

/// The settings of the last run, with the words of upstream.
pub fn the_window_opens_as_it_was_left() -> Outcome {
    const FILE: &str = "[GUI]\nLog\\Enabled=true\nLog\\Types=5\nMainWindow\\FiltersSidebarVisible=false\n\n\
        [Preferences]\nGeneral\\SpeedInTitleBar=true\nGeneral\\StatusbarDisplayed=false\n\n\
        [Toolbar]\ntextPosition=1\n\n[TransferList]\nUseRegexAsFilteringPattern=true\n";
    let folder = tempfile::tempdir()?;
    std::fs::write(folder.path().join("Millrace.conf"), FILE)?;
    let settings = settings(&folder)?;
    let (main, _) = window(&settings);
    main.update(&view(vec![torrent(1, |_| ()), torrent(2, |_| ())]));
    pause()?;
    assert!(!main.sidebar().widget.is_mapped());
    let limits = "Click to switch to alternative speed limits";
    let is_limits = |button: &gtk4::ToggleButton| button.tooltip_text().is_some_and(|text| text == limits);
    let limits = find::<gtk4::ToggleButton>(main.window.upcast_ref(), &is_limits).ok_or("no status bar")?;
    assert!(!limits.is_mapped());
    assert!(main.window.title().is_some_and(|title| title.starts_with("[D: ")), "{:?}", main.window.title());
    // Text without icons.
    let is_options = |button: &Button| button.tooltip_text().is_some_and(|text| text == "Open Destination Folder");
    let button = find::<Button>(main.window.upcast_ref(), &is_options).ok_or("no toolbar")?;
    let content = button.child().ok_or("an empty button")?;
    let is_visible = |part: Option<Widget>| part.is_some_and(|part| part.get_visible());
    assert_eq!((is_visible(content.first_child()), is_visible(content.last_child())), (false, true));
    let is_filter = |entry: &Entry| entry.is_mapped();
    let filter = find::<Entry>(main.window.upcast_ref(), &is_filter).ok_or("no filter")?;
    filter.set_text("^torrent [2]$");
    assert_eq!(main.list().shown().len(), 1);

    // The log has its tab, with normal messages and warnings.
    let log = Log::default();
    for (kind, text) in [(LogKind::Normal, "normal"), (LogKind::Info, "info"), (LogKind::Warning, "warning")] {
        log.add(kind, text);
    }
    assert!(shows(&main.window, "Execution Log"));
    main.window.activate_action("win.show-log", None)?;
    main.update_log(&log);
    wait_for("the messages", || (shows(&main.window, "normal") && shows(&main.window, "warning")).then_some(()))?;
    assert!(!shows(&main.window, "info"));
    main.window.destroy();

    settings.set("Preferences/General/ToolbarDisplayed", &false);
    let (main, _) = window(&settings);
    pause()?;
    assert!(find::<Entry>(main.window.upcast_ref(), &is_filter).is_none());
    main.window.destroy();
    Ok(())
}

/// Files can only be dragged out of the window if the user wants that.
pub fn files_are_dragged_if_the_user_wants() -> Outcome {
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    settings.set("TorrentProperties/SplitterSizes", &"200,300".to_owned());
    let (main, _) = window(&settings);
    main.update(&with_files("/downloads", &[("t/a", 1, 1)]));
    main.list().table.model().ok_or("no model")?.select_all();
    main.window.activate_action("win.tab-4", None)?;
    pause()?;
    let table = panel_table(&main)?;
    table.model().ok_or("no model")?.select_all();
    let controllers = table.observe_controllers();
    let mut sources = controllers.iter::<glib::Object>().flatten();
    let source = sources.find_map(|found| found.downcast::<gtk4::DragSource>().ok()).ok_or("nothing to drag")?;
    let offers = || source.emit_by_name::<Option<gdk::ContentProvider>>("prepare", &[&1.0_f64, &1.0_f64]).is_some();
    assert!(!offers());
    settings.set("Preferences/General/TorrentContentDragEnabled", &true);
    assert!(offers());
    main.window.destroy();
    Ok(())
}

/// The menu of the row with this name.
fn file_menu(files: &ColumnView, name: &str) -> Result<gio::MenuModel, String> {
    let cell = label(files, name)?.ancestor(gtk4::TreeExpander::static_type()).ok_or("no cell")?;
    context_menu(&cell, &cell)
}

pub fn the_files_have_a_menu() -> Outcome {
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    settings.set("TorrentProperties/SplitterSizes", &"200,300".to_owned());
    let (main, commands) = window(&settings);
    let files = [("t/a", 3, 0), ("t/b", 1, 7), ("t/c", 2, 1), ("t/sub/d", 5, 1)];
    let session = with_files("/downloads", &files);
    let id = *session.torrents.keys().next().ok_or("no torrent")?;
    main.update(&session);
    main.list().table.model().ok_or("no model")?.select_all();
    main.window.activate_action("win.tab-4", None)?;
    pause()?;
    let table = panel_table(&main)?;
    let model = table.model().ok_or("no model")?;
    let names = || {
        let texts = shown_texts(&table).into_iter();
        texts.filter(|text| ["t", "a", "b", "c", "d", "sub"].contains(&text.as_str())).collect::<Vec<_>>()
    };
    let priorities = || match edits(&commands).pop() {
        Some(Asked::Edit(ids, Edit::Priorities(priorities))) if ids == [id] => priorities,
        other => panic!("{other:?}"),
    };

    // Nothing remains to download, so all sizes are in one column.
    for size in ["3.0 MiB", "1.0 MiB", "2.0 MiB", "5.0 MiB"] {
        assert!(shows(&table, size), "{size} is not in {:?}", shown_texts(&table));
    }
    let all_titles = ["Name", "Total Size", "Progress", "Download Priority", "Remaining", "Availability"];
    assert_eq!(titles(&table), all_titles);
    assert_eq!(entries(&header_menu(&table)?), [&all_titles[..], &["Resize columns"]].concat());
    // As in upstream, the names always show.
    let (action, _) = menu_action(&header_menu(&table)?, "Name").ok_or("no entry")?;
    let _ = table.activate_action(&action, None);
    assert!(columns(&table)[0].is_visible());
    assert_eq!(names(), ["t", "sub", "a", "b", "c"]);
    table.sort_by_column(Some(&columns(&table)[1]), SortType::Descending);
    pause()?;
    assert_eq!(names(), ["t", "sub", "a", "c", "b"]);

    let menu = file_menu(&table, "b")?;
    let single = ["Open", "Open containing folder", "Copy path", "Rename...", "Batch rename...", "Priority"];
    assert_eq!(entries(&menu), single);
    choose_entry(&menu, &table, "Copy path")?;
    assert_eq!(copied(&table)?, "/downloads/t/b.part");
    choose_entry(&file_menu(&table, "sub")?, &table, "Copy path")?;
    assert_eq!(copied(&table)?, "/downloads/t/sub");

    let menu = submenu(&menu, "Priority").ok_or("no priorities")?;
    assert_eq!(entries(&menu), ["Do not download", "Normal", "High", "Maximum", "By shown file order"]);
    file_menu(&table, "b")?;
    edits(&commands);
    choose_entry(&menu, &table, "High")?;
    assert_eq!(priorities(), [0, 6, 1, 1]);
    choose_entry(&menu, &table, "Do not download")?;
    assert_eq!(priorities(), [0, 0, 1, 1]);
    choose_entry(&menu, &table, "Normal")?;
    assert_eq!(priorities(), [0, 1, 1, 1]);
    // The rows of the files, which the size sorts.
    model.select_item(2, true);
    model.select_item(3, false);
    model.select_item(4, false);
    assert_eq!(entries(&file_menu(&table, "a")?), ["Batch rename...", "Priority"]);
    choose_entry(&menu, &table, "By shown file order")?;
    assert_eq!(priorities(), [7, 1, 6, 1]);

    press(&main.window, "Select All")?;
    assert_eq!(priorities(), [1; 4]);
    columns_can_be_fitted(&table)?;

    // The selected files can be dragged to other programs, once the user turned that on.
    let controllers = table.observe_controllers();
    let mut drags =
        controllers.iter::<glib::Object>().flatten().filter_map(|found| found.downcast::<gtk4::DragSource>().ok());
    let drag = drags.next().ok_or("nothing to drag")?;
    let dragged = || drag.emit_by_name::<Option<gdk::ContentProvider>>("prepare", &[&1.0_f64, &1.0_f64]);
    model.select_item(2, true);
    assert!(dragged().is_none());
    settings.set("Preferences/General/TorrentContentDragEnabled", &true);
    let files_in_hand = dragged().ok_or("no files")?.value(gdk::FileList::static_type())?.get::<gdk::FileList>()?;
    let paths: Vec<_> = files_in_hand.files().iter().filter_map(|file| file.path()).collect();
    assert_eq!(paths, [Path::new("/downloads/t/a.part")]);
    // A torrent without a place has nothing to open.
    main.update(&with_files("", &files));
    model.unselect_all();
    pause()?;
    assert_eq!(entries(&file_menu(&table, "a")?), single[3..]);
    main.window.destroy();

    // In the add dialog the columns are fixed.
    let list = FileList::new(Arc::clone(&settings), || ());
    let window = Window::builder().child(&list.widget).default_width(900).default_height(300).build();
    window.present();
    let name = "a name that is long enough to need more room than the other columns leave for it".to_owned();
    list.set_contents(Contents::new([(name.into(), 1 << 20, Priority::Normal)]));
    assert_eq!(titles(&list.table), ["Name", "Total Size", "Download Priority"]);
    assert_eq!(entries(&header_menu(&list.table)?), ["Resize columns"]);
    columns(&list.table)[1].set_fixed_width(500);
    choose_entry(&header_menu(&list.table)?, &list.table, "Resize columns")?;
    assert!(columns(&list.table)[1].fixed_width() < 200);
    window.destroy();
    Ok(())
}

pub fn the_preview_lists_files() -> Outcome {
    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    let (main, _) = window(&settings);
    // Two files with the same name, and one without a preview before them.
    let mut session = with_files("/nowhere", &[("t/a.txt", 9, 1), ("t/1/film.mkv", 2, 1), ("t/2/film.mkv", 1, 1)]);
    for torrent in session.torrents.values_mut() {
        let torrent = Arc::make_mut(torrent);
        let mut files = torrent.files.to_vec();
        (files[1].progress, files[2].progress) = (0.25, 0.75);
        torrent.files = files.into();
    }
    main.update(&session);
    main.list().table.model().ok_or("no model")?.select_all();
    main.window.activate_action("torrent.preview", None)?;
    let window = wait_for("the preview", || dialog("Preview selection"))?;
    pause()?;
    let table = find::<ColumnView>(window.upcast_ref(), &|_| true).ok_or("no table")?;
    // The number of the file has no column, and no column can be hidden.
    assert_eq!(titles(&table), ["Name", "Size", "Progress"]);
    assert_eq!(entries(&header_menu(&table)?), ["Resize columns"]);
    let sizes = || shown_texts(&table).into_iter().filter(|text| text.ends_with(" MiB")).collect::<Vec<_>>();
    let bars = || {
        let mut bars = Vec::new();
        all::<ProgressBar>(table.upcast_ref(), &mut bars);
        let bars = bars.iter().filter(|bar| bar.is_mapped());
        bars.map(|bar| (bar.text().map(String::from).unwrap_or_default(), bar.fraction())).collect::<Vec<_>>()
    };
    let (quarter, most) = (("25.0%".to_owned(), 0.25), ("75.0%".to_owned(), 0.75));
    let sort = |column: usize, order| -> Outcome {
        table.sort_by_column(Some(&columns(&table)[column]), order);
        Ok(pause()?)
    };
    sort(1, SortType::Ascending)?;
    assert_eq!((sizes(), bars()), (vec!["1.0 MiB".into(), "2.0 MiB".into()], vec![most.clone(), quarter.clone()]));
    sort(2, SortType::Ascending)?;
    assert_eq!((sizes(), bars()), (vec!["2.0 MiB".into(), "1.0 MiB".into()], vec![quarter, most]));
    // The order of the rows does not matter for which file opens.
    for (row, path) in [(0, "t/1/film.mkv"), (1, "t/2/film.mkv")] {
        table.model().ok_or("no model")?.select_item(row, true);
        click(&window, "Preview")?;
        dismiss(&format!("Sorry, we can't preview this file: \"/nowhere/{path}.part\"."))?;
    }
    columns_can_be_fitted(&table)?;
    window.close();
    main.window.destroy();
    Ok(())
}

/// Runs itself again with folders in which a script is the program for everything, and notes what it gets. There is a
/// session bus with nobody on it, and then none.
pub fn the_desktop_opens_files_and_pages() -> Outcome {
    if let Some(folder) = std::env::var_os(DESKTOP) {
        return opens_on(Path::new(&folder));
    }
    let folder = tempfile::tempdir()?;
    let root = folder.path().canonicalize()?;
    let path = root.to_str().ok_or("no path")?;
    std::fs::create_dir_all(root.join("data/applications"))?;
    std::fs::create_dir_all(root.join("config"))?;
    std::fs::write(root.join("open.sh"), format!("echo \"$1\" >>{path}/opened\n"))?;
    let entry = format!("[Desktop Entry]\nType=Application\nName=Test\nExec=/bin/sh {path}/open.sh %u\n");
    std::fs::write(root.join("data/applications/test.desktop"), entry)?;
    let types = ["x-scheme-handler/http", "text/plain", "inode/directory", "video/x-matroska"]
        .map(|kind| format!("{kind}=test.desktop\n"));
    std::fs::write(root.join("config/mimeapps.list"), format!("[Default Applications]\n{}", types.concat()))?;
    let program = std::env::current_exe()?;
    let mut on_bus = Command::new("dbus-run-session");
    on_bus.arg("--").arg(&program);
    let mut alone = Command::new(&program);
    alone.env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nowhere");
    for (mut run, name) in [(on_bus, "with a bus"), (alone, "without a bus")] {
        let status = run
            .env("MILLRACE_TEST_ONLY", "the_desktop_opens_files_and_pages")
            .env(DESKTOP, &root)
            .env("XDG_DATA_HOME", root.join("data"))
            .env("XDG_CONFIG_HOME", root.join("config"))
            .stdout(Stdio::null())
            .status()?;
        if !status.success() {
            return Err(format!("the run {name} failed: {status}").into());
        }
    }
    Ok(())
}

fn opens_on(root: &Path) -> Outcome {
    let opened = || std::fs::read_to_string(root.join("opened")).unwrap_or_default();
    let next = || -> Result<String, Box<dyn std::error::Error>> {
        let text = wait_for("the program", || Some(opened()).filter(|text| text.ends_with('\n')))?;
        std::fs::remove_file(root.join("opened"))?;
        Ok(text.trim_end().to_owned())
    };

    let page = |name: &str, url: &str| SearchResult { description_url: url.to_owned(), ..result(name, 1, 1) };
    let results =
        vec![page("film a", "http://site.example/a"), page("film b", "file:///etc/hosts"), page("film c", "")];
    let rig = Searching::new("film", results)?;
    rig.wait("film a")?;
    let table = rig.table()?;
    let open = |name: &str| -> Outcome {
        choose_entry(&context_menu(&table, &label(&table, name)?)?, &table, "Open description page")
    };
    open("film a")?;
    assert_eq!(next()?, "http://site.example/a");
    open("film c")?;
    dismiss("Entry \"film c\" has no description page URL provided.")?;
    // A local file does not open, but the others do.
    table.model().ok_or("no model")?.select_all();
    open("film b")?;
    dismiss(
        "Blocked opening search result description page URL. The following result URL is pointing to local file and it \
         may be malicious behaviour:\nfilm b",
    )?;
    assert_eq!(next()?, "http://site.example/a");
    assert!(rig.log.since(None).iter().any(|message| message.text.contains("URL: \"file:///etc/hosts\"")));
    rig.end();

    let folder = tempfile::tempdir()?;
    let settings = settings(&folder)?;
    settings.set("TorrentProperties/SplitterSizes", &"200,300".to_owned());
    let (main, commands) = window(&settings);
    std::fs::create_dir_all(root.join("files/t"))?;
    std::fs::write(root.join("files/t/a.txt"), "text")?;
    let location = root.join("files");
    let mut session = with_files(location.to_str().ok_or("no path")?, &[("t/a.txt", 1, 1), ("t/b.txt", 1, 1)]);
    for torrent in session.torrents.values_mut() {
        let torrent = Arc::make_mut(torrent);
        let files = torrent.files.iter().map(|file| FileView { disk_path: file.path.clone(), ..file.clone() });
        torrent.files = files.collect();
    }
    let id = *session.torrents.keys().next().ok_or("no torrent")?;
    main.update(&session);
    main.list().table.model().ok_or("no model")?.select_all();
    main.window.activate_action("win.tab-4", None)?;
    pause()?;
    let table = panel_table(&main)?;
    let path = |path: &str| location.join(path).to_str().map(ToOwned::to_owned);
    edits(&commands);
    // Without the second file, its folder opens all the same.
    let cases = [("a.txt", "Open", "t/a.txt"), ("t", "Open", "t"), ("b.txt", "Open containing folder", "t")];
    for (name, entry, expected) in cases {
        choose_entry(&file_menu(&table, name)?, &table, entry)?;
        // The desktop hands over a path or its address.
        let opened = next().map_err(|error| format!("{entry} {name}: {error}"))?;
        let opened = opened.trim_start_matches("file://").trim_end_matches('/');
        assert_eq!(Some(opened.to_owned()), path(expected), "{entry} {name}");
        assert_eq!(edits(&commands), [Asked::Edit(vec![id], Edit::FlushCache)]);
    }
    // Nothing on the bus of this test can select a file, so the program has to start a file manager.
    choose_entry(&file_menu(&table, "a.txt")?, &table, "Open containing folder")?;
    let shown = Asked::ShowInFolder(location.join("t/a.txt").try_into()?);
    wait_for("the file manager", || commands.borrow().contains(&shown).then_some(()))?;
    assert_eq!(edits(&commands), [Asked::Edit(vec![id], Edit::FlushCache), shown]);

    // A preview opens once its dialog is gone.
    let mut session = with_files(location.to_str().ok_or("no path")?, &[("t/a.mkv", 1, 1), ("t/b.mkv", 1, 1)]);
    for torrent in session.torrents.values_mut() {
        let torrent = Arc::make_mut(torrent);
        let files = torrent.files.iter().map(|file| FileView { disk_path: file.path.clone(), ..file.clone() });
        torrent.files = files.collect();
    }
    for name in ["a", "b"] {
        std::fs::write(root.join(format!("files/t/{name}.mkv")), "text")?;
    }
    main.update(&session);
    main.list().table.model().ok_or("no model")?.select_all();
    main.window.activate_action("torrent.preview", None)?;
    click(&wait_for("the preview", || dialog("Preview selection"))?, "Preview")?;
    assert!(dialog("Preview selection").is_none());
    assert_eq!(Some(next()?.trim_start_matches("file://").to_owned()), path("t/a.mkv"));
    main.window.destroy();
    Ok(())
}
