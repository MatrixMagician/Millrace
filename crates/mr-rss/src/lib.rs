//! RSS feeds and the rules that download from them. Ported from upstream's `src/base/rss`.
//!
//! One lock guards the state. Downloads, reading a feed and writing files happen outside of it.

mod article;
mod date;
mod entities;
mod feed;
mod load;
mod parser;
mod rule;
mod state;
mod storage;
#[cfg(test)]
mod tests;
mod uid;
mod view;
mod xml;

use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use mr_config::{NestedHash, Profile, SettingsStore, Utf8PathBuf};
use mr_core::{AddOutcome, CoreHandle, Log, LogKind, parse_magnet, pretty_json};
use mr_net::{Downloaded, Downloader};
use serde_json::{Map, Value};
use tokio::sync::{Notify, watch};
use tokio::task::{AbortHandle, spawn_blocking};
use tokio::time::{Instant, sleep, sleep_until};

use crate::article::key;
use crate::date::Date;
use crate::feed::Feed;
use crate::parser::{Channel, Parsed};
use crate::state::{Config, Item, Order, State};
use crate::storage::{Content, Storage};
use crate::uid::Uid;

pub use entities::resolve as html_entity;
pub use rule::Rule;
pub use state::{EPISODE_FILTERS, join as join_path};
pub use view::{ArticleView, FeedView, ItemView, RssView};

const SAVE_DELAY: Duration = Duration::from_secs(5);

/// The feeds and the rules, and the only owner of their files. Cheap to clone.
///
/// The errors are texts for the user.
#[derive(Clone)]
pub struct Rss(Arc<Shared>);

struct Shared {
    state: Mutex<State>,
    storage: Storage,
    settings: Arc<SettingsStore>,
    core: CoreHandle,
    downloader: Downloader,
    log: Arc<Log>,
    config_folder: Utf8PathBuf,
    articles_folder: Utf8PathBuf,
    /// The time of the next refresh may have changed.
    reschedule: Notify,
    /// There are articles for the rules.
    has_jobs: Notify,
    changes: watch::Sender<()>,
    tasks: Mutex<Vec<AbortHandle>>,
}

impl Rss {
    /// Reads the profile and begins to refresh the feeds. Rules wait until the saved torrents are back.
    pub async fn start(
        core: CoreHandle,
        profile: &Profile,
        settings: Arc<SettingsStore>,
        downloader: Downloader,
        log: Arc<Log>,
    ) -> io::Result<Self> {
        let config_folder = profile.directories.config.join("rss");
        let articles_folder = profile.directories.data.join("rss/articles");
        let old_rules = profile.named_settings_path("-rss");
        let mut state = State::new(Config::read(&settings));
        let (state, is_old) = {
            let (settings, log) = (Arc::clone(&settings), Arc::clone(&log));
            let (config_folder, articles_folder) = (config_folder.clone(), articles_folder.clone());
            let load = move || {
                let is_old = load::feeds(&mut state, &config_folder.join("feeds.json"), &settings, &log);
                load::articles(&mut state, &articles_folder, &log);
                load::rules(&mut state, &config_folder.join("download_rules.json"), &old_rules, &log);
                (state, is_old)
            };
            spawn_blocking(load).await?
        };
        let changes = watch::Sender::new(());
        let rss = Self(Arc::new(Shared {
            state: Mutex::new(state),
            storage: Storage::start(Arc::clone(&log), changes.clone()),
            settings,
            core,
            downloader,
            log,
            config_folder,
            articles_folder,
            reschedule: Notify::new(),
            has_jobs: Notify::new(),
            changes,
            tasks: Mutex::default(),
        }));
        {
            let mut state = rss.lock();
            if is_old {
                rss.save_feeds(&state);
            }
            rss.save_dirty(&mut state);
            rss.pace(&state);
            if state.config.refreshes {
                state.feeds_mut().for_each(|feed| rss.fetch_icon(feed));
            }
        }
        let tasks = [tokio::spawn(rss.clone().keep_refreshing()), tokio::spawn(rss.clone().follow_rules())];
        rss.0.tasks.lock().unwrap_or_else(PoisonError::into_inner).extend(tasks.map(|task| task.abort_handle()));
        Ok(rss)
    }

