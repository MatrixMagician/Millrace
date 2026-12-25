//! One search with its results. Ported from upstream's `searchjobwidget.cpp`.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::gio::{Cancellable, Menu, SimpleAction, SimpleActionGroup};
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{DropDown, Entry, Label, Orientation, SortType, SpinButton, UriLauncher, Window};
use mr_config::SettingsStore;
use mr_core::{Log, LogKind};
use mr_net::Url;
use mr_net::unit_name;
use mr_search::{Query, SearchEnd, SearchPlugin, SearchPlugins, SearchResult, TabStore};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot};

use crate::columns::INFINITY;
use crate::main_window::Command;
use crate::menus::{append, append_submenu};
use crate::number_field::name_least;
use crate::row_table::RowTable;
use crate::search_results::{Column, ResultFilter, ResultRow, size_in_bytes};
use crate::texts::{fill, phrase, tr, tr_as, without_tags};
use crate::trackers_tab::warn;

const FILTERING_MODE: &str = "Search/FilteringMode";
/// In the settings.
const EVERYWHERE: &str = "Everywhere";
const USES_REGEX: &str = "SearchTab/UseRegexAsFilteringPattern";
const MEBIBYTES: u32 = 2;
const GIBIBYTES: u32 = 3;
/// How many batches of results one update of the list takes at most.
const MOST_BATCHES: usize = 1000;

/// What the search window needs of the program.
#[derive(Clone)]
pub struct SearchEngine {
    pub plugins: Arc<SearchPlugins>,
    pub store: Arc<TabStore>,
    pub log: Arc<Log>,
    /// Processes and downloads need it, and the thread of the window is not part of it.
    pub runtime: Handle,
}

impl SearchEngine {
    /// Asks on the runtime, because the first question starts Python.
    pub async fn all_plugins(&self) -> Vec<SearchPlugin> {
        let plugins = Arc::clone(&self.plugins);
        self.runtime.spawn(async move { plugins.all().await }).await.unwrap_or_default()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchState {
    /// The results are from the last run of the program.
    Ready,
    Ongoing,
    Finished,
    Failed,
    Aborted,
    NoResults,
}

impl SearchState {
    pub fn text(self) -> Cow<'static, str> {
        match self {
            Self::Ready => "".into(),
            Self::Ongoing => tr("SearchJobWidget", "Searching..."),
            Self::Finished => tr("SearchJobWidget", "Search has finished"),
            Self::Failed => tr("SearchJobWidget", "An error occurred during search..."),
            Self::Aborted => tr("SearchJobWidget", "Search aborted"),
            Self::NoResults => tr("SearchJobWidget", "Search returned no results"),
        }
    }

    pub fn icon(self) -> Option<&'static str> {
        match self {
            Self::Ready => None,
            Self::Ongoing => Some("queued"),
            Self::Finished => Some("task-complete"),
            Self::Failed => Some("error"),
            Self::Aborted => Some("task-reject"),
            Self::NoResults => Some("dialog-warning"),
        }
    }
}

type OnState = Box<dyn Fn(&Rc<SearchPage>)>;

pub struct SearchPage {
    pub widget: gtk4::Box,
    pub id: String,
    pub filter_text: Entry,
    table: RowTable<ResultRow>,
    count: Label,
    settings: Arc<SettingsStore>,
    engine: SearchEngine,
    pattern: RefCell<String>,
    state: Cell<SearchState>,
    results: RefCell<Vec<Rc<SearchResult>>>,
    /// The places of the results that the user has downloaded.
    visited: RefCell<HashSet<usize>>,
    filter: RefCell<ResultFilter>,
    /// Dropping it stops the search.
    stop: RefCell<Option<oneshot::Sender<()>>>,
    reading: RefCell<Option<glib::JoinHandle<()>>>,
    send: Rc<dyn Fn(Command)>,
    on_state: OnState,
}

