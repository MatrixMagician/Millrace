//! The RSS reader. Ported from upstream's `rsswidget.cpp` and `articlelistwidget.cpp`.

use std::borrow::Cow;
use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk4::gio::{Cancellable, Menu, SimpleAction, SimpleActionGroup};
use gtk4::glib;
use gtk4::prelude::*;
use gtk4::{
    AlertDialog, Button, Entry, GestureClick, Label, Orientation, Paned, ShortcutScope, UriLauncher, Widget, Window,
    gdk,
};
use mr_config::SettingsStore;
use mr_core::LogKind;
use mr_net::{Downloader, Url};
use mr_rss::{ArticleView, ItemView, RssView, join_path};

use crate::article_pane::ArticlePane;
use crate::context_menu::{opens, pop_up, select_in_list};
use crate::dialogs::ask_for_text;
use crate::feed_dialog::ask_for_feed;
use crate::feed_list::{FeedList, Key};
use crate::icons::{self, titled};
use crate::main_window::{Command, shortcuts};
use crate::menus::{append, section};
use crate::row_table::{Row, RowTable};
use crate::rss_engine::RssEngine;
use crate::texts::{fill, tr, without_tags};
use crate::trackers_tab::warn;

const SIDE_SPLITTER: &str = "GUI/Layout/RssSideSplitter";
const MAIN_SPLITTER: &str = "GUI/Layout/RssMainSplitter";
/// The least time between two updates.
const PAUSE: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug)]
enum Column {
    Icon,
    Title,
}

#[derive(PartialEq)]
struct ArticleRow(ArticleView);

fn key_of(article: &ArticleView) -> String {
    format!("{}/{}", article.feed_uid, article.id)
}

impl Row for ArticleRow {
    type Column = Column;
    const COLUMNS: &'static [Column] = &[Column::Icon, Column::Title];

    fn title(_column: Column) -> Cow<'static, str> {
        "".into()
    }

    fn has_icons(column: Column) -> bool {
        matches!(column, Column::Icon)
    }

    fn key(&self) -> String {
        key_of(&self.0)
    }

    fn text(&self, _column: Column, _is_open: bool) -> String {
        self.0.title.clone()
    }

    fn tooltip(&self, _column: Column) -> String {
        String::new()
    }

    fn icon(&self, _column: Column) -> Option<String> {
        Some(icons::name(if self.0.is_read { "rss_read_article" } else { "rss_unread_article" }))
    }

    /// The list has no headers to sort by.
    fn compare(&self, _other: &Self, _column: Column) -> Ordering {
        Ordering::Equal
    }

    fn class(&self) -> Option<&'static str> {
        Some(if self.0.is_read { "read-article" } else { "unread-article" })
    }
}

pub struct RssTab {
    pub widget: gtk4::Box,
    engine: RssEngine,
    send: Rc<dyn Fn(Command)>,
    on_unread: Box<dyn Fn(usize)>,
    warning: Label,
    filter: Entry,
    feeds: Rc<FeedList>,
    articles: RowTable<ArticleRow>,
    pane: Rc<ArticlePane>,
    view: RefCell<Arc<RssView>>,
    /// The articles in the list. In the list of unread ones, those that were read since then stay.
    listed: RefCell<HashSet<String>>,
    selected: RefCell<Vec<String>>,
    /// The article that shows.
    current: RefCell<Option<ArticleView>>,
    listening: RefCell<Option<glib::JoinHandle<()>>>,
}