    /// Returns once everything is on disk.
    pub async fn stop(&self) {
        for task in self.0.tasks.lock().unwrap_or_else(PoisonError::into_inner).drain(..) {
            task.abort();
        }
        {
            let mut state = self.lock();
            for feed in state.feeds_mut() {
                if let Some(download) = feed.download.take() {
                    download.abort();
                }
            }
            self.save_dirty(&mut state);
        }
        self.0.storage.stop().await;
    }

    // Every change leaves the state whole, so a panic elsewhere cannot spoil it.
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Hears of every change of what `view` and `rule_list` return.
    pub fn subscribe(&self) -> watch::Receiver<()> {
        self.0.changes.subscribe()
    }

    fn announce(&self) {
        self.0.changes.send_replace(());
    }

    pub fn view(&self) -> RssView {
        self.lock().view(|feed| self.icon_file(feed))
    }

    /// The text of an article, which may be long HTML. Empty if there is no such article.
    pub fn description(&self, path: &str, article_id: &str) -> String {
        let mut state = self.lock();
        let article = state.feed_at(path).ok().and_then(|feed| feed.article(article_id));
        article.map(|article| article.text(key::DESCRIPTION).to_owned()).unwrap_or_default()
    }

    /// Takes over what the settings say now.
    pub fn apply_settings(&self) {
        let config = Config::read(&self.0.settings);
        let mut state = self.lock();
        if config == state.config {
            return;
        }
        let old = std::mem::replace(&mut state.config, config);
        state.smart = state.config.smart_filter();
        let most = state.config.most_articles;
        for feed in state.feeds_mut() {
            feed.articles.truncate(most);
        }
        if old.fetch_delay != state.config.fetch_delay {
            self.pace(&state);
        }
        if state.config.refreshes && !old.refreshes {
            self.refresh_due(&mut state);
        }
        if state.config.downloads != old.downloads {
            // This also clears the queue when the rules are switched off.
            state.queue_again();
            self.0.has_jobs.notify_one();
        }
        drop(state);
        self.0.reschedule.notify_one();
        self.announce();
    }

    fn pace(&self, state: &State) {
        let pause = Duration::from_secs(state.config.fetch_delay);
        state.feeds().for_each(|(_, feed)| self.0.downloader.take_turns(&feed.url, pause));
    }

    pub fn add_folder(&self, path: &str) -> Result<(), String> {
        let mut state = self.lock();
        state.insert(path, Item::Folder)?;
        self.save_feeds(&state);
        Ok(())
    }

    /// `refresh_interval` is in seconds. 0 follows the settings.
    pub fn add_feed(&self, url: &str, path: &str, refresh_interval: u64) -> Result<(), String> {
        let mut state = self.lock();
        state.check_new_url(url)?;
        let feed = Feed::new(Uid::random(), url.to_owned(), refresh_interval);
        state.insert(path, Item::Feed(Box::new(feed)))?;
        self.save_feeds(&state);
        self.0.downloader.take_turns(url, Duration::from_secs(state.config.fetch_delay));
        if state.config.refreshes {
            self.refresh_due(&mut state);
            self.0.reschedule.notify_one();
        }
        Ok(())
    }

