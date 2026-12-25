//! Edits the rules that download from feeds. Ported from upstream's `automatedrssdownloader.cpp`.

use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, LazyLock};
use std::{fs, io};

use gtk4::gio::{Cancellable, File, ListStore, Menu, SimpleAction, SimpleActionGroup};
use gtk4::glib::{self, CollationKey};
use gtk4::prelude::*;
use gtk4::{
    AlertDialog, Button, CheckButton, Entry, FileDialog, FileFilter, GestureClick, Grid, Image, Label, ListBox,
    ListBoxRow, Orientation, PolicyType, ScrolledWindow, SelectionMode, ShortcutScope, SpinButton, Window, gdk, pango,
};
use mr_config::SettingsStore;
use mr_core::wildcard_to_regex;
use mr_rss::Rule;
use pcre2::bytes::{Regex, RegexBuilder};
use serde_json::Map;

use crate::add_dialog::{check, framed, row};
use crate::add_options_form::AddOptionsForm;
use crate::context_menu::{pop_up, select_in_list};
use crate::dialogs::{ask_for_text, close, new_dialog, no, yes};
use crate::icons;
use crate::main_window::shortcuts;
use crate::menus::section;
use crate::number_field::name_least;
use crate::row_table::{Row, RowTable};
use crate::rss_engine::RssEngine;
use crate::rss_tab::splitter;
use crate::saved_size::keep_size;
use crate::texts::{fill, tr, tr_as};
use crate::trackers_tab::warn;

const RULES_SPLITTER: &str = "GUI/Layout/RssDownloaderRulesSplitter";
const MATCHES_SPLITTER: &str = "GUI/Layout/RssDownloaderMatchesSplitter";
const FEEDS_SPLITTER: &str = "GUI/Layout/RssDownloaderFeedsSplitter";
const OLD_EXTENSION: &str = "rssrules";
const LARGEST_FILE: u64 = 10 << 20;

/// Some translators have damaged the markup. GTK would show nothing of such a text.
fn markup(text: &str) -> String {
    if pango::parse_markup(text, '\0').is_ok() {
        return text.to_owned();
    }
    let plain: String = text.split('<').map(|part| part.split_once('>').map_or(part, |(_, rest)| rest)).collect();
    glib::markup_escape_text(&plain).into()
}

/// Lines with a dot in front.
fn bullets(texts: &[Cow<str>]) -> String {
    texts.iter().map(|text| format!("\n\u{2022} {}", markup(text.trim_end()))).collect()
}

fn episodes_tip() -> String {
    let rules = [
        tr("AutomatedRssDownloader", "Season number is a mandatory non-zero value"),
        tr("AutomatedRssDownloader", "Episode number is a mandatory positive value"),
        tr("AutomatedRssDownloader", "Filter must end with semicolon"),
        tr("AutomatedRssDownloader", "Three range types for episodes are supported: "),
        tr("AutomatedRssDownloader", "Single number: <b>1x25;</b> matches episode 25 of season one"),
        tr("AutomatedRssDownloader", "Normal range: <b>1x25-40;</b> matches episodes 25 through 40 of season one"),
        tr(
            "AutomatedRssDownloader",
            "Infinite range: <b>1x25-;</b> matches episodes 25 and upward of season one, and all episodes of later seasons",
        ),
    ];
    format!(
        "{}\n\n<b>{}1x2;8-15;5;30-;</b>{}\n\n{}{}",
        markup(&tr("AutomatedRssDownloader", "Matches articles based on episode filter.")),
        markup(&tr("AutomatedRssDownloader", "Example: ")),
        markup(&tr_as(
            "AutomatedRssDownloader",
            " will match 2, 5, 8 through 15, 30 and onward episodes of season one",
            "example X will match"
        )),
        markup(tr("AutomatedRssDownloader", "Episode filter rules: ").trim_end()),
        bullets(&rules)
    )
}

/// `effect` is what an empty clause does.
fn expression_tip(is_regex: bool, effect: &str) -> String {
    let mode = if is_regex {
        markup(&tr("AutomatedRssDownloader", "Regex mode: use Perl-compatible regular expressions"))
    } else {
        let rules = [
            tr("AutomatedRssDownloader", "? to match any single character"),
            tr("AutomatedRssDownloader", "* to match zero or more of any characters"),
            tr("AutomatedRssDownloader", "Whitespaces count as AND operators (all words, any order)"),
            tr("AutomatedRssDownloader", "| is used as OR operator"),
        ];
        let title = markup(&tr("AutomatedRssDownloader", "Wildcard mode: you can use"));
        let advice = markup(&tr("AutomatedRssDownloader", "If word order is important use * instead of whitespace."));
        format!("{title}{}\n\n{advice}", bullets(&rules))
    };
    let clause = tr_as(
        "AutomatedRssDownloader",
        "An expression with an empty %1 clause (e.g. %2)",
        "We talk about regex/wildcards in the RSS filters section here. So a valid sentence would be: An expression with an empty | clause (e.g. expr|)",
    );
    let clause = fill(&markup(&clause), &["<tt>|</tt>", "<tt>expr|</tt>"]);
    format!("{mode}\n\n{clause}{}", markup(effect))
}