impl SearchPage {
    pub fn new(
        id: String,
        settings: Arc<SettingsStore>,
        engine: SearchEngine,
        send: Rc<dyn Fn(Command)>,
        on_state: impl Fn(&Rc<Self>) + 'static,
    ) -> Rc<Self> {
        let regex_menu = Menu::new();
        regex_menu.append(Some(&tr("SearchJobWidget", "Use regular expressions")), Some("results.regex"));
        let filter_text = Entry::builder()
            .placeholder_text(tr("SearchJobWidget", "Filter search results..."))
            .extra_menu(&regex_menu)
            .hexpand(true)
            .build();
        let count = Label::builder().use_markup(true).build();
        let mode = DropDown::from_strings(&[
            &tr("SearchJobWidget", "Torrent names only"),
            &tr("SearchJobWidget", "Everywhere"),
        ]);
        let hint = tr(
            "SearchJobWidget",
            "<html><head/><body><p>Some search engines search in torrent description and in torrent file names too. Whether such results will be shown in the list below is controlled by this mode.</p><p><span style=\" font-weight:600;\">Everywhere </span>disables filtering and shows everything returned by the search engines.</p><p><span style=\" font-weight:600;\">Torrent names only</span> shows only torrents whose names match the search query.</p></body></html>",
        );
        mode.set_tooltip_text(Some(&without_tags(&hint)));
        let is_everywhere = settings.get(FILTERING_MODE, String::new()) == EVERYWHERE;
        mode.set_selected(is_everywhere.into());
        let seeds = [
            limit(0, &tr("SearchJobWidget", "Minimum number of seeds")),
            limit(0, &tr("SearchJobWidget", "Maximum number of seeds")),
        ];
        let sizes = [
            limit(2, &tr("SearchJobWidget", "Minimum torrent size")),
            limit(2, &tr("SearchJobWidget", "Maximum torrent size")),
        ];
        let names: [String; 7] = std::array::from_fn(unit_name);
        let units = [MEBIBYTES, GIBIBYTES].map(|unit| {
            let units = DropDown::from_strings(&names.each_ref().map(String::as_str));
            units.set_selected(unit);
            units
        });
        name_least(&seeds[1], INFINITY);
        name_least(&sizes[1], INFINITY);

        // Upstream has all of this in one line, where GTK's wider fields leave no room for the text.
        let first = gtk4::Box::new(Orientation::Horizontal, 6);
        first.append(&filter_text);
        first.append(&count);
        let line = gtk4::Box::new(Orientation::Horizontal, 6);
        line.append(&Label::new(Some(&tr("SearchJobWidget", "Search in:"))));
        line.append(&mode);
        line.append(&Label::new(Some(&tr("SearchJobWidget", "Seeds:"))));
        line.append(&seeds[0]);
        line.append(&Label::new(Some(&tr("SearchJobWidget", "to"))));
        line.append(&seeds[1]);
        line.append(&Label::new(Some(&tr("SearchJobWidget", "Size:"))));
        line.append(&sizes[0]);
        line.append(&units[0]);
        line.append(&Label::new(Some(&tr("SearchJobWidget", "to"))));
        line.append(&sizes[1]);
        line.append(&units[1]);
        let table = RowTable::new(Some((&settings, "SearchTab", Column::Name, SortType::Descending)));
        let widget = gtk4::Box::new(Orientation::Vertical, 3);
        widget.append(&first);
        widget.append(&line);
        widget.append(&table.widget);

        let page = Rc::new(Self {
            widget,
            id,
            filter_text,
            table,
            count,
            settings,
            engine,
            pattern: RefCell::default(),
            state: Cell::new(SearchState::Ready),
            results: RefCell::default(),
            visited: RefCell::default(),
            filter: RefCell::new(ResultFilter::new(!is_everywhere)),
            stop: RefCell::default(),
            reading: RefCell::default(),
            send,
            on_state: Box::new(on_state),
        });
        page.follow_filters(&mode, &seeds, &sizes, &units);
        page.add_actions();
        page.refresh();
        page
    }