    /// Rules that name the old address follow.
    pub fn set_feed_url(&self, path: &str, url: &str) -> Result<(), String> {
        let mut state = self.lock();
        if state.feed_at(path)?.url == url {
            return Ok(());
        }
        state.check_new_url(url)?;
        let feed = state.feed_at(path)?;
        let (uid, old) = (feed.uid, std::mem::replace(&mut feed.url, url.to_owned()));
        state.rename_if_named(uid, &old, url);
        for rule in &mut state.rules {
            if let Some(feed) = rule.feeds.iter_mut().find(|feed| **feed == old) {
                url.clone_into(feed);
            }
        }
        state.are_rules_dirty = true;
        self.save_dirty(&mut state);
        self.save_feeds(&state);
        self.pace(&state);
        if state.config.refreshes {
            let next = Instant::now() + interval(&state.config, 0);
            if let Some(feed) = state.feed(uid) {
                feed.next_refresh = Some(next);
                self.refresh(feed);
            }
        }
        Ok(())
    }

    /// In seconds. 0 follows the settings.
    pub fn set_feed_refresh_interval(&self, path: &str, seconds: u64) -> Result<(), String> {
        let mut state = self.lock();
        let config = state.config.clone();
        let feed = state.feed_at(path)?;
        if feed.refresh_interval == seconds {
            return Ok(());
        }
        let old = interval(&config, std::mem::replace(&mut feed.refresh_interval, seconds));
        // Counts from the last refresh, not from now.
        feed.next_refresh =
            feed.next_refresh.and_then(|next| next.checked_sub(old)).map(|last| last + interval(&config, seconds));
        self.save_feeds(&state);
        self.0.reschedule.notify_one();
        Ok(())
    }

    pub fn move_item(&self, from: &str, to: &str) -> Result<(), String> {
        let mut state = self.lock();
        state.relocate(from, to)?;
        self.save_feeds(&state);
        Ok(())
    }

    pub fn remove_item(&self, path: &str) -> Result<(), String> {
        let mut state = self.lock();
        for item in state.remove(path)? {
            if let Item::Feed(feed) = item {
                self.0.storage.remove(self.articles_file(&feed));
                self.0.storage.remove(self.icon_file(&feed));
            }
        }
        self.save_feeds(&state);
        Ok(())
    }

    /// The tree of folders and feeds, with the articles or without them.
    pub fn items(&self, with_data: bool) -> Value {
        self.lock().items_json(with_data)
    }

    /// One article of a feed, or everything at or below the path. False if there is no such item.
    pub fn mark_as_read(&self, path: &str, article_id: Option<&str>) -> bool {
        let mut state = self.lock();
        if !state.has(path) {
            return false;
        }
        match article_id {
            Some(_) => {
                if state.feed_at(path).is_ok_and(|feed| feed.mark_as_read(article_id)) {
                    self.save_soon(&mut state);
                }
            }
            None => {
                state.feeds_at(path).for_each(|feed| {
                    feed.mark_as_read(None);
                });
                self.save_dirty(&mut state);
            }
        }
        true
    }

    /// Works while refreshing is switched off, too.
    pub fn refresh_item(&self, path: &str) {
        self.lock().feeds_at(path).for_each(|feed| self.refresh(feed));
    }

    /// Makes or replaces a rule. What the definition lacks gets its default.
    pub fn set_rule(&self, name: &str, definition: &Map<String, Value>) {
        self.put_rule(&mut self.lock(), Rule::from_json(definition, name));
    }

    /// By priority.
    pub fn rule_list(&self) -> Vec<Rule> {
        self.lock().rules.clone()
    }

    /// Changes a rule in place. Does nothing if there is none with this name.
    pub fn edit_rule(&self, name: &str, edit: impl FnOnce(&mut Rule)) {
        let mut state = self.lock();
        if let Some(mut rule) = state.rule(name).cloned() {
            edit(&mut rule);
            // Only `rename_rule` knows whether another name is free.
            name.clone_into(&mut rule.name);
            self.put_rule(&mut state, rule);
        }
    }

    /// Lets the rule download episodes again that it had before.
    pub fn forget_episodes(&self, name: &str) {
        let mut state = self.lock();
        if let Some(rule) = state.rules.iter_mut().find(|rule| rule.name == name) {
            rule.matched_episodes.clear();
            state.are_rules_dirty = true;
            self.save_soon(&mut state);
            state.queue_again();
            self.0.has_jobs.notify_one();
        }
    }