fn warn_of_taken_name(window: &Window) {
    let text = tr("AutomatedRssDownloader", "A rule with this name already exists, please choose another name.");
    warn(window, &tr("AutomatedRssDownloader", "Rule name conflict"), &text);
}

#[derive(Clone, Copy, Debug)]
enum Column {
    Title,
}

/// A feed, or an article below it.
#[derive(PartialEq)]
struct Match {
    key: String,
    title: String,
    is_feed: bool,
}

impl Row for Match {
    type Column = Column;
    const COLUMNS: &'static [Column] = &[Column::Title];
    const IS_TREE: bool = true;
    const IS_OPEN_AT_FIRST: bool = true;

    fn title(_column: Column) -> Cow<'static, str> {
        "".into()
    }

    fn key(&self) -> String {
        self.key.clone()
    }

    fn text(&self, _column: Column, _is_open: bool) -> String {
        self.title.clone()
    }

    fn tooltip(&self, _column: Column) -> String {
        self.title.clone()
    }

    /// The list has no headers to sort by.
    fn compare(&self, _other: &Self, _column: Column) -> Ordering {
        Ordering::Equal
    }

    fn class(&self) -> Option<&'static str> {
        self.is_feed.then_some("heading")
    }
}

/// A field with a sign that shows while its text is not valid.
struct CheckedEntry {
    entry: Entry,
    sign: Image,
}

impl CheckedEntry {
    fn new(grid: &Grid, line: i32, title: &str) -> Self {
        let entry = Entry::builder().hexpand(true).build();
        let sign = Image::builder().icon_name(icons::name("dialog-warning")).visible(false).build();
        grid.attach(&Label::builder().label(title).xalign(0.0).build(), 0, line, 1, 1);
        grid.attach(&entry, 1, line, 1, 1);
        grid.attach(&sign, 2, line, 1, 1);
        Self { entry, sign }
    }

    /// The problem may have no text.
    fn show(&self, problem: Option<&str>) {
        self.sign.set_visible(problem.is_some());
        self.sign.set_tooltip_text(problem.filter(|text| !text.is_empty()));
        self.entry.set_css_classes(if problem.is_some() { &["error"] } else { &[] });
    }
}

struct RuleRow {
    name: String,
    check: CheckButton,
}

struct RulesDialog {
    window: Window,
    engine: RssEngine,
    warning: Label,
    side: gtk4::Box,
    list: ListBox,
    rows: RefCell<Vec<RuleRow>>,
    /// The only selected rule, with the changes of the user. They are saved when he leaves it.
    current: RefCell<Option<Rule>>,
    /// True while the program changes the fields, and not the user.
    is_filling: Cell<bool>,
    actions: SimpleActionGroup,
    definition: gtk4::Box,
    priority: SpinButton,
    uses_regex: CheckButton,
    must_contain: CheckedEntry,
    must_not_contain: CheckedEntry,
    episodes: CheckedEntry,
    is_smart: CheckButton,
    ignore_days: SpinButton,
    last_match: Label,
    form: AddOptionsForm,
    /// The address of each feed.
    feeds: Vec<(String, CheckButton)>,
    feed_list: gtk4::Box,
    matches: RowTable<Match>,
    listening: RefCell<Option<glib::JoinHandle<()>>>,
}