    fn follow_filters(
        self: &Rc<Self>,
        mode: &DropDown,
        seeds: &[SpinButton; 2],
        sizes: &[SpinButton; 2],
        units: &[DropDown; 2],
    ) {
        let weak = Rc::downgrade(self);
        mode.connect_selected_notify(move |mode| {
            let Some(page) = weak.upgrade() else { return };
            let is_everywhere = mode.selected() == 1;
            let name = if is_everywhere { EVERYWHERE } else { "OnlyNames" };
            page.settings.set(FILTERING_MODE, &name.to_owned());
            page.filter.borrow_mut().needs_words = !is_everywhere;
            page.refresh();
        });
        for seed in seeds {
            let (weak, seeds) = (Rc::downgrade(self), seeds.each_ref().map(|seed| seed.downgrade()));
            seed.connect_value_changed(move |_| {
                let (Some(page), [Some(min), Some(max)]) =
                    (weak.upgrade(), seeds.each_ref().map(|seed| seed.upgrade()))
                else {
                    return;
                };
                page.filter.borrow_mut().seeds = (min.value_as_int().into(), max.value_as_int().into());
                page.refresh();
            });
        }
        // The fields own this closure, so it must not own them.
        let sizes_read = sizes.each_ref().map(|size| size.downgrade());
        let units_read = units.each_ref().map(|unit| unit.downgrade());
        let weak = Rc::downgrade(self);
        let apply = Rc::new(move || {
            let Some(page) = weak.upgrade() else { return };
            let size = |index: usize| {
                Some(size_in_bytes(sizes_read[index].upgrade()?.value(), units_read[index].upgrade()?.selected()))
            };
            let (Some(min), Some(max)) = (size(0), size(1)) else { return };
            page.filter.borrow_mut().sizes = (min, max);
            page.refresh();
        });
        for (size, unit) in sizes.iter().zip(units) {
            let (changed, switched) = (Rc::clone(&apply), Rc::clone(&apply));
            size.connect_value_changed(move |_| changed());
            unit.connect_selected_notify(move |_| switched());
        }

        let weak = Rc::downgrade(self);
        self.filter_text.connect_changed(move |_| {
            weak.upgrade().inspect(|page| page.apply_pattern());
        });
        let regex = SimpleAction::new_stateful("regex", None, &self.settings.get(USES_REGEX, false).to_variant());
        let weak = Rc::downgrade(self);
        regex.connect_activate(move |action, _| {
            let Some(page) = weak.upgrade() else { return };
            let is_on = !page.settings.get(USES_REGEX, false);
            action.set_state(&is_on.to_variant());
            page.settings.set(USES_REGEX, &is_on);
            page.apply_pattern();
        });
        let actions = SimpleActionGroup::new();
        actions.add_action(&regex);
        self.filter_text.insert_action_group("results", Some(&actions));
    }

    fn apply_pattern(&self) {
        self.filter.borrow_mut().set_pattern(&self.filter_text.text(), self.settings.get(USES_REGEX, false));
        self.refresh();
    }

    fn add_actions(self: &Rc<Self>) {
        self.on("download", |page| page.download(None));
        self.on("open-download", |page| page.download(Some(false)));
        self.on("skip-dialog", |page| page.download(Some(true)));
        self.on("open-page", |page| page.open_descriptions());
        self.on("copy-name", |page| page.copy(|result| &result.file_name));
        self.on("copy-link", |page| page.copy(|result| &result.file_url));
        self.on("copy-page", |page| page.copy(|result| &result.description_url));
        let weak = Rc::downgrade(self);
        self.table.on_activate(move || {
            weak.upgrade().inspect(|page| page.download(None));
        });
        self.table.set_menu(menu);
    }

    fn on(self: &Rc<Self>, name: &str, run: fn(&Rc<Self>)) {
        let weak = Rc::downgrade(self);
        self.table.on(name, move || {
            weak.upgrade().as_ref().inspect(|page| run(page));
        });
    }

    pub fn pattern(&self) -> String {
        self.pattern.borrow().clone()
    }

    pub fn state(&self) -> SearchState {
        self.state.get()
    }

    pub fn results(&self) -> Vec<SearchResult> {
        self.results.borrow().iter().map(|result| (**result).clone()).collect()
    }

    /// Shows what an earlier run of the program found.
    pub fn restore(&self, pattern: String, results: Vec<SearchResult>) {
        self.filter.borrow_mut().set_words(&pattern);
        *self.pattern.borrow_mut() = pattern;
        self.append(results);
    }