    /// The paths of the feeds with articles that the rule takes, and the titles of these. The rule need not be saved.
    pub fn preview(&self, rule: &Rule) -> Vec<(String, Vec<String>)> {
        let state = self.lock();
        let taken = state.taken_by(rule);
        taken.map(|(path, _, titles)| (path.to_owned(), titles.into_iter().map(str::to_owned).collect())).collect()
    }

    fn put_rule(&self, state: &mut State, rule: Rule) {
        let is_new = match state.rule(&rule.name) {
            Some(known) if *known == rule => return,
            known => known.is_none(),
        };
        state.put_rule(rule);
        state.are_rules_dirty = true;
        if is_new {
            self.save_dirty(state);
        } else {
            self.save_soon(state);
        }
        state.queue_again();
        self.0.has_jobs.notify_one();
    }

    /// Does nothing if there is no such rule or the new name is taken, as `clone_rule` does.
    pub fn rename_rule(&self, name: &str, new_name: &str) {
        let mut state = self.lock();
        if state.rule(new_name).is_some() {
            return;
        }
        if let Some(rule) = state.rules.iter_mut().find(|rule| rule.name == name) {
            new_name.clone_into(&mut rule.name);
            state.are_rules_dirty = true;
            self.save_dirty(&mut state);
        }
    }

    /// The copy is switched off and has seen nothing yet.
    pub fn clone_rule(&self, name: &str, new_name: &str) {
        let mut state = self.lock();
        if state.rule(new_name).is_some() {
            return;
        }
        if let Some(rule) = state.rule(name).cloned() {
            let copy = Rule {
                name: new_name.to_owned(),
                is_enabled: false,
                matched_episodes: Vec::new(),
                last_match: None,
                ..rule
            };
            self.put_rule(&mut state, copy);
        }
    }

    pub fn remove_rule(&self, name: &str) {
        let mut state = self.lock();
        let count = state.rules.len();
        state.rules.retain(|rule| rule.name != name);
        if state.rules.len() < count {
            state.are_rules_dirty = true;
            self.save_dirty(&mut state);
        }
    }

    /// By name.
    pub fn rules(&self) -> Value {
        self.lock().rules_json()
    }

    /// Takes what `rules` returns. One bad rule refuses all of them.
    pub fn import_rules(&self, rules: &Value) -> Result<(), String> {
        let rules = load::read_rules(rules)?;
        let mut state = self.lock();
        rules.into_iter().for_each(|rule| self.put_rule(&mut state, rule));
        Ok(())
    }

    /// The content of a file with all rules. The old format is that of versions before 4.1.
    pub fn export_rules(&self, is_old_format: bool) -> Vec<u8> {
        if !is_old_format {
            return to_file(self.rules());
        }
        let state = self.lock();
        NestedHash::to_file(&state.rules.iter().map(|rule| (rule.name.clone(), rule.to_old())).collect())
    }

    pub fn import_rules_file(&self, data: &[u8], is_old_format: bool) -> Result<(), String> {
        if !is_old_format {
            return self.import_rules(&serde_json::from_slice(data).map_err(|error| error.to_string())?);
        }
        let rules = NestedHash::from_file(data).ok_or("Invalid data format")?;
        let mut state = self.lock();
        rules.0.values().filter_map(Rule::from_old).for_each(|rule| self.put_rule(&mut state, rule));
        Ok(())
    }

    /// The titles of the articles that the rule takes, by the name of the feed.
    pub fn matching_articles(&self, rule: &str) -> Value {
        self.lock().matching(rule)
    }

    fn articles_file(&self, feed: &Feed) -> Utf8PathBuf {
        self.0.articles_folder.join(format!("{}.json", feed.uid.hex()))
    }

    fn icon_file(&self, feed: &Feed) -> Utf8PathBuf {
        self.0.articles_folder.join(format!("{}.ico", feed.uid.hex()))
    }