/// `form` is for the torrents that a rule adds.
pub fn open_rules(parent: &Window, settings: &Arc<SettingsStore>, engine: RssEngine, form: AddOptionsForm) {
    let (window, content) = new_dialog(parent, &tr("AutomatedRssDownloader", "RSS Downloader"));
    keep_size(&window, settings, "AutomatedRssDownloader", (1080, 700));
    let warning = Label::builder()
        .label(tr(
            "AutomatedRssDownloader",
            "Auto downloading of RSS torrents is currently disabled. You can enable it in application settings.",
        ))
        .css_classes(["error"])
        .wrap(true)
        .build();
    content.append(&warning);

    let heading = |text: &str| Label::builder().label(text).xalign(0.0).css_classes(["heading"]).build();
    let header = gtk4::Box::new(Orientation::Horizontal, 2);
    let title = heading(&tr("AutomatedRssDownloader", "Download Rules"));
    title.set_hexpand(true);
    header.append(&title);
    let clone_tip = format!(
        "{}\n{}",
        tr("AutomatedRssDownloader", "Clone selected rule to a new rule."),
        tr(
            "AutomatedRssDownloader",
            "The cloned rule will be set as disabled and the downloaded episodes history will be cleared."
        )
    );
    for (icon, action, tooltip) in [
        ("edit-copy", "rules.clone", &*clone_tip),
        (
            "edit-rename",
            "rules.rename",
            &tr("AutomatedRssDownloader", "Rename selected rule. You can also use the F2 hotkey to rename."),
        ),
        ("edit-clear", "rules.delete", ""),
        ("list-add", "rules.new", ""),
    ] {
        let button = Button::builder().icon_name(icons::name(icon)).action_name(action).has_frame(false).build();
        button.set_tooltip_text(Some(tooltip).filter(|text| !text.is_empty()));
        header.append(&button);
    }
    let list = ListBox::builder().selection_mode(SelectionMode::Multiple).activate_on_single_click(false).build();
    let side = gtk4::Box::new(Orientation::Vertical, 4);
    side.append(&header);
    side.append(&ScrolledWindow::builder().child(&list).vexpand(true).has_frame(true).build());

    let priority = SpinButton::with_range(f64::from(i32::MIN), f64::from(i32::MAX), 1.0);
    let uses_regex = check(&tr("AutomatedRssDownloader", "Use Regular Expressions"), false);
    let conditions = Grid::builder().row_spacing(6).column_spacing(6).build();
    let must_contain = CheckedEntry::new(&conditions, 0, &tr("AutomatedRssDownloader", "Must Contain:"));
    let must_not_contain = CheckedEntry::new(&conditions, 1, &tr("AutomatedRssDownloader", "Must Not Contain:"));
    let episodes = CheckedEntry::new(&conditions, 2, &tr("AutomatedRssDownloader", "Episode Filter:"));
    episodes.entry.set_tooltip_markup(Some(&episodes_tip()));
    let is_smart = check(&tr("AutomatedRssDownloader", "Use Smart Episode Filter"), false);
    is_smart.set_tooltip_text(Some(
        &tr("AutomatedRssDownloader", "Smart Episode Filter will check the episode number to prevent downloading of duplicates.\nSupports the formats: S01E01, 1x1, 2017.12.31 and 31.12.2017 (Date formats also support - as a separator)"),
    ));
    let ignore_days = SpinButton::with_range(0.0, 365.0, 1.0);
    name_least(&ignore_days, &tr("AutomatedRssDownloader", "Disabled"));
    let ignore_title = Label::builder()
        .label(tr("AutomatedRssDownloader", "Ignore Subsequent Matches for (0 to Disable)"))
        .wrap(true)
        .build();
    let last_match = Label::builder().xalign(1.0).build();
    let definition = gtk4::Box::builder().orientation(Orientation::Vertical).spacing(6).margin_end(12).build();
    definition.append(&row(&[
        Label::new(Some(&tr("AutomatedRssDownloader", "Priority:"))).upcast_ref(),
        priority.upcast_ref(),
    ]));
    definition.append(&uses_regex);
    definition.append(&conditions);
    definition.append(&is_smart);
    let days = Label::new(Some(tr("AutomatedRssDownloader", " days").trim_start()));
    definition.append(&row(&[ignore_title.upcast_ref(), ignore_days.upcast_ref(), days.upcast_ref()]));
    definition.append(&last_match);
    definition.append(&framed(&tr("AutomatedRssDownloader", "Torrent parameters"), &form.widget));
    let scrolled = ScrolledWindow::builder().child(&definition).hscrollbar_policy(PolicyType::Never).build();

    let view = engine.rss.view();
    let feeds = view.items.iter().filter_map(|item| Some((item.name(), item.feed.as_ref()?.url.clone())));
    let mut feeds: Vec<_> = feeds.collect();
    feeds.sort_by_cached_key(|(name, _)| CollationKey::from(*name));
    let feed_list = gtk4::Box::new(Orientation::Vertical, 2);
    let feeds: Vec<_> = feeds.into_iter().map(|(name, url)| (url, check(name, false))).collect();
    feeds.iter().for_each(|(_, check)| feed_list.append(check));
    let lower = gtk4::Box::new(Orientation::Vertical, 4);
    lower.append(&heading(&tr("AutomatedRssDownloader", "Apply Rule to Feeds:")));
    lower.append(&ScrolledWindow::builder().child(&feed_list).vexpand(true).has_frame(true).build());
    let middle = splitter(settings, FEEDS_SPLITTER, 420, &scrolled, &lower);
    middle.set_orientation(Orientation::Vertical);

    let matches = RowTable::new(None);
    let right = gtk4::Box::new(Orientation::Vertical, 4);
    right.append(&heading(&tr("AutomatedRssDownloader", "Matching RSS Articles")));
    right.append(&matches.widget);
    let halves = splitter(settings, MATCHES_SPLITTER, 520, &middle, &right);
    halves.set_shrink_end_child(true);
    content.append(&splitter(settings, RULES_SPLITTER, 230, &side, &halves));

    let buttons = gtk4::Box::new(Orientation::Horizontal, 6);
    for (title, action) in [
        (tr("AutomatedRssDownloader", "&Import..."), "rules.import"),
        (tr("AutomatedRssDownloader", "&Export..."), "rules.export"),
    ] {
        buttons.append(&Button::builder().label(title).use_underline(true).action_name(action).build());
    }
    buttons.append(&gtk4::Box::builder().hexpand(true).build());
    buttons.append(&Button::builder().label(close()).action_name("window.close").build());
    content.append(&buttons);

    let dialog = Rc::new(RulesDialog {
        window: window.clone(),
        engine,
        warning,
        side,
        list,
        rows: RefCell::default(),
        current: RefCell::default(),
        is_filling: Cell::default(),
        actions: SimpleActionGroup::new(),
        definition,
        priority,
        uses_regex,
        must_contain,
        must_not_contain,
        episodes,
        is_smart,
        ignore_days,
        last_match,
        form,
        feeds,
        feed_list,
        matches,
        listening: RefCell::default(),
    });
    window.insert_action_group("rules", Some(&dialog.actions));
    dialog.connect();
    dialog.load(None);
    dialog.refresh();
    dialog.selection_changed();
    dialog.listen();
    let weak = Rc::downgrade(&dialog);
    // Also comes if the main window takes this one with it.
    window.connect_unmap(move |_| {
        weak.upgrade().inspect(|dialog| dialog.save());
    });
    // Keeps the state alive until the window goes.
    let state = RefCell::new(Some(dialog));
    window.connect_destroy(move |_| drop(state.take()));
    window.present();
}