    /// Searches, in place of what the page did before.
    pub fn start(self: &Rc<Self>, query: Query) {
        if let Some(reading) = self.reading.take() {
            reading.abort();
        }
        self.results.borrow_mut().clear();
        self.visited.borrow_mut().clear();
        self.filter.borrow_mut().set_words(&query.pattern);
        *self.pattern.borrow_mut() = query.pattern.clone();
        self.refresh();

        let (stop, stopped) = oneshot::channel();
        let (found, mut batches) = mpsc::unbounded_channel();
        let (finish, finished) = oneshot::channel();
        *self.stop.borrow_mut() = Some(stop);
        let plugins = Arc::clone(&self.engine.plugins);
        let search = async move {
            // Nobody listens once the page is closed.
            let end = plugins.search(&query, stopped, move |results| drop(found.send(results))).await;
            let _ = finish.send(end);
        };
        {
            let _context = self.engine.runtime.enter();
            self.engine.plugins.spawn(search, async {});
        }
        let weak = Rc::downgrade(self);
        let reading = glib::spawn_future_local(async move {
            let mut waiting = Vec::new();
            while batches.recv_many(&mut waiting, MOST_BATCHES).await > 0 {
                let Some(page) = weak.upgrade() else { return };
                page.append(waiting.drain(..).flatten());
            }
            let end = finished.await.unwrap_or(SearchEnd::Failed);
            let Some(page) = weak.upgrade() else { return };
            page.set_state(match end {
                SearchEnd::Stopped => SearchState::Aborted,
                SearchEnd::Failed => SearchState::Failed,
                SearchEnd::Finished if page.results.borrow().is_empty() => SearchState::NoResults,
                SearchEnd::Finished => SearchState::Finished,
            });
        });
        *self.reading.borrow_mut() = Some(reading);
        self.set_state(SearchState::Ongoing);
    }

    pub fn cancel(self: &Rc<Self>) {
        if self.stop.take().is_some() && self.state.get() == SearchState::Ongoing {
            self.set_state(SearchState::Aborted);
        }
    }

    fn set_state(self: &Rc<Self>, state: SearchState) {
        if self.state.replace(state) != state {
            (self.on_state)(self);
        }
    }

    fn append(&self, results: impl IntoIterator<Item = SearchResult>) {
        self.results.borrow_mut().extend(results.into_iter().map(Rc::new));
        self.refresh();
    }

    fn refresh(&self) {
        let (results, visited, filter) = (self.results.borrow(), self.visited.borrow(), self.filter.borrow());
        let accepted = results.iter().enumerate().filter(|(_, result)| filter.accepts(result));
        let rows = accepted.map(|(index, result)| {
            (ResultRow { index, result: Rc::clone(result), is_visited: visited.contains(&index) }, Vec::new())
        });
        let rows: Vec<_> = rows.collect();
        let text = tr_as("SearchJobWidget", "Results (showing <i>%1</i> out of <i>%2</i>):", "i.e: Search results");
        let text = fill(&text, &[&rows.len().to_string(), &results.len().to_string()]);
        self.count.set_markup(&text);
        self.table.update(rows);
    }

    /// `skips_dialog` is `None` to follow the settings.
    fn download(self: &Rc<Self>, skips_dialog: Option<bool>) {
        for row in self.table.selected(|row| Some(row.clone())) {
            self.visited.borrow_mut().insert(row.index);
            let link = row.result.file_url.clone();
            if link.get(..7).is_some_and(|scheme| scheme.eq_ignore_ascii_case("magnet:")) {
                (self.send)(Command::AddFound(link, skips_dialog));
                continue;
            }
            let (plugins, name) = (Arc::clone(&self.engine.plugins), row.result.engine.clone());
            let download = self.engine.runtime.spawn(async move { plugins.download(&name, &link).await });
            let send = Rc::clone(&self.send);
            glib::spawn_future_local(async move {
                // The log says why there is nothing.
                if let Some(source) = download.await.ok().filter(|source| !source.is_empty()) {
                    send(Command::AddFound(source, skips_dialog));
                }
            });
        }
        self.refresh();
    }

