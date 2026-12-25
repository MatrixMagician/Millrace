//! The tab that searches for torrents. Ported from upstream's `searchwidget.cpp`.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, mpsc};
use std::thread;

use gtk4::gio::{Menu, SimpleAction, SimpleActionGroup};
use gtk4::prelude::*;
use gtk4::{
    Align, Button, DropDown, Entry, GestureClick, Image, Label, Notebook, Orientation, ShortcutScope, Stack,
    StringList, Widget, Window, gdk, glib,
};
use mr_config::SettingsStore;
use mr_search::{Query, SavedTab, SavedTabs, SearchPlugin, TabStore, category_name};
use tokio::sync::oneshot;

use crate::compare::ignoring_case;
use crate::completion::complete;
use crate::context_menu::pop_up;
use crate::icons::{self, titled};
use crate::main_window::{Command, shortcuts};
use crate::plugin_dialog::show_plugins;
use crate::search_page::{SearchEngine, SearchPage, SearchState};
use crate::texts::{Phrase, phrase, tr, tr_as};
use crate::trackers_tab::warn;

const STORES_TABS: &str = "Search/StoreSearchJobs";
const STORES_RESULTS: &str = "Search/StoreSearchJobResults";
const HISTORY_LENGTH: &str = "Search/HistoryLength";
const CLOSES_WITH_MIDDLE_CLICK: &str = "Search/CloseSearchTabWithMiddleClick";
const ALL: &str = "all";
const ENABLED: &str = "enabled";
const SELECT: &str = "multi";
const NO_PLUGINS: Phrase = phrase(
    "SearchWidget",
    "There aren't any search plugins installed.\nClick the \"Search plugins...\" button at the bottom right of the window to install some.",
    "",
);

/// The comments are those of upstream.
fn hint() -> String {
    [
        tr("SearchWidget", "A phrase to search for."),
        "\n".into(),
        tr("SearchWidget", "Spaces in a search term may be protected by double quotes."),
        "\n\n".into(),
        tr_as("SearchWidget", "Example:", "Search phrase example"),
        "\n".into(),
        tr_as(
            "SearchWidget",
            "<b>foo bar</b>: search for <b>foo</b> and <b>bar</b>",
            "Search phrase example, illustrates quotes usage, a pair of space delimited words, individual words are highlighted",
        ),
        "\n".into(),
        tr_as(
            "SearchWidget",
            "<b>&quot;foo bar&quot;</b>: search for <b>foo bar</b>",
            "Search phrase example, illustrates quotes usage, double quotedpair of space delimited words, the whole pair is highlighted",
        ),
    ]
    .concat()
}

/// What the settings say about what outlives the program.
#[derive(Clone, Copy, PartialEq)]
struct Kept {
    tabs: bool,
    results: bool,
    history: usize,
}

impl Kept {
    fn read(settings: &SettingsStore) -> Self {
        Self {
            tabs: settings.get(STORES_TABS, false),
            results: settings.get(STORES_RESULTS, false),
            history: usize::try_from(settings.get(HISTORY_LENGTH, 50).clamp(0, 99)).unwrap_or(0),
        }
    }
}

type Work = Box<dyn FnOnce(&TabStore) + Send>;