impl Drop for RulesDialog {
    fn drop(&mut self) {
        if let Some(listening) = self.listening.take() {
            listening.abort();
        }
    }
}

impl RulesDialog {
    fn connect(self: &Rc<Self>) {
        let on = |name: &str, run: fn(&Rc<Self>)| {
            let (action, weak) = (SimpleAction::new(name, None), Rc::downgrade(self));
            action.connect_activate(move |_, _| {
                weak.upgrade().as_ref().inspect(|dialog| run(dialog));
            });
            self.actions.add_action(&action);
        };
        on("new", Self::add);
        on("rename", Self::rename);
        on("clone", Self::clone_rule);
        on("delete", Self::confirm_deletion);
        on("forget", Self::confirm_forgetting);
        on("import", Self::import);
        on("export", Self::export);

        let keys = [("F2", "rules.rename"), ("Delete", "rules.delete")];
        self.list.add_controller(shortcuts(&keys, ShortcutScope::Local));
        let weak = Rc::downgrade(self);
        self.list.connect_row_activated(move |_, _| {
            weak.upgrade().as_ref().inspect(|dialog| dialog.rename());
        });
        let weak = Rc::downgrade(self);
        self.list.connect_selected_rows_changed(move |_| {
            weak.upgrade().filter(|dialog| !dialog.is_filling.get()).inspect(|dialog| dialog.selection_changed());
        });
        let click = GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
        let weak = Rc::downgrade(self);
        click.connect_pressed(move |_, _, x, y| {
            let Some(dialog) = weak.upgrade() else { return };
            select_in_list(&dialog.list, y);
            pop_up(&rule_menu(dialog.selected().len()), &dialog.side, &dialog.list, x, y);
        });
        self.list.add_controller(click);

        for field in [&self.must_contain, &self.must_not_contain, &self.episodes] {
            let weak = Rc::downgrade(self);
            field.entry.connect_changed(move |_| {
                weak.upgrade().inspect(|dialog| dialog.definition_changed());
            });
        }
        for field in [&self.uses_regex, &self.is_smart] {
            let weak = Rc::downgrade(self);
            field.connect_toggled(move |_| {
                weak.upgrade().inspect(|dialog| dialog.definition_changed());
            });
        }
        let weak = Rc::downgrade(self);
        self.ignore_days.connect_value_changed(move |_| {
            weak.upgrade().inspect(|dialog| dialog.definition_changed());
        });
        for (index, (_, check)) in self.feeds.iter().enumerate() {
            let weak = Rc::downgrade(self);
            check.connect_toggled(move |_| {
                weak.upgrade().filter(|dialog| !dialog.is_filling.get()).inspect(|dialog| dialog.feed_toggled(index));
            });
        }
    }

    /// Rules can also change through the Web API, and by downloading.
    fn listen(self: &Rc<Self>) {
        let (weak, mut changes) = (Rc::downgrade(self), self.engine.rss.subscribe());
        let listening = glib::spawn_future_local(async move {
            while changes.changed().await.is_ok() {
                changes.borrow_and_update();
                let Some(dialog) = weak.upgrade() else { return };
                dialog.refresh();
            }
        });
        self.listening.replace(Some(listening));
    }

    fn rules(&self) -> Vec<Rule> {
        let mut rules = self.engine.rss.rule_list();
        rules.sort_by_cached_key(|rule| CollationKey::from(rule.name.as_str()));
        rules
    }

    fn refresh(self: &Rc<Self>) {
        self.warning.set_visible(!self.engine.rss.view().downloads);
        let rules = self.rules();
        let is_same = self.rows.borrow().iter().map(|row| &row.name).eq(rules.iter().map(|rule| &rule.name));
        if !is_same {
            return self.rebuild(&rules, &self.selected());
        }
        let current = self.current_name();
        let was_filling = self.is_filling.replace(true);
        for (row, rule) in self.rows.borrow().iter().zip(&rules) {
            if current.as_ref() != Some(&row.name) {
                row.check.set_active(rule.is_enabled);
            }
        }
        self.is_filling.set(was_filling);
    }