impl RssTab {
    /// `on_unread` gets the number of unread articles.
    pub fn new(
        settings: &Arc<SettingsStore>,
        engine: RssEngine,
        send: Rc<dyn Fn(Command)>,
        on_unread: impl Fn(usize) + 'static,
    ) -> Rc<Self> {
        // Upstream's text has the look of the link in it.
        let disabled = tr(
            "RSSWidget",
            "<html><head/><body><p><a href=\"#\"><span style=\" text-decoration: none; color:#ff0000;\">Fetching of RSS feeds is disabled now! You can enable it in application settings.</span></a></p></body></html>",
        );
        let disabled = format!("<a href=\"options\">{}</a>", glib::markup_escape_text(&without_tags(&disabled)));
        let warning =
            Label::builder().label(disabled).use_markup(true).css_classes(["error"]).wrap(true).visible(false).build();
        opens(&warning, "win.rss-options");
        let filter = Entry::builder().placeholder_text(tr("RSSWidget", "Filter feed items...")).width_chars(24).build();
        let line = gtk4::Box::new(Orientation::Horizontal, 6);
        let button = |icon, title: Cow<str>, action: &str| {
            Button::builder().child(&titled(icon, &title).0).action_name(action).build()
        };
        line.append(&button("list-add", tr("RSSWidget", "New subscription"), "feeds.new-feed"));
        line.append(&button("task-complete", tr("RSSWidget", "Mark items read"), "feeds.mark-read"));
        let update = button("view-refresh", tr("RSSWidget", "Update all"), "feeds.update-all");
        update.set_tooltip_text(Some(&tr("RSSWidget", "Refresh RSS streams")));
        line.append(&update);
        line.append(&gtk4::Box::builder().hexpand(true).build());
        line.append(&button("downloading", tr("RSSWidget", "RSS Downloader..."), "win.rss-rules"));
        line.append(&filter);

        let tab = Rc::new_cyclic(|weak: &std::rc::Weak<Self>| {
            let (current, moved, clicked) = (weak.clone(), weak.clone(), weak.clone());
            let feeds = FeedList::new(
                Arc::clone(settings),
                move || {
                    current.upgrade().inspect(|tab| tab.scope_changed());
                },
                move |paths, folder| {
                    moved.upgrade().inspect(|tab| tab.move_items(&paths, &folder));
                },
            );
            let (rss, images) = (engine.rss.clone(), engine.clone());
            let pane = ArticlePane::new(
                move |article| rss.description(&article.path, &article.id),
                move |url| images.image(url),
                move |link| {
                    clicked.upgrade().inspect(|tab| tab.open_link(link));
                },
            );
            let articles = RowTable::new(None);
            let main = splitter(settings, MAIN_SPLITTER, 420, &articles.widget, &pane.widget);
            let right = gtk4::Box::new(Orientation::Vertical, 4);
            let hint = format!("<b>{}</b>", tr("RSSWidget", "Torrents: (double-click to download)"));
            right.append(&Label::builder().label(hint).use_markup(true).xalign(0.0).build());
            right.append(&main);
            let widget = gtk4::Box::builder().orientation(Orientation::Vertical).spacing(6).margin_top(6).build();
            widget.append(&warning);
            widget.append(&line);
            widget.append(&splitter(settings, SIDE_SPLITTER, 240, &feeds.widget, &right));
            Self {
                widget,
                engine,
                send,
                on_unread: Box::new(on_unread),
                warning,
                filter,
                feeds,
                articles,
                pane,
                view: RefCell::default(),
                listed: RefCell::default(),
                selected: RefCell::default(),
                current: RefCell::default(),
                listening: RefCell::default(),
            }
        });
        tab.connect();
        tab.listen();
        tab
    }