/// Reads and writes files one after the other, away from the thread of the window.
struct Disk {
    work: Option<mpsc::Sender<Work>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Disk {
    fn new(store: Arc<TabStore>) -> Self {
        let (work, waiting) = mpsc::channel::<Work>();
        let thread = thread::spawn(move || waiting.iter().for_each(|work| work(&store)));
        Self { work: Some(work), thread: Some(thread) }
    }

    fn run(&self, work: impl FnOnce(&TabStore) + Send + 'static) {
        if let Some(sender) = &self.work {
            // The thread only ends with this.
            let _ = sender.send(Box::new(work));
        }
    }
}

impl Drop for Disk {
    fn drop(&mut self) {
        self.work = None;
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[derive(Clone)]
struct Tab {
    page: Rc<SearchPage>,
    title: gtk4::Box,
    icon: Image,
    text: Label,
}

type OnEnd = Box<dyn Fn(&SearchTab, bool)>;

pub struct SearchTab {
    pub widget: gtk4::Box,
    settings: Arc<SettingsStore>,
    engine: SearchEngine,
    send: Rc<dyn Fn(Command)>,
    /// Gets whether the search failed.
    on_end: OnEnd,
    pattern: Entry,
    category: DropDown,
    /// The IDs of what the field above offers.
    categories: RefCell<Vec<String>>,
    choice: DropDown,
    choices: RefCell<Vec<String>>,
    search: Button,
    stop: Button,
    body: Stack,
    pages: Notebook,
    tabs: RefCell<Vec<Tab>>,
    current: RefCell<Option<Rc<SearchPage>>>,
    /// Whether the user has changed the text since the search that shows.
    is_new_pattern: Cell<bool>,
    is_filling: Cell<bool>,
    /// Tabs must not be saved before the earlier ones are back.
    is_restored: Cell<bool>,
    plugins: RefCell<Vec<SearchPlugin>>,
    history: Rc<RefCell<Vec<String>>>,
    kept: Cell<Kept>,
    disk: Disk,
    listening: RefCell<Option<glib::JoinHandle<()>>>,
}

impl SearchTab {
    pub fn new(
        settings: Arc<SettingsStore>,
        engine: SearchEngine,
        send: Rc<dyn Fn(Command)>,
        on_end: impl Fn(&Self, bool) + 'static,
    ) -> Rc<Self> {
        let pattern = Entry::builder().hexpand(true).tooltip_markup(hint()).build();
        let (category, choice) = (DropDown::from_strings(&[]), DropDown::from_strings(&[]));
        let search = Button::builder().child(&titled("edit-find", &tr("SearchWidget", "Search")).0).build();
        let stop = Button::builder().label(tr("SearchWidget", "Stop")).visible(false).build();
        let line = gtk4::Box::new(Orientation::Horizontal, 6);
        for part in [pattern.upcast_ref::<Widget>(), category.upcast_ref(), choice.upcast_ref()] {
            line.append(part);
        }
        line.append(&search);
        line.append(&stop);
        let pages = Notebook::builder().scrollable(true).vexpand(true).build();
        let body = Stack::new();
        body.add_child(&pages);
        body.add_child(&Label::builder().label(NO_PLUGINS.tr()).justify(gtk4::Justification::Center).build());
        let plugins = Button::builder()
            .child(&titled("plugins", &tr("SearchWidget", "Search plugins...")).0)
            .halign(Align::End)
            .build();
        let widget = gtk4::Box::builder().orientation(Orientation::Vertical).spacing(6).margin_top(6).build();
        widget.append(&line);
        widget.append(&body);
        widget.append(&plugins);

        let history: Rc<RefCell<Vec<String>>> = Rc::default();
        complete(&pattern, Rc::clone(&history));
        let tab = Rc::new(Self {
            widget,
            kept: Cell::new(Kept::read(&settings)),
            disk: Disk::new(Arc::clone(&engine.store)),
            settings,
            engine,
            send,
            on_end: Box::new(on_end),
            pattern,
            category,
            categories: RefCell::default(),
            choice,
            choices: RefCell::default(),
            search,
            stop,
            body,
            pages,
            tabs: RefCell::default(),
            current: RefCell::default(),
            is_new_pattern: Cell::default(),
            is_filling: Cell::default(),
            is_restored: Cell::default(),
            plugins: RefCell::default(),
            history,
            listening: RefCell::default(),
        });
        tab.connect(&plugins);
        tab.listen();
        tab.restore();
        tab
    }

    fn connect(self: &Rc<Self>, plugins: &Button) {
        let on_click = |button: &Button, run: fn(&Rc<Self>)| {
            let weak = Rc::downgrade(self);
            button.connect_clicked(move |_| {
                weak.upgrade().as_ref().inspect(|tab| run(tab));
            });
        };
        on_click(plugins, Self::show_plugins);
        on_click(&self.search, Self::search);
        on_click(&self.stop, |tab| {
            tab.current().inspect(SearchPage::cancel);
        });
        let weak = Rc::downgrade(self);
        self.pattern.connect_activate(move |_| {
            // As a click on the button, which is not there while a search runs.
            weak.upgrade().filter(|tab| tab.search.is_visible()).as_ref().inspect(|tab| tab.search());
        });
        let weak = Rc::downgrade(self);
        self.pattern.connect_changed(move |pattern| {
            let Some(tab) = weak.upgrade() else { return };
            if let Some(page) = tab.current() {
                tab.is_new_pattern.set(page.pattern() != pattern.text());
                tab.adjust_buttons();
            }
        });
        let weak = Rc::downgrade(self);
        self.choice.connect_selected_notify(move |_| {
            let Some(tab) = weak.upgrade().filter(|tab| !tab.is_filling.get()) else { return };
            tab.fill_categories();
            if tab.chosen(&tab.choice, &tab.choices) == SELECT {
                tab.show_plugins();
            }
        });
        let weak = Rc::downgrade(self);
        self.pages.connect_switch_page(move |_, widget, _| {
            weak.upgrade().inspect(|tab| tab.page_changed(Some(widget)));
        });
        let weak = Rc::downgrade(self);
        self.pages.connect_page_reordered(move |_, _, _| {
            weak.upgrade().inspect(|tab| tab.save());
        });
        let actions = SimpleActionGroup::new();
        let close = SimpleAction::new("close", None);
        let weak = Rc::downgrade(self);
        close.connect_activate(move |_, _| {
            let Some(tab) = weak.upgrade() else { return };
            tab.current().inspect(|page| tab.close(&page.id));
        });
        actions.add_action(&close);
        self.widget.insert_action_group("search", Some(&actions));
        self.widget.add_controller(shortcuts(&[("<Control>w", "search.close")], ShortcutScope::Local));
    }

    fn current(&self) -> Option<Rc<SearchPage>> {
        self.current.borrow().clone()
    }

    fn window(&self) -> Option<Window> {
        self.widget.root().and_downcast()
    }

    pub fn focus_pattern(&self) {
        self.pattern.grab_focus();
    }

    /// Goes from the text of the search to the filter of its results, and back.
    pub fn toggle_focus(&self) {
        let page = self.current().filter(|_| self.pattern.focus_child().is_some());
        page.as_ref().map_or(&self.pattern, |page| &page.filter_text).grab_focus();
    }

    fn show_plugins(self: &Rc<Self>) {
        self.window().inspect(|window| show_plugins(window, &self.settings, &self.engine));
    }

    /// Follows the plugins, whoever changes them.
    fn listen(self: &Rc<Self>) {
        let (weak, engine) = (Rc::downgrade(self), self.engine.clone());
        let mut events = engine.plugins.subscribe();
        let listening = glib::spawn_future_local(async move {
            loop {
                let plugins = engine.all_plugins().await;
                let Some(tab) = weak.upgrade() else { return };
                tab.set_plugins(plugins);
                drop(tab);
                // Missed events do not matter, because the whole list is read again.
                if events.recv().await == Err(tokio::sync::broadcast::error::RecvError::Closed) {
                    return;
                }
            }
        });
        *self.listening.borrow_mut() = Some(listening);
    }

    fn set_plugins(&self, plugins: Vec<SearchPlugin>) {
        if *self.plugins.borrow() == plugins && !self.choices.borrow().is_empty() {
            return;
        }
        let has_plugins = !plugins.is_empty();
        let mut enabled: Vec<_> = plugins.iter().filter(|plugin| plugin.is_enabled).collect();
        enabled.sort_by(|left, right| ignoring_case(&left.full_name, &right.full_name));
        let fixed = [
            (tr("SearchWidget", "Only enabled"), ENABLED),
            (tr("SearchWidget", "All plugins"), ALL),
            (tr("SearchWidget", "Select..."), SELECT),
        ];
        let enabled = enabled.into_iter().map(|plugin| (Cow::from(plugin.full_name.as_str()), plugin.name.as_str()));
        let choices: Vec<_> = fixed.into_iter().chain(enabled).collect();
        self.fill(&self.choice, &self.choices, &choices);
        *self.plugins.borrow_mut() = plugins;
        self.fill_categories();

        let page = if has_plugins { self.body.first_child() } else { self.body.last_child() };
        page.inspect(|page| self.body.set_visible_child(page));
        // GTK does not take the focus from a text that is disabled, and then warns about its cursor.
        if !has_plugins && self.pattern.focus_child().is_some() {
            self.window().inspect(|window| gtk4::prelude::GtkWindowExt::set_focus(window, None::<&Widget>));
        }
        for field in [self.pattern.upcast_ref::<Widget>(), self.category.upcast_ref(), self.choice.upcast_ref()] {
            field.set_sensitive(has_plugins);
        }
        self.search.set_sensitive(has_plugins);
    }

    /// Takes titles and IDs, and selects the first.
    fn fill(&self, field: &DropDown, ids: &RefCell<Vec<String>>, entries: &[(Cow<str>, &str)]) {
        self.is_filling.set(true);
        *ids.borrow_mut() = entries.iter().map(|(_, id)| (*id).to_owned()).collect();
        let titles: Vec<_> = entries.iter().map(|(title, _)| title.as_ref()).collect();
        field.set_model(Some(&StringList::new(&titles)));
        field.set_selected(0);
        self.is_filling.set(false);
    }

    fn fill_categories(&self) {
        let chosen = self.chosen_plugins();
        let mut entries: Vec<(Cow<str>, String)> = Vec::new();
        for plugin in self.plugins.borrow().iter().filter(|plugin| chosen.contains(&plugin.name)) {
            for id in &plugin.categories {
                if !entries.iter().any(|(_, known)| known == id) {
                    entries.push((category_name(id), id.clone()));
                }
            }
        }
        entries.sort_by(|left, right| ignoring_case(&left.0, &right.0));
        let entries = entries.iter().map(|(title, id)| (title.clone(), id.as_str()));
        let entries: Vec<_> = [(category_name(ALL), ALL)].into_iter().chain(entries).collect();
        self.fill(&self.category, &self.categories, &entries);
    }

    fn chosen(&self, field: &DropDown, ids: &RefCell<Vec<String>>) -> String {
        let index = usize::try_from(field.selected()).unwrap_or(usize::MAX);
        ids.borrow().get(index).cloned().unwrap_or_default()
    }

    fn chosen_plugins(&self) -> Vec<String> {
        let choice = self.chosen(&self.choice, &self.choices);
        let plugins = self.plugins.borrow();
        let names = |with_disabled: bool| {
            let plugins = plugins.iter().filter(|plugin| with_disabled || plugin.is_enabled);
            plugins.map(|plugin| plugin.name.clone()).collect()
        };
        match choice.as_str() {
            ALL => names(true),
            ENABLED | SELECT => names(false),
            _ => vec![choice],
        }
    }

    fn query(&self, pattern: String) -> Query {
        Query { pattern, category: self.chosen(&self.category, &self.categories), plugins: self.chosen_plugins() }
    }

    fn search(self: &Rc<Self>) {
        self.is_new_pattern.set(false);
        let pattern = self.pattern.text().trim().to_owned();
        if pattern.is_empty() {
            let text = tr("SearchWidget", "Please type a search pattern first");
            self.window().inspect(|window| warn(window, &tr("SearchWidget", "Empty search pattern"), &text));
            return;
        }
        let query = self.query(pattern.clone());
        self.with_python(move |tab| {
            let page = tab.new_page(tab.new_id());
            page.start(query);
            let index = tab.add(&page);
            tab.pages.set_current_page(Some(index));
            tab.adjust_buttons();
            tab.remember(pattern);
            tab.save();
        });
    }

    /// Runs `work` unless Python is missing.
    fn with_python(self: &Rc<Self>, work: impl FnOnce(&Rc<Self>) + 'static) {
        let (weak, plugins) = (Rc::downgrade(self), Arc::clone(&self.engine.plugins));
        let python = self.engine.runtime.spawn(async move { plugins.python().await });
        glib::spawn_future_local(async move {
            let has_python = python.await.is_ok_and(|python| python.is_some());
            let Some(tab) = weak.upgrade() else { return };
            if has_python {
                return work(&tab);
            }
            let text = tr("SearchWidget", "Please install Python to use the Search Engine.");
            tab.window().inspect(|window| warn(window, &tr("SearchWidget", "Search Engine"), &text));
        });
    }

    fn new_id(&self) -> String {
        loop {
            let id = glib::random_int().to_string();
            if self.find(&id).is_none() {
                return id;
            }
        }
    }

    fn new_page(self: &Rc<Self>, id: String) -> Rc<SearchPage> {
        let weak = Rc::downgrade(self);
        SearchPage::new(id, Arc::clone(&self.settings), self.engine.clone(), Rc::clone(&self.send), move |page| {
            weak.upgrade().inspect(|tab| tab.state_changed(page));
        })
    }

    fn find(&self, id: &str) -> Option<Tab> {
        self.tabs.borrow().iter().find(|tab| tab.page.id == id).cloned()
    }

    /// Returns the number of the new page.
    fn add(self: &Rc<Self>, page: &Rc<SearchPage>) -> u32 {
        let title = gtk4::Box::new(Orientation::Horizontal, 4);
        let (icon, text) = (Image::new(), Label::new(None));
        let close = Button::builder().icon_name("window-close-symbolic").has_frame(false).build();
        title.append(&icon);
        title.append(&text);
        title.append(&close);
        let (weak, id) = (Rc::downgrade(self), page.id.clone());
        close.connect_clicked(move |_| {
            weak.upgrade().inspect(|tab| tab.close(&id));
        });
        for button in [gdk::BUTTON_PRIMARY, gdk::BUTTON_MIDDLE, gdk::BUTTON_SECONDARY] {
            let click = GestureClick::builder().button(button).build();
            let (weak, id) = (Rc::downgrade(self), page.id.clone());
            click.connect_pressed(move |_, count, x, y| {
                let Some(tab) = weak.upgrade() else { return };
                match button {
                    gdk::BUTTON_PRIMARY if count == 2 => {
                        tab.find(&id).inspect(|found| tab.pattern.set_text(&found.page.pattern()));
                    }
                    gdk::BUTTON_MIDDLE if tab.settings.get(CLOSES_WITH_MIDDLE_CLICK, true) => tab.close(&id),
                    gdk::BUTTON_SECONDARY => tab.show_menu(&id, x, y),
                    _ => {}
                }
            });
            title.add_controller(click);
        }

        // The first page becomes the current one before `append_page` returns.
        let tab = Tab { page: Rc::clone(page), title: title.clone(), icon, text };
        show_state(&tab);
        self.tabs.borrow_mut().push(tab);
        let index = self.pages.append_page(&page.widget, Some(&title));
        self.pages.set_tab_reorderable(&page.widget, true);
        index
    }

    fn show_menu(self: &Rc<Self>, id: &str, x: f64, y: f64) {
        let Some(tab) = self.find(id) else { return };
        let actions = SimpleActionGroup::new();
        let on = |name: &str, run: fn(&Rc<Self>, &Tab)| {
            let (action, weak, about) = (SimpleAction::new(name, None), Rc::downgrade(self), id.to_owned());
            action.connect_activate(move |_, _| {
                let Some(owner) = weak.upgrade() else { return };
                owner.find(&about).inspect(|tab| run(&owner, tab));
            });
            actions.add_action(&action);
        };
        on("refresh", |owner, tab| {
            let (page, query) = (Rc::clone(&tab.page), owner.query(tab.page.pattern()));
            owner.with_python(move |_| page.start(query));
        });
        on("stop", |_, tab| tab.page.cancel());
        on("close", |owner, tab| owner.close(&tab.page.id));
        on("close-all", |owner, _| {
            let ids: Vec<_> = owner.tabs.borrow().iter().map(|tab| tab.page.id.clone()).collect();
            ids.iter().for_each(|id| owner.close(id));
        });
        self.pages.insert_action_group("tab", Some(&actions));
        let (menu, first, last) = (Menu::new(), Menu::new(), Menu::new());
        if tab.page.state() == SearchState::Ongoing {
            first.append(Some(&tr("SearchWidget", "Stop search")), Some("tab.stop"));
        } else {
            first.append(Some(&tr("SearchWidget", "Refresh tab")), Some("tab.refresh"));
        }
        last.append(Some(&tr("SearchWidget", "Close tab")), Some("tab.close"));
        last.append(Some(&tr("SearchWidget", "Close all tabs")), Some("tab.close-all"));
        menu.append_section(None, &first);
        menu.append_section(None, &last);
        pop_up(&menu, &self.pages, &tab.title, x, y);
    }

    fn close(&self, id: &str) {
        let Some(tab) = self.find(id) else { return };
        self.tabs.borrow_mut().retain(|tab| tab.page.id != id);
        self.pages.remove_page(self.pages.page_num(&tab.page.widget));
        if self.tabs.borrow().is_empty() {
            self.page_changed(None);
        }
        let id = id.to_owned();
        self.disk.run(move |store| store.remove_results(&id));
        self.save();
    }

    fn page_changed(&self, widget: Option<&Widget>) {
        let tabs = self.tabs.borrow().clone();
        let page = tabs.iter().find(|tab| Some(tab.page.widget.upcast_ref()) == widget).map(|tab| Rc::clone(&tab.page));
        self.current.replace(page.clone());
        match page {
            None => self.is_new_pattern.set(true),
            Some(page) if !self.is_new_pattern.get() => self.pattern.set_text(&page.pattern()),
            Some(_) => {}
        }
        self.adjust_buttons();
        self.save();
    }

    fn adjust_buttons(&self) {
        let is_ongoing = self.current().is_some_and(|page| page.state() == SearchState::Ongoing);
        let can_stop = is_ongoing && !self.is_new_pattern.get();
        self.search.set_visible(!can_stop);
        self.stop.set_visible(can_stop);
    }

    fn state_changed(&self, page: &Rc<SearchPage>) {
        // A new page starts its search before it has a tab.
        let Some(tab) = self.find(&page.id) else { return };
        show_state(&tab);
        self.adjust_buttons();
        if page.state() == SearchState::Ongoing {
            return;
        }
        (self.on_end)(self, page.state() == SearchState::Failed);
        if self.kept.get().results {
            self.save_results(page);
        }
    }

    fn save_results(&self, page: &SearchPage) {
        let (id, results) = (page.id.clone(), page.results());
        self.disk.run(move |store| store.save_results(&id, &results));
    }

    /// Saves which tabs there are, in the order in which they show.
    fn save(&self) {
        if !self.kept.get().tabs || !self.is_restored.get() {
            return;
        }
        let mut tabs = self.tabs.borrow().clone();
        tabs.sort_by_key(|tab| self.pages.page_num(&tab.page.widget));
        let saved = |tab: &Tab| SavedTab { id: tab.page.id.clone(), pattern: tab.page.pattern(), results: Vec::new() };
        let current = self.current().map(|page| page.id.clone()).unwrap_or_default();
        let session = SavedTabs { tabs: tabs.iter().map(saved).collect(), current };
        self.disk.run(move |store| store.save(&session));
    }

    fn restore(self: &Rc<Self>) {
        let kept = self.kept.get();
        let (sender, loaded) = oneshot::channel();
        self.disk.run(move |store| {
            let session = if kept.tabs { store.load(kept.results) } else { SavedTabs::default() };
            let history = if kept.history > 0 { store.load_history() } else { Vec::new() };
            // The tab may be closed already.
            let _ = sender.send((session, history));
        });
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let Ok((session, mut history)) = loaded.await else { return };
            let Some(tab) = weak.upgrade() else { return };
            for SavedTab { id, pattern, results } in session.tabs {
                if tab.find(&id).is_none() {
                    let page = tab.new_page(id);
                    page.restore(pattern, results);
                    tab.add(&page);
                }
            }
            let current = tab.find(&session.current).and_then(|found| tab.pages.page_num(&found.page.widget));
            if current.is_some() {
                tab.pages.set_current_page(current);
            }
            tab.is_restored.set(true);
            tab.save();
            // What the user searched for in the meantime is the newest.
            let new: Vec<_> = tab.history.take().into_iter().filter(|text| !history.contains(text)).collect();
            history.extend(new);
            keep_newest(&mut history, tab.kept.get().history);
            tab.history.replace(history);
        });
    }