    fn rebuild(self: &Rc<Self>, rules: &[Rule], selected: &[String]) {
        let was_filling = self.is_filling.replace(true);
        self.list.remove_all();
        self.rows.borrow_mut().clear();
        for rule in rules {
            let is_enabled = match &*self.current.borrow() {
                Some(current) if current.name == rule.name => current.is_enabled,
                _ => rule.is_enabled,
            };
            let check = CheckButton::builder().active(is_enabled).build();
            let (weak, name) = (Rc::downgrade(self), rule.name.clone());
            check.connect_toggled(move |check| {
                let dialog = weak.upgrade().filter(|dialog| !dialog.is_filling.get());
                dialog.inspect(|dialog| dialog.rule_toggled(&name, check.is_active()));
            });
            let line = row(&[check.upcast_ref(), Label::new(Some(&rule.name)).upcast_ref()]);
            let row = ListBoxRow::builder().child(&line).build();
            self.list.append(&row);
            if selected.contains(&rule.name) {
                self.list.select_row(Some(&row));
            }
            self.rows.borrow_mut().push(RuleRow { name: rule.name.clone(), check });
        }
        self.is_filling.set(was_filling);
        self.selection_changed();
    }

    fn selected(&self) -> Vec<String> {
        let rows = self.rows.borrow();
        let name = |row: &ListBoxRow| Some(rows.get(usize::try_from(row.index()).ok()?)?.name.clone());
        self.list.selected_rows().iter().filter_map(name).collect()
    }

    fn current_name(&self) -> Option<String> {
        self.current.borrow().as_ref().map(|rule| rule.name.clone())
    }

    fn select_only(&self, name: &str) {
        if self.selected() == [name] {
            return;
        }
        let index = self.rows.borrow().iter().position(|row| row.name == name);
        let row = index.and_then(|index| self.list.row_at_index(i32::try_from(index).ok()?));
        self.list.unselect_all();
        self.list.select_row(row.as_ref());
    }

    fn selection_changed(&self) {
        let names = self.selected();
        let single = if let [name] = &names[..] { Some(name.clone()) } else { None };
        if self.current_name() != single {
            self.save();
            self.load(single.as_deref());
        }
        for (name, is_enabled) in [
            ("rename", single.is_some()),
            ("clone", single.is_some()),
            ("delete", !names.is_empty()),
            ("forget", !names.is_empty()),
        ] {
            let action = self.actions.lookup_action(name).and_downcast::<SimpleAction>();
            action.inspect(|action| action.set_enabled(is_enabled));
        }
        self.show_feeds();
        self.show_matches();
    }

    fn load(&self, name: Option<&str>) {
        let rule = name.and_then(|name| self.engine.rss.rule_list().into_iter().find(|rule| rule.name == name));
        let shown = rule.clone().unwrap_or_else(|| Rule::from_json(&Map::new(), ""));
        let was_filling = self.is_filling.replace(true);
        self.priority.set_value(shown.priority.into());
        self.uses_regex.set_active(shown.uses_regex);
        self.must_contain.entry.set_text(&shown.must_contain);
        self.must_not_contain.entry.set_text(&shown.must_not_contain);
        self.episodes.entry.set_text(&shown.episode_filter);
        self.is_smart.set_active(shown.is_smart);
        self.ignore_days.set_value(shown.ignore_days.into());
        self.form.set(shown.add);
        self.is_filling.set(was_filling);
        self.last_match.set_text(&match &rule {
            None => String::new(),
            Some(rule) => rule.days_since_match().map_or_else(
                || tr("AutomatedRssDownloader", "Last Match: Unknown").into_owned(),
                |days| fill(&tr("AutomatedRssDownloader", "Last Match: %1 days ago"), &[&days.to_string()]),
            ),
        });
        self.definition.set_sensitive(rule.is_some());
        self.current.replace(rule);
        self.show_validity();
    }

    fn read_fields(&self) {
        let add = self.form.get();
        if let Some(rule) = &mut *self.current.borrow_mut() {
            rule.priority = self.priority.value_as_int();
            rule.uses_regex = self.uses_regex.is_active();
            rule.must_contain = self.must_contain.entry.text().into();
            rule.must_not_contain = self.must_not_contain.entry.text().into();
            rule.episode_filter = self.episodes.entry.text().into();
            rule.is_smart = self.is_smart.is_active();
            rule.ignore_days = self.ignore_days.value_as_int();
            rule.add = add;
        }
    }

    fn save(&self) {
        // Takes over numbers that are still being typed.
        self.priority.update();
        self.ignore_days.update();
        self.read_fields();
        if let Some(edited) = &*self.current.borrow() {
            self.engine.with(|rss| rss.edit_rule(&edited.name, |rule| rule.define_as(edited)));
        }
    }

    fn definition_changed(&self) {
        if !self.is_filling.get() {
            self.read_fields();
            self.show_validity();
            self.show_matches();
        }
    }