    fn connect(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.filter.connect_changed(move |_| {
            weak.upgrade().inspect(|tab| tab.scope_changed());
        });
        let actions = SimpleActionGroup::new();
        let on = |name: &str, run: fn(&Rc<Self>)| {
            let (action, weak) = (SimpleAction::new(name, None), Rc::downgrade(self));
            action.connect_activate(move |_, _| {
                weak.upgrade().as_ref().inspect(|tab| run(tab));
            });
            actions.add_action(&action);
        };
        on("new-feed", Self::add_feed);
        on("new-folder", Self::add_folder);
        on("mark-read", |tab| {
            tab.for_selected(|rss, path| {
                rss.mark_as_read(path, None);
            });
        });
        on("update", |tab| tab.for_selected(mr_rss::Rss::refresh_item));
        on("update-all", |tab| tab.engine.with(|rss| rss.refresh_item("")));
        on("rename", Self::rename);
        on("edit", Self::edit_feed);
        on("delete", Self::confirm_deletion);
        on("copy-url", |tab| {
            let view = tab.view.borrow();
            let feeds = tab.paths().into_iter().filter_map(|path| view.item(&path)?.feed.as_ref());
            tab.widget.clipboard().set_text(&feeds.map(|feed| feed.url.as_str()).collect::<Vec<_>>().join("\n"));
        });
        self.widget.insert_action_group("feeds", Some(&actions));

        let list = &self.feeds.list;
        list.add_controller(shortcuts(&[("F2", "feeds.rename"), ("Delete", "feeds.delete")], ShortcutScope::Local));
        let weak = Rc::downgrade(self);
        list.connect_row_activated(move |_, _| {
            weak.upgrade().inspect(Self::rename);
        });
        let click = GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
        let weak = Rc::downgrade(self);
        click.connect_pressed(move |_, _, x, y| {
            let Some(tab) = weak.upgrade() else { return };
            select_in_list(&tab.feeds.list, y);
            let menu = feed_menu(&tab.feeds.selected(), &tab.view.borrow());
            pop_up(&menu, &tab.feeds.widget, &tab.feeds.list, x, y);
        });
        list.add_controller(click);

        let on = |name: &str, run: fn(&Self)| {
            let weak = Rc::downgrade(self);
            self.articles.on(name, move || {
                weak.upgrade().inspect(|tab| run(tab));
            });
        };
        on("download", Self::download);
        on("open-url", Self::open_urls);
        let weak = Rc::downgrade(self);
        self.articles.on_activate(move || {
            weak.upgrade().inspect(|tab| tab.download());
        });
        let weak = Rc::downgrade(self);
        self.articles.on_select(move || {
            weak.upgrade().inspect(|tab| tab.article_selected());
        });
        let weak = Rc::downgrade(self);
        self.articles.set_menu(move || {
            let articles = weak.upgrade().map(|tab| tab.selected_articles()).unwrap_or_default();
            let menu = Menu::new();
            if articles.iter().any(|article| !article.torrent_url.is_empty()) {
                append(&menu, &tr("RSSWidget", "Download torrent"), "table.download", "downloading");
            }
            if articles.iter().any(|article| !article.link.is_empty()) {
                append(&menu, &tr("RSSWidget", "Open news URL"), "table.open-url", "application-url");
            }
            menu
        });
    }

    fn listen(self: &Rc<Self>) {
        let (weak, rss) = (Rc::downgrade(self), self.engine.rss.clone());
        let mut changes = rss.subscribe();
        let listening = glib::spawn_future_local(async move {
            loop {
                changes.borrow_and_update();
                let Some(tab) = weak.upgrade() else { return };
                tab.update();
                drop(tab);
                glib::timeout_future(PAUSE).await;
                if changes.changed().await.is_err() {
                    return;
                }
            }
        });
        self.listening.replace(Some(listening));
    }

    fn window(&self) -> Option<Window> {
        self.widget.root().and_downcast()
    }

    fn update(&self) {
        let view = Arc::new(self.engine.rss.view());
        self.view.replace(Arc::clone(&view));
        self.warning.set_visible(!view.refreshes);
        (self.on_unread)(view.unread());
        self.feeds.update(view);
        self.fill();
    }

    /// Another feed or another filter, so the list starts anew.
    fn scope_changed(&self) {
        self.leave_article();
        self.view.replace(Arc::new(self.engine.rss.view()));
        self.listed.borrow_mut().clear();
        self.selected.borrow_mut().clear();
        self.articles.clear();
        self.fill();
    }