    fn remember(&self, pattern: String) {
        let length = self.kept.get().history;
        if length == 0 || self.history.borrow().contains(&pattern) {
            return;
        }
        self.history.borrow_mut().push(pattern);
        keep_newest(&mut self.history.borrow_mut(), length);
        self.save_history();
    }

    fn save_history(&self) {
        let history = self.history.borrow().clone();
        self.disk.run(move |store| store.save_history(&history));
    }

    /// Follows the settings. Ported from `SearchWidget::onPreferencesChanged`.
    pub fn configure(&self) {
        let now = Kept::read(&self.settings);
        let before = self.kept.replace(now);
        if now == before {
            return;
        }
        if now.tabs != before.tabs {
            if now.tabs {
                self.save();
            } else {
                self.disk.run(TabStore::remove);
            }
        }
        if (now.tabs, now.results) != (before.tabs, before.results) {
            for tab in self.tabs.borrow().iter() {
                if now.results {
                    self.save_results(&tab.page);
                } else {
                    let id = tab.page.id.clone();
                    self.disk.run(move |store| store.remove_results(&id));
                }
            }
        }
        if now.history == 0 && before.history > 0 {
            self.history.borrow_mut().clear();
            self.disk.run(TabStore::remove_history);
        } else if self.history.borrow().len() > now.history {
            keep_newest(&mut self.history.borrow_mut(), now.history);
            self.save_history();
        }
    }
}

impl Drop for SearchTab {
    fn drop(&mut self) {
        if let Some(listening) = self.listening.take() {
            listening.abort();
        }
    }
}

fn show_state(tab: &Tab) {
    let state = tab.page.state();
    tab.text.set_text(&tab.page.pattern());
    tab.icon.set_visible(state.icon().is_some());
    tab.icon.set_icon_name(state.icon().map(icons::name).as_deref());
    tab.title.set_tooltip_text(Some(state.text().as_ref()).filter(|text| !text.is_empty()));
}

/// The oldest come first.
fn keep_newest(history: &mut Vec<String>, length: usize) {
    history.drain(..history.len().saturating_sub(length));
}