    fn show_validity(&self) {
        let is_regex = self.uses_regex.is_active();
        let match_all = tr("AutomatedRssDownloader", " will match all articles.");
        let exclude_all = tr("AutomatedRssDownloader", " will exclude all articles.");
        for (field, effect) in [(&self.must_contain, match_all), (&self.must_not_contain, exclude_all)] {
            field.show(problem(&field.entry.text(), is_regex).as_deref());
            field.entry.set_tooltip_markup(Some(&expression_tip(is_regex, &effect)));
        }
        self.episodes.show((!is_episode_filter(&self.episodes.entry.text())).then_some(""));
    }

    fn rule_toggled(&self, name: &str, is_enabled: bool) {
        self.select_only(name);
        if let Some(rule) = &mut *self.current.borrow_mut() {
            rule.is_enabled = is_enabled;
        }
    }

    fn feed_toggled(&self, index: usize) {
        let (url, check) = &self.feeds[index];
        check.set_inconsistent(false);
        let is_wanted = check.is_active();
        let change = |rule: &mut Rule| {
            rule.feeds.retain(|known| known != url);
            if is_wanted {
                rule.feeds.push(url.clone());
            }
        };
        let is_done = self.current.borrow_mut().as_mut().map(change).is_some();
        if !is_done {
            for name in self.selected() {
                self.engine.with(|rss| rss.edit_rule(&name, change));
            }
        }
        self.show_matches();
    }

    /// The current rule as edited, or all that are selected.
    fn shown_rules(&self) -> Vec<Rule> {
        if let Some(rule) = &*self.current.borrow() {
            return vec![rule.clone()];
        }
        let names = self.selected();
        self.engine.rss.rule_list().into_iter().filter(|rule| names.contains(&rule.name)).collect()
    }

    fn show_feeds(&self) {
        let rules = self.shown_rules();
        let was_filling = self.is_filling.replace(true);
        for (url, check) in &self.feeds {
            let count = rules.iter().filter(|rule| rule.feeds.contains(url)).count();
            check.set_active(count > 0 && count == rules.len());
            check.set_inconsistent(count > 0 && count < rules.len());
        }
        self.is_filling.set(was_filling);
        self.feed_list.set_visible(!rules.is_empty());
    }

    fn show_matches(&self) {
        let mut found: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (path, titles) in self.shown_rules().iter().flat_map(|rule| self.engine.rss.preview(rule)) {
            found.entry(path).or_default().extend(titles);
        }
        let feed = |(path, titles): (String, BTreeSet<String>)| {
            let mut titles: Vec<_> = titles.into_iter().collect();
            titles.sort_by_cached_key(|title| CollationKey::from(title.as_str()));
            let below = titles.into_iter().map(|title| Match { key: title.clone(), title, is_feed: false });
            let title = path.rsplit('\\').next().unwrap_or_default().to_owned();
            (Match { key: path, title, is_feed: true }, below.collect())
        };
        let mut rows: Vec<(Match, Vec<Match>)> = found.into_iter().map(feed).collect();
        rows.sort_by_cached_key(|(feed, _)| CollationKey::from(feed.title.as_str()));
        self.matches.update(rows);
    }

    fn has_rule(&self, name: &str) -> bool {
        self.engine.rss.rule_list().iter().any(|rule| rule.name == name)
    }

    fn add(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let (title, label) = (
            tr("AutomatedRssDownloader", "New rule name"),
            tr("AutomatedRssDownloader", "Please type the name of the new download rule."),
        );
        ask_for_text(&self.window, (&title, &label), "", 0, move |window, name| {
            let Some(dialog) = weak.upgrade().filter(|_| !name.is_empty()) else { return true };
            if dialog.has_rule(name) {
                warn_of_taken_name(window);
                return false;
            }
            dialog.engine.with(|rss| rss.set_rule(name, &Map::new()));
            dialog.refresh();
            dialog.select_only(name);
            true
        });
    }

    /// Asks for a name that is free, starting with that of the current rule. `run` gets both.
    fn ask_for_name(self: &Rc<Self>, texts: (&str, &str), run: fn(&Rc<Self>, &str, &str)) {
        let Some(old) = self.current_name() else { return };
        let (weak, asked) = (Rc::downgrade(self), old.clone());
        ask_for_text(&self.window, texts, &asked, -1, move |window, name| {
            let name = name.trim();
            let Some(dialog) = weak.upgrade().filter(|_| !name.is_empty()) else { return true };
            if dialog.has_rule(name) {
                warn_of_taken_name(window);
                return false;
            }
            run(&dialog, &old, name);
            true
        });
    }

    fn rename(self: &Rc<Self>) {
        self.ask_for_name(
            (
                &tr("AutomatedRssDownloader", "Rule renaming"),
                &tr("AutomatedRssDownloader", "Please type the new rule name"),
            ),
            |dialog, old, new| {
                dialog.engine.with(|rss| rss.rename_rule(old, new));
                if let Some(rule) = dialog.current.borrow_mut().as_mut().filter(|rule| rule.name == old) {
                    new.clone_into(&mut rule.name);
                }
                dialog.rebuild(&dialog.rules(), &[new.to_owned()]);
            },
        );
    }