    fn fill(&self) {
        let (view, key) = (Arc::clone(&self.view.borrow()), self.feeds.current());
        let filter = self.filter.text().to_lowercase();
        let path = match &key {
            Some(Key::Item(path)) => path.as_str(),
            _ => "",
        };
        let is_unread_only = key == Some(Key::Unread);
        let shown: Vec<_> = {
            let listed = self.listed.borrow();
            let shows = |article: &&ArticleView| {
                (!is_unread_only || !article.is_read || listed.contains(&key_of(article)))
                    && article.title.to_lowercase().contains(&filter)
            };
            let articles = if key.is_some() { view.articles(path) } else { Vec::new() };
            articles.into_iter().filter(shows).cloned().collect()
        };
        self.listed.replace(shown.iter().map(key_of).collect());
        let current = self.current.borrow().as_ref().map(key_of);
        let current = current.and_then(|current| shown.iter().find(|article| key_of(article) == current).cloned());
        self.articles.update(shown.into_iter().map(|article| (ArticleRow(article), Vec::new())).collect());
        self.current.replace(current);
        self.show_article();
    }

    fn show_article(&self) {
        let is_of_many = !matches!(self.feeds.current(), Some(Key::Item(_)));
        self.pane.show(self.current.borrow().as_ref(), is_of_many);
    }

    /// An article counts as read once the user goes on to another one.
    fn leave_article(&self) {
        if let Some(article) = self.current.take() {
            self.mark_as_read(&article);
        }
    }

    fn mark_as_read(&self, article: &ArticleView) {
        self.engine.with(|rss| rss.mark_as_read(&article.path, Some(&article.id)));
    }

    fn selected_articles(&self) -> Vec<ArticleView> {
        self.articles.selected(|row| Some(row.0.clone()))
    }

    fn article_selected(&self) {
        let articles = self.selected_articles();
        let before = self.selected.replace(articles.iter().map(key_of).collect());
        let current = self.current.borrow().as_ref().map(key_of);
        let new = articles.iter().find(|article| !before.contains(&key_of(article)));
        let keeps_current = articles.is_empty() || articles.iter().any(|article| Some(key_of(article)) == current);
        let Some(next) = new.or(articles.first().filter(|_| !keeps_current)).cloned() else { return };
        if Some(key_of(&next)) != current {
            self.leave_article();
            self.current.replace(Some(next));
            self.show_article();
        }
    }

    fn download(&self) {
        let mut bad = Vec::new();
        for article in self.selected_articles() {
            self.mark_as_read(&article);
            let (title, url) = (&article.title, &article.torrent_url);
            if article.has_supported_url() {
                (self.send)(Command::Add(vec![url.clone()]));
                continue;
            }
            self.engine.log.add(LogKind::Warning, format!(
                "Blocked adding torrent from RSS article. Unsupported torrent URL. Only HTTP(S) URLs, magnet URIs and info hashes are supported. Article: \"{title}\". URL: \"{url}\"."
            ));
            bad.push(article.title);
        }
        self.warn_of(&bad, &tr("RSSWidget", "Blocked adding torrent from RSS article. The following article has an unsupported torrent URL and it may be malicious behaviour:\n%1"));
    }

    fn open_urls(&self) {
        let (mut without, mut local) = (Vec::new(), Vec::new());
        for article in self.selected_articles() {
            self.mark_as_read(&article);
            let (title, link) = (&article.title, &article.link);
            match Url::parse(link) {
                None => without.push(article.title),
                Some(url) if url.scheme() == "file" => {
                    self.engine.log.add(LogKind::Warning, format!(
                        "Blocked opening RSS article URL. URL pointing to local file might be malicious behaviour. Article: \"{title}\". URL: \"{link}\"."
                    ));
                    local.push(article.title);
                }
                Some(url) => self.launch(&url.to_string()),
            }
        }
        if local.is_empty() {
            self.warn_of(&without, &tr("RSSWidget", "The following article has no news URL provided:\n%1"));
        } else {
            self.warn_of(&local, &tr("RSSWidget", "Blocked opening RSS article URL. The following article URL is pointing to local file and it may be malicious behaviour:\n%1"));
        }
    }