    fn open_descriptions(&self) {
        let Some(window) = self.widget.root().and_downcast::<Window>() else { return };
        let (mut without, mut local) = (Vec::new(), Vec::new());
        for result in self.table.selected(|row| Some(Rc::clone(&row.result))) {
            let (name, link) = (&result.file_name, &result.description_url);
            match Url::parse(link) {
                None => without.push(name.clone()),
                Some(url) if url.scheme() == "file" => {
                    self.engine.log.add(LogKind::Warning, format!(
                        "Blocked opening search result description page URL. URL pointing to local file might be malicious behaviour. Name: \"{name}\". URL: \"{link}\"."
                    ));
                    local.push(name.clone());
                }
                // The desktop tells the user what went wrong, if it can.
                Some(url) => UriLauncher::new(&url.to_string()).launch(Some(&window), None::<&Cancellable>, |_| ()),
            }
        }
        if let Some(text) = describe_problems(&without, &local) {
            warn(&window, "Millrace", &text);
        }
    }

    fn copy(&self, field: fn(&SearchResult) -> &String) {
        let texts = self.table.selected(|row| Some(field(&row.result).clone()).filter(|text| !text.is_empty()));
        if !texts.is_empty() {
            self.widget.clipboard().set_text(&texts.join("\n"));
        }
    }
}

impl Drop for SearchPage {
    fn drop(&mut self) {
        if let Some(reading) = self.reading.take() {
            reading.abort();
        }
    }
}

/// Links to local files matter more than missing ones.
fn describe_problems(without: &[String], local: &[String]) -> Option<String> {
    let (text, first, more, rest) = if let [first, more @ ..] = local {
        let text = tr(
            "SearchJobWidget",
            "Blocked opening search result description page URL. The following result URL is pointing to local file and it may be malicious behaviour:\n%1",
        );
        (text, first, more.len(), phrase("SearchJobWidget", "There are %1 more results with the same issue.", ""))
    } else if let [first, more @ ..] = without {
        let text = tr("SearchJobWidget", "Entry \"%1\" has no description page URL provided.");
        (text, first, more.len(), phrase("SearchJobWidget", "There are %1 more entries with the same issue.", ""))
    } else {
        return None;
    };
    let mut text = fill(&text, &[first]);
    if more > 0 {
        text += "\n";
        text += &fill(&rest.tr(), &[&more.to_string()]);
    }
    Some(text)
}

fn menu() -> Menu {
    let (menu, first, last, copy) = (Menu::new(), Menu::new(), Menu::new(), Menu::new());
    append(&first, &tr("SearchJobWidget", "Open download window"), "table.open-download", "download");
    append(&first, &tr("SearchJobWidget", "Download"), "table.skip-dialog", "downloading");
    append(&last, &tr("SearchJobWidget", "Open description page"), "table.open-page", "application-url");
    append(&copy, &tr("SearchJobWidget", "Name"), "table.copy-name", "name");
    append(&copy, &tr("SearchJobWidget", "Download link"), "table.copy-link", "insert-link");
    append(&copy, &tr("SearchJobWidget", "Description page URL"), "table.copy-page", "application-url");
    append_submenu(&last, &tr("SearchJobWidget", "Copy"), "edit-copy", &copy);
    menu.append_section(None, &first);
    menu.append_section(None, &last);
    menu
}

fn limit(digits: u32, tooltip: &str) -> SpinButton {
    let number = SpinButton::with_range(0.0, 1000.0, 1.0);
    number.set_digits(digits);
    number.set_tooltip_text(Some(tooltip));
    number
}

#[cfg(test)]
mod tests {
    use super::describe_problems;

    #[test]
    fn problems_with_descriptions() {
        let names = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>();
        assert_eq!(describe_problems(&[], &[]), None);
        let text = describe_problems(&names(&["a", "b", "c"]), &[]).unwrap();
        let expected =
            "Entry \"a\" has no description page URL provided.\nThere are 2 more entries with the same issue.";
        assert_eq!(text, expected);
        let text = describe_problems(&names(&["a"]), &names(&["d"])).unwrap();
        assert!(text.ends_with("malicious behaviour:\nd"), "{text}");
    }
}