    fn clone_rule(self: &Rc<Self>) {
        let (title, label) = (
            tr("AutomatedRssDownloader", "Rule cloning"),
            tr("AutomatedRssDownloader", "Please type the name for the clone of the download rule."),
        );
        self.ask_for_name((&title, &label), |dialog, old, new| {
            // The copy gets what the user has changed so far.
            dialog.save();
            dialog.engine.with(|rss| rss.clone_rule(old, new));
            dialog.refresh();
            dialog.select_only(new);
        });
    }

    fn ask(self: &Rc<Self>, title: &str, question: &str, run: impl Fn(&Rc<Self>) + 'static) {
        let alert = AlertDialog::builder().message(title).detail(question).buttons([&*no(), &*yes()]);
        let alert = alert.cancel_button(0).default_button(0).modal(true).build();
        let weak = Rc::downgrade(self);
        alert.choose(Some(&self.window), None::<&Cancellable>, move |answer| {
            weak.upgrade().filter(|_| answer == Ok(1)).as_ref().inspect(|dialog| run(dialog));
        });
    }

    fn confirm_deletion(self: &Rc<Self>) {
        let names = self.selected();
        let question = match &names[..] {
            [] => return,
            [name] => fill(
                &tr("AutomatedRssDownloader", "Are you sure you want to remove the download rule named '%1'?"),
                &[name],
            ),
            _ => tr("AutomatedRssDownloader", "Are you sure you want to remove the selected download rules?")
                .into_owned(),
        };
        self.ask(&tr("AutomatedRssDownloader", "Rule deletion confirmation"), &question, move |dialog| {
            dialog.engine.with(|rss| names.iter().for_each(|name| rss.remove_rule(name)));
            dialog.refresh();
        });
    }

    fn confirm_forgetting(self: &Rc<Self>) {
        let names = self.selected();
        let question = &tr(
            "AutomatedRssDownloader",
            "Are you sure you want to clear the list of downloaded episodes for the selected rule?",
        );
        self.ask(&tr("AutomatedRssDownloader", "Clear downloaded episodes"), question, move |dialog| {
            dialog.engine.with(|rss| names.iter().for_each(|name| rss.forget_episodes(name)));
            // The current rule still knows them.
            dialog.save();
            dialog.load(dialog.current_name().as_deref());
            dialog.show_matches();
        });
    }

    fn export(self: &Rc<Self>) {
        if self.engine.rss.rule_list().is_empty() {
            return warn(
                &self.window,
                &tr("AutomatedRssDownloader", "Invalid action"),
                &tr("AutomatedRssDownloader", "The list is empty, there is nothing to export."),
            );
        }
        let (chooser, dialog) = (file_chooser(&tr("AutomatedRssDownloader", "Export RSS rules")), Rc::clone(self));
        chooser.set_initial_name(Some("rules.json"));
        glib::spawn_future_local(async move {
            // An error means that the user chose nothing.
            let Ok(file) = chooser.save_future(Some(&dialog.window)).await else { return };
            let Some(mut path) = file.path() else { return };
            let is_old_format = has_old_format(&path);
            if !is_old_format && path.extension().is_none_or(|extension| extension != "json") {
                path.as_mut_os_string().push(".json");
            }
            if let Err(error) = fs::write(&path, dialog.engine.rss.export_rules(is_old_format)) {
                let text = fill(
                    &tr("AutomatedRssDownloader", "Failed to create the destination file. Reason: %1"),
                    &[&error.to_string()],
                );
                warn(&dialog.window, &tr("AutomatedRssDownloader", "I/O Error"), &text);
            }
        });
    }

    fn import(self: &Rc<Self>) {
        let (chooser, dialog) = (file_chooser(&tr("AutomatedRssDownloader", "Import RSS rules")), Rc::clone(self));
        glib::spawn_future_local(async move {
            // An error means that the user chose nothing.
            let Ok(file) = chooser.open_future(Some(&dialog.window)).await else { return };
            let Some(path) = file.path() else { return };
            let data = match read(&path) {
                Ok(data) => data,
                Err(error) => {
                    return warn(
                        &dialog.window,
                        &tr("AutomatedRssDownloader", "Import error"),
                        &fill(&tr("AutomatedRssDownloader", "Failed to read the file. %1"), &[&error.to_string()]),
                    );
                }
            };
            // Else the current rule would replace a new one of the same name later.
            dialog.list.unselect_all();
            let imported = dialog.engine.with(|rss| rss.import_rules_file(&data, has_old_format(&path)));
            if let Err(error) = imported {
                let text = fill(
                    &tr("AutomatedRssDownloader", "Failed to import the selected rules file. Reason: %1"),
                    &[&error.to_string()],
                );
                warn(&dialog.window, &tr("AutomatedRssDownloader", "Import error"), &text);
            }
            dialog.refresh();
        });
    }
}