    fn warn_of(&self, titles: &[String], problem: &str) {
        let [first, more @ ..] = titles else { return };
        let mut text = fill(problem, &[first]);
        if !more.is_empty() {
            text += "\n";
            let rest = tr("RSSWidget", "There are %1 more articles with the same issue.");
            text += &fill(&rest, &[&more.len().to_string()]);
        }
        self.window().inspect(|window| warn(window, "Millrace", &text));
    }

    fn open_link(&self, link: &str) {
        if is_torrent(link) {
            (self.send)(Command::Add(vec![link.to_owned()]));
        } else {
            self.launch(link);
        }
    }

    /// The desktop tells the user what went wrong, if it can.
    fn launch(&self, link: &str) {
        UriLauncher::new(link).launch(self.window().as_ref(), None::<&Cancellable>, |_| ());
    }

    /// The selected folders and feeds.
    fn paths(&self) -> Vec<String> {
        let path = |key| if let Key::Item(path) = key { Some(path) } else { None };
        self.feeds.selected().into_iter().filter_map(path).collect()
    }

    /// Runs `work` for each selected path, or once for the root.
    fn for_selected(&self, work: impl Fn(&mr_rss::Rss, &str)) {
        let (selected, paths) = (self.feeds.selected(), self.paths());
        let has_all = paths.len() < selected.len();
        let paths = if has_all { vec![String::new()] } else { paths };
        self.engine.with(|rss| paths.iter().for_each(|path| work(rss, path)));
    }

    /// Where a new item goes.
    fn folder(&self) -> String {
        let Some(Key::Item(path)) = self.feeds.selected().into_iter().next() else { return String::new() };
        let view = self.view.borrow();
        let item = view.item(&path);
        item.map(|item| if item.feed.is_some() { item.parent() } else { &item.path }.to_owned()).unwrap_or_default()
    }

    fn select(&self, path: String) {
        self.update();
        self.feeds.select(Key::Item(path));
    }

    fn add_folder(self: &Rc<Self>) {
        let Some(parent) = self.window() else { return };
        let (weak, folder) = (Rc::downgrade(self), self.folder());
        let texts = (tr("RSSWidget", "Please choose a folder name"), tr("RSSWidget", "Folder name:"));
        ask_for_text(&parent, (&texts.0, &texts.1), &tr("RSSWidget", "New folder"), -1, move |window, name| {
            let Some(tab) = weak.upgrade().filter(|_| !name.trim().is_empty()) else { return true };
            let path = join_path(&folder, name.trim());
            let added = tab.engine.with(|rss| rss.add_folder(&path));
            report(window, "Millrace", added.map(|()| tab.select(path)))
        });
    }

    fn add_feed(self: &Rc<Self>) {
        let Some(parent) = self.window() else { return };
        let (weak, folder, clipboard) = (Rc::downgrade(self), self.folder(), parent.clipboard());
        glib::spawn_future_local(async move {
            // The clipboard may hold a picture, or nothing.
            let copied = clipboard.read_text_future().await.ok().flatten();
            let copied = copied.filter(|text| Downloader::supports(text));
            let url = copied.map_or_else(|| "https://".to_owned(), String::from);
            ask_for_feed(&parent, &url, 0, move |window, url, interval| {
                let Some(tab) = weak.upgrade() else { return true };
                let path = join_path(&folder, url);
                let added = tab.engine.with(|rss| rss.add_feed(url, &path, interval));
                report(window, "Millrace", added.map(|()| tab.select(path)))
            });
        });
    }

    fn edit_feed(self: &Rc<Self>) {
        let (Some(parent), [path]) = (self.window(), &self.paths()[..]) else { return };
        let feed = self.view.borrow().item(path).and_then(|item| item.feed.clone());
        let Some(feed) = feed else { return };
        let (weak, path) = (Rc::downgrade(self), path.clone());
        ask_for_feed(&parent, &feed.url, feed.refresh_interval, move |window, url, interval| {
            let Some(tab) = weak.upgrade() else { return true };
            // A new address can also give the feed a new path.
            let changed = tab
                .engine
                .with(|rss| rss.set_feed_refresh_interval(&path, interval).and_then(|()| rss.set_feed_url(&path, url)));
            report(window, "Millrace", changed)
        });
    }