    fn save_feeds(&self, state: &State) {
        let file = self.0.config_folder.join("feeds.json");
        self.0.storage.write(Content::Feeds, file, to_file(state.items_json(false)));
        self.announce();
    }

    /// Writes the articles and the rules that have changed.
    fn save_dirty(&self, state: &mut State) {
        for feed in state.feeds_mut().filter(|feed| feed.is_dirty) {
            feed.is_dirty = false;
            let mut articles = feed.articles_json();
            articles.sort_all_objects();
            self.0.storage.write(Content::Articles, self.articles_file(feed), articles.to_string().into_bytes());
        }
        if std::mem::take(&mut state.are_rules_dirty) {
            let file = self.0.config_folder.join("download_rules.json");
            self.0.storage.write(Content::Rules, file, to_file(state.rules_json()));
        }
        self.announce();
    }

    fn save_soon(&self, state: &mut State) {
        self.announce();
        if !std::mem::replace(&mut state.saves_soon, true) {
            let rss = self.clone();
            tokio::spawn(async move {
                sleep(SAVE_DELAY).await;
                let mut state = rss.lock();
                state.saves_soon = false;
                rss.save_dirty(&mut state);
            });
        }
    }

    async fn keep_refreshing(self) {
        loop {
            let next = {
                let mut state = self.lock();
                if state.config.refreshes { self.refresh_due(&mut state) } else { None }
            };
            tokio::select! {
                () = self.0.reschedule.notified() => {}
                () = sleep_until(next.unwrap_or_else(Instant::now)), if next.is_some() => {}
            }
        }
    }

    /// Returns when the next feed is due.
    fn refresh_due(&self, state: &mut State) -> Option<Instant> {
        let (now, config) = (Instant::now(), state.config.clone());
        let mut soonest = None;
        for feed in state.feeds_mut() {
            let next = match feed.next_refresh {
                Some(next) if next > now => next,
                _ => {
                    self.refresh(feed);
                    now + interval(&config, feed.refresh_interval)
                }
            };
            feed.next_refresh = Some(next);
            soonest = Some(soonest.map_or(next, |soonest: Instant| soonest.min(next)));
        }
        soonest
    }

    /// Takes the place of a refresh that is under way.
    fn refresh(&self, feed: &mut Feed) {
        if let Some(download) = feed.download.take() {
            download.abort();
        }
        self.fetch_icon(feed);
        feed.is_loading = true;
        self.announce();
        let (rss, uid, url, known) = (self.clone(), feed.uid, feed.url.clone(), feed.channel.clone());
        feed.download = Some(tokio::spawn(async move { rss.fetch(uid, &url, known).await }).abort_handle());
    }

    async fn fetch(&self, uid: Uid, url: &str, known: Channel) {
        let parsed = match self.0.downloader.download_for_rss(url).await {
            Ok(Downloaded::Data(data)) => {
                let text = format!("RSS feed at '{url}' is successfully downloaded. Starting to parse it.");
                self.0.log.add(LogKind::Normal, text);
                // An unreadable date has to count as older than a missing one, which gets the time of the update.
                let now = Date::now().just_before();
                let parsed = spawn_blocking(move || parser::parse(&data, known, now)).await;
                parsed.map_err(|error| error.to_string())
            }
            Ok(Downloaded::Magnet(_)) => Err("Redirected to magnet URI".to_owned()),
            Err(error) => Err(error.to_string()),
        };
        let mut state = self.lock();
        let most = state.config.most_articles;
        let Some(feed) = state.feed(uid) else { return };
        feed.is_loading = false;
        let Parsed { channel, articles, error } = match parsed {
            Ok(parsed) => parsed,
            Err(reason) => {
                feed.has_error = true;
                self.announce();
                let text = format!("Failed to download RSS feed at '{url}'. Reason: {reason}");
                self.0.log.add(LogKind::Warning, text);
                return;
            }
        };
        feed.has_error = error.is_some();
        let has_new_title = !channel.title.is_empty() && channel.title != feed.channel.title;
        let title = channel.title.clone();
        feed.channel = Channel {
            title: if has_new_title { title.clone() } else { std::mem::take(&mut feed.channel.title) },
            last_build_date: channel.last_build_date,
        };
        let new = feed.update(articles, most, Date::now());
        let current_url = feed.url.clone();
        if let Some(error) = error {
            let text = format!("Failed to parse RSS feed at '{current_url}'. Reason: {error}");
            self.0.log.add(LogKind::Warning, text);
        }
        let text = format!("RSS feed at '{current_url}' updated. Added {} new articles.", new.len());
        self.0.log.add(LogKind::Normal, text);
        if has_new_title {
            state.rename_if_named(uid, &current_url, &title);
            self.save_feeds(&state);
        }
        state.queue(uid, new);
        self.save_dirty(&mut state);
        self.0.has_jobs.notify_one();
    }