fn read(path: &Path) -> io::Result<Vec<u8>> {
    let size = fs::metadata(path)?.len();
    if size > LARGEST_FILE {
        let text = tr("Utils::IO", "File size exceeds limit. File: \"%1\". File size: %2. Size limit: %3");
        let text = fill(&text, &[&path.to_string_lossy(), &size.to_string(), &LARGEST_FILE.to_string()]);
        return Err(io::Error::other(text));
    }
    fs::read(path)
}

/// GTK does not tell which filter the user chose, so the name decides.
fn has_old_format(path: &Path) -> bool {
    path.extension().is_some_and(|extension| extension == OLD_EXTENSION)
}

fn file_chooser(title: &str) -> FileDialog {
    let filter = |name: &str, extension: &str| {
        let filter = FileFilter::new();
        filter.set_name(Some(&format!("{name} (*.{extension})")));
        filter.add_suffix(extension);
        filter
    };
    let filters = ListStore::from_iter([
        filter(&tr("AutomatedRssDownloader", "Rules"), "json"),
        filter(&tr("AutomatedRssDownloader", "Rules (legacy)"), OLD_EXTENSION),
    ]);
    let chooser = FileDialog::builder().title(title).filters(&filters).build();
    chooser.set_initial_folder(Some(&File::for_path(glib::home_dir())));
    chooser
}

/// Ported from `AutomatedRssDownloader::displayRulesListMenu`.
fn rule_menu(selected: usize) -> Menu {
    let add = (tr("AutomatedRssDownloader", "Add new rule..."), "rules.new", "list-add");
    let forget = (tr("AutomatedRssDownloader", "Clear downloaded episodes..."), "rules.forget", "edit-clear");
    let sections = match selected {
        0 => vec![vec![add]],
        1 => vec![
            vec![add, (tr("AutomatedRssDownloader", "Delete rule"), "rules.delete", "edit-clear")],
            vec![(tr("AutomatedRssDownloader", "Rename rule..."), "rules.rename", "edit-rename")],
            vec![(tr("AutomatedRssDownloader", "Clone rule..."), "rules.clone", "edit-copy")],
            vec![forget],
        ],
        _ => vec![
            vec![add, (tr("AutomatedRssDownloader", "Delete selected rules"), "rules.delete", "edit-clear")],
            vec![forget],
        ],
    };
    let menu = Menu::new();
    for entries in sections {
        menu.append_section(None, &section(&entries));
    }
    menu
}

/// Why an expression is not valid. Only for a regular expression there is a text.
fn problem(text: &str, is_regex: bool) -> Option<String> {
    let compile = |pattern: &str| RegexBuilder::new().caseless(true).utf(true).build(pattern).err();
    if !is_regex {
        let is_bad = text.split('|').any(|words| compile(&wildcard_to_regex(words)).is_some());
        return is_bad.then(String::new);
    }
    let error = compile(text)?;
    let (offset, message) = (error.offset().unwrap_or(0), error.to_string());
    let reason = message.split_once(&format!("at offset {offset}: ")).map_or(message.as_str(), |(_, reason)| reason);
    // Counted as Qt does.
    let position = text.get(..offset).map_or(offset, |start| start.encode_utf16().count());
    Some(fill(&tr("AutomatedRssDownloader", "Position %1: %2"), &[&position.to_string(), reason]))
}

fn is_episode_filter(text: &str) -> bool {
    static FORM: LazyLock<Regex> = LazyLock::new(|| {
        let form = RegexBuilder::new().caseless(true).build(r"^\d{1,4}x(\d{1,4}(-(\d{1,4})?)?;)+");
        form.expect("the pattern is valid")
    });
    text.is_empty() || FORM.is_match(text.as_bytes()).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::{is_episode_filter, markup, problem};

    #[test]
    fn damaged_markup_becomes_plain_text() {
        for (text, expected) in [
            ("a <b>1x25;</b> b", "a <b>1x25;</b> b"),
            ("a <b>1x25;<b> b", "a 1x25; b"),
            ("a <b>1x25;</ B> b", "a 1x25; b"),
            ("a & b", "a &amp; b"),
        ] {
            assert_eq!(markup(text), expected);
        }
    }

    #[test]
    fn expressions_that_are_not_valid() {
        for (text, is_regex) in [("", true), ("", false), ("a|b", true), ("(", false), ("a* b?|", false)] {
            assert_eq!(problem(text, is_regex), None, "{text}");
        }
        let text = problem("\u{e9}(", true).unwrap();
        assert!(text.starts_with("Position 2: missing"), "{text}");
        assert_eq!(problem("a|[", false).as_deref(), Some(""));
    }

    #[test]
    fn episode_filters() {
        for text in ["", "1x2;", "01x2;8-15;30-;", "1X2;"] {
            assert!(is_episode_filter(text), "{text}");
        }
        for text in ["1x2", "x2;", "1x;", "12345x1;", "a"] {
            assert!(!is_episode_filter(text), "{text}");
        }
    }
}