    fn rename(self: &Rc<Self>) {
        let (Some(parent), [path]) = (self.window(), &self.paths()[..]) else { return };
        let Some(item) = self.view.borrow().item(path).cloned() else { return };
        let (weak, name) = (Rc::downgrade(self), item.name().to_owned());
        let texts = (tr("RSSWidget", "Please choose a new name for this RSS feed"), tr("RSSWidget", "New feed name:"));
        ask_for_text(&parent, (&texts.0, &texts.1), &name, -1, move |window, name| {
            let Some(tab) = weak.upgrade() else { return true };
            let moved = tab.move_item(&item.path, &join_path(item.parent(), name));
            report(window, &tr("RSSWidget", "Rename failed"), moved.map(|()| tab.update()))
        });
    }

    fn move_item(&self, from: &str, to: &str) -> Result<(), String> {
        self.engine.with(|rss| rss.move_item(from, to))?;
        self.feeds.follow_move(from, to);
        Ok(())
    }

    /// Moves as many as possible.
    fn move_items(&self, paths: &[String], folder: &str) {
        for path in paths {
            let name = self.view.borrow().item(path).map(|item| item.name().to_owned());
            // The name may be taken in that folder.
            let _ = name.map(|name| self.move_item(path, &join_path(folder, &name)));
        }
        self.update();
        self.feeds.set_open(folder, true);
    }

    fn confirm_deletion(self: &Rc<Self>) {
        let paths = self.paths();
        if paths.is_empty() {
            return;
        }
        let question = AlertDialog::builder()
            .message(tr("RSSWidget", "Deletion confirmation"))
            .detail(tr("RSSWidget", "Are you sure you want to delete the selected RSS feeds?"))
            .buttons([tr("TransferListModel", "No"), tr("TransferListModel", "Yes")].map(Cow::into_owned))
            .cancel_button(0)
            .default_button(0)
            .modal(true)
            .build();
        let weak = Rc::downgrade(self);
        question.choose(self.window().as_ref(), None::<&Cancellable>, move |answer| {
            let Some(tab) = weak.upgrade().filter(|_| answer == Ok(1)) else { return };
            for path in &paths {
                // It may have gone with the folder around it.
                let _ = tab.engine.with(|rss| rss.remove_item(path));
            }
            tab.update();
        });
    }
}

impl Drop for RssTab {
    fn drop(&mut self) {
        if let Some(listening) = self.listening.take() {
            listening.abort();
        }
        self.leave_article();
    }
}

/// Returns whether it worked, and tells the user if not.
fn report(window: &Window, title: &str, result: Result<(), String>) -> bool {
    result.inspect_err(|error| warn(window, title, error)).is_ok()
}

fn is_torrent(link: &str) -> bool {
    let path = link.split(['?', '#']).next().unwrap_or_default();
    link.get(..7).is_some_and(|start| start.eq_ignore_ascii_case("magnet:"))
        || Downloader::supports(link) && path.ends_with(".torrent")
}

pub fn splitter(
    settings: &Arc<SettingsStore>,
    key: &'static str,
    default: i32,
    start: &impl IsA<Widget>,
    end: &impl IsA<Widget>,
) -> Paned {
    let paned = Paned::builder()
        .start_child(start)
        .end_child(end)
        .resize_start_child(false)
        .shrink_start_child(false)
        .shrink_end_child(false)
        .position(settings.get(key, default))
        .vexpand(true)
        .build();
    let settings = Arc::clone(settings);
    paned.connect_position_notify(move |paned| settings.set(key, &paned.position()));
    paned
}