    fn fetch_icon(&self, feed: &Feed) {
        let file = self.icon_file(feed);
        let Some(url) = Downloader::icon_url(&feed.url).filter(|_| !file.exists()) else { return };
        let (rss, uid) = (self.clone(), feed.uid);
        tokio::spawn(async move {
            // Most sites have one, but none is needed.
            if let Ok(Downloaded::Data(icon)) = rss.0.downloader.download_for_rss(&url).await
                && rss.lock().feed(uid).is_some()
            {
                rss.0.storage.write(Content::Icon, file, icon);
            }
        });
    }

    async fn follow_rules(self) {
        if !self.0.core.restored().await {
            return;
        }
        {
            let mut state = self.lock();
            state.is_ready = true;
            state.queue_again();
        }
        loop {
            // The lock is free between two articles.
            loop {
                let Some(order) = self.lock().next_order() else { break };
                self.save_soon(&mut self.lock());
                self.carry_out(order).await;
            }
            self.0.has_jobs.notified().await;
        }
    }

    /// Ported from `AutoDownloader::processJob`.
    async fn carry_out(&self, order: Order) {
        let Order { feed, article_id, title, rule, url, options } = order;
        let text = format!("RSS article '{title}' is accepted by rule '{rule}'. Trying to add torrent...");
        self.0.log.add(LogKind::Normal, text);
        if parse_magnet(&url).is_ok() {
            self.0.core.add_source(&url, &options).await;
            self.mark_added(feed, &article_id);
        } else if Downloader::supports(&url) {
            self.lock().waiting.insert(url.clone());
            let rss = self.clone();
            tokio::spawn(async move {
                let outcome = rss.0.core.add_source_to_end(&url, &options).await;
                rss.lock().waiting.remove(&url);
                if matches!(outcome, AddOutcome::Added(_) | AddOutcome::Duplicate) {
                    rss.mark_added(feed, &article_id);
                }
            });
        } else {
            let text = format!(
                "Failed to add torrent from RSS article. Reason: unsupported torrent URL. Only HTTP(S) URLs, magnet URIs and info hashes are supported. Article: \"{title}\". URL: \"{url}\""
            );
            self.0.log.add(LogKind::Warning, text);
        }
    }

    fn mark_added(&self, feed: Uid, article_id: &str) {
        let mut state = self.lock();
        if state.feed(feed).is_some_and(|feed| feed.mark_as_read(Some(article_id))) {
            self.save_soon(&mut state);
        }
    }
}

/// The time between two refreshes of a feed with this interval of its own.
fn interval(config: &Config, own_seconds: u64) -> Duration {
    let seconds = if own_seconds > 0 { own_seconds } else { config.refresh_seconds };
    // Longer than anybody waits, and still a time that the clock can hold.
    Duration::from_secs(seconds.clamp(1, 100 * 365 * 24 * 60 * 60))
}

fn to_file(mut json: Value) -> Vec<u8> {
    // As Qt writes objects.
    json.sort_all_objects();
    pretty_json(&json)
}