/// Ported from `RSSWidget::displayRSSListMenu`.
fn feed_menu(selected: &[Key], view: &RssView) -> Menu {
    let item = |key: &Key| if let Key::Item(path) = key { view.item(path) } else { None };
    let is_feed = |item: &ItemView| item.feed.is_some();
    let sections: Vec<Vec<(Cow<str>, &str, &str)>> = match selected {
        [] => vec![
            vec![
                (tr("RSSWidget", "New subscription..."), "feeds.new-feed", "list-add"),
                (tr("RSSWidget", "New folder..."), "feeds.new-folder", "folder-new"),
            ],
            vec![(tr("RSSWidget", "Update all feeds"), "feeds.update-all", "view-refresh")],
        ],
        [first, more @ ..] => {
            let first = item(first);
            let is_single = more.is_empty();
            let mut change = Vec::new();
            if let Some(first) = first.filter(|_| is_single) {
                change.push((tr("RSSWidget", "Rename..."), "feeds.rename", "edit-rename"));
                if is_feed(first) {
                    change.push((tr("RSSWidget", "Feed options..."), "feeds.edit", "edit-rename"));
                }
            }
            if first.is_some() || !is_single {
                change.push((tr("RSSWidget", "Delete"), "feeds.delete", "edit-clear"));
            }
            let mut add = Vec::new();
            if first.is_some_and(|first| is_single && !is_feed(first)) {
                add.push((tr("RSSWidget", "New folder..."), "feeds.new-folder", "folder-new"));
            }
            add.push((tr("RSSWidget", "New subscription..."), "feeds.new-feed", "list-add"));
            let copy = first
                .filter(|first| is_feed(first))
                .map(|_| (tr("RSSWidget", "Copy feed URL"), "feeds.copy-url", "edit-copy"));
            let update = vec![
                (tr("RSSWidget", "Update"), "feeds.update", "view-refresh"),
                (tr("RSSWidget", "Mark items read"), "feeds.mark-read", "task-complete"),
            ];
            vec![update, change, add, copy.into_iter().collect()]
        }
    };
    let menu = Menu::new();
    for entries in sections {
        menu.append_section(None, &section(&entries));
    }
    menu
}

#[cfg(test)]
mod tests {
    use mr_rss::FeedView;

    use super::*;

    #[test]
    fn links_to_torrents() {
        for link in ["http://a/b.torrent", "https://a/b.torrent?key=1", "MAGNET:?xt=urn:btih:1"] {
            assert!(is_torrent(link), "{link}");
        }
        for link in ["http://a/b", "http://a/?b.torrent", "ftp://a/b.torrent", "file:///b.torrent", "é"] {
            assert!(!is_torrent(link), "{link}");
        }
    }

    #[test]
    fn menus_fit_the_selection() {
        let feed = FeedView {
            uid: String::new(),
            url: String::new(),
            title: String::new(),
            refresh_interval: 0,
            is_loading: false,
            has_error: false,
            icon: "".into(),
            articles: Vec::new(),
        };
        let item = |path: &str, feed| ItemView { path: path.to_owned(), unread: 0, feed };
        let view = RssView { items: vec![item("folder", None), item("feed", Some(feed))], ..RssView::default() };
        let titles =
            |selected: &[Key]| {
                let menu = feed_menu(selected, &view);
                let mut titles = Vec::new();
                for section in 0..menu.n_items() {
                    let entries = menu.item_link(section, "section").unwrap();
                    titles.extend((0..entries.n_items()).map(|entry| {
                        entries.item_attribute_value(entry, "label", None).unwrap().get::<String>().unwrap()
                    }));
                }
                titles.join(", ")
            };
        let [folder, feed] = ["folder", "feed"].map(|path| Key::Item(path.to_owned()));
        assert_eq!(titles(&[]), "New subscription..., New folder..., Update all feeds");
        assert_eq!(titles(&[Key::All]), "Update, Mark items read, New subscription...");
        assert_eq!(
            titles(std::slice::from_ref(&folder)),
            "Update, Mark items read, Rename..., Delete, New folder..., New subscription..."
        );
        assert_eq!(
            titles(std::slice::from_ref(&feed)),
            "Update, Mark items read, Rename..., Feed options..., Delete, New subscription..., Copy feed URL"
        );
        assert_eq!(titles(&[feed, folder]), "Update, Mark items read, Delete, New subscription..., Copy feed URL");
    }
}
