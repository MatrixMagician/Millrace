//! The tree of folders and feeds, and the rules. Ported from upstream's `rss_session.cpp` and `rss_autodownloader.cpp`.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashSet, VecDeque};

use mr_config::SettingsStore;
use serde_json::{Map, Value, json};

use crate::article::{Article, key};
use crate::feed::Feed;
use crate::rule::{Rule, SmartFilter};
use crate::uid::Uid;

/// Between the names in a path.
const SEPARATOR: char = '\\';

/// The patterns that tell episodes apart if the settings have none.
pub const EPISODE_FILTERS: &[&str] =
    &[r"s(\d+)e(\d+)", r"(\d+)x(\d+)", r"(\d{4}[.\-]\d{1,2}[.\-]\d{1,2})", r"(\d{1,2}[.\-]\d{1,2}[.\-]\d{4})"];

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Config {
    pub refreshes: bool,
    pub refresh_seconds: u64,
    pub fetch_delay: u64,
    pub most_articles: usize,
    pub downloads: bool,
    pub episode_filters: Vec<String>,
    pub takes_repacks: bool,
}

impl Config {
    pub fn read(settings: &SettingsStore) -> Self {
        let minutes: i32 = settings.get("RSS/Session/RefreshInterval", 30);
        let delay: i64 = settings.get("RSS/Session/FetchDelay", 2);
        let most: i32 = settings.get("RSS/Session/MaxArticlesPerFeed", 50);
        let filters = EPISODE_FILTERS.iter().map(|filter| (*filter).to_owned()).collect();
        Self {
            refreshes: settings.get("RSS/Session/EnableProcessing", false),
            refresh_seconds: u64::try_from(minutes).unwrap_or(0) * 60,
            fetch_delay: u64::try_from(delay).unwrap_or(0),
            most_articles: usize::try_from(most).unwrap_or(0),
            downloads: settings.get("RSS/AutoDownloader/EnableProcessing", false),
            episode_filters: settings.get("RSS/AutoDownloader/SmartEpisodeFilter", filters),
            takes_repacks: settings.get("RSS/AutoDownloader/DownloadRepacks", true),
        }
    }

    pub fn smart_filter(&self) -> SmartFilter {
        SmartFilter::new(&self.episode_filters, self.takes_repacks)
    }
}

pub(crate) enum Item {
    Folder,
    Feed(Box<Feed>),
}

/// An article that the rules have not seen yet.
pub(crate) struct Job {
    pub feed: Uid,
    pub article: Article,
}

/// What a rule wants to have.
pub(crate) struct Order {
    pub feed: Uid,
    pub article_id: String,
    pub title: String,
    pub rule: String,
    pub url: String,
    pub options: mr_core::AddOptions,
}

pub(crate) struct State {
    pub config: Config,
    pub smart: SmartFilter,
    /// By path. The root has none.
    pub items: BTreeMap<String, Item>,
    /// By priority.
    pub rules: Vec<Rule>,
    pub are_rules_dirty: bool,
    pub jobs: VecDeque<Job>,
    /// URLs that are being downloaded for a rule.
    pub waiting: HashSet<String>,
    /// The saved torrents are back, so rules may add new ones.
    pub is_ready: bool,
    /// A save of what is dirty is under way.
    pub saves_soon: bool,
}

/// The path of an item in a folder. The root has an empty path.
pub fn join(parent: &str, name: &str) -> String {
    if parent.is_empty() { name.to_owned() } else { format!("{parent}{SEPARATOR}{name}") }
}

pub(crate) fn split(path: &str) -> (&str, &str) {
    path.rsplit_once(SEPARATOR).unwrap_or(("", path))
}

pub(crate) fn is_below(path: &str, folder: &str) -> bool {
    folder.is_empty() || path.strip_prefix(folder).is_some_and(|rest| rest.starts_with(SEPARATOR))
}

impl State {
    pub fn new(config: Config) -> Self {
        Self {
            smart: config.smart_filter(),
            config,
            items: BTreeMap::new(),
            rules: Vec::new(),
            are_rules_dirty: false,
            jobs: VecDeque::new(),
            waiting: HashSet::new(),
            is_ready: false,
            saves_soon: false,
        }
    }

    pub fn feeds(&self) -> impl Iterator<Item = (&str, &Feed)> {
        self.items.iter().filter_map(|(path, item)| match item {
            Item::Feed(feed) => Some((path.as_str(), &**feed)),
            Item::Folder => None,
        })
    }

    pub fn feeds_mut(&mut self) -> impl Iterator<Item = &mut Feed> {
        self.items.values_mut().filter_map(|item| match item {
            Item::Feed(feed) => Some(&mut **feed),
            Item::Folder => None,
        })
    }

    /// The feed at the path, or all of those below it.
    pub fn feeds_at(&mut self, at: &str) -> impl Iterator<Item = &mut Feed> {
        self.items.iter_mut().filter_map(move |(path, item)| match item {
            Item::Feed(feed) if path == at || is_below(path, at) => Some(&mut **feed),
            _ => None,
        })
    }

    pub fn feed(&mut self, uid: Uid) -> Option<&mut Feed> {
        self.feeds_mut().find(|feed| feed.uid == uid)
    }

    pub fn feed_at(&mut self, path: &str) -> Result<&mut Feed, String> {
        match self.items.get_mut(path) {
            Some(Item::Feed(feed)) => Ok(feed),
            _ => Err(format!("Feed doesn't exist: {path}.")),
        }
    }

    pub fn has(&self, path: &str) -> bool {
        path.is_empty() || self.items.contains_key(path)
    }

    pub fn check_new_url(&self, url: &str) -> Result<(), String> {
        if self.feeds().any(|(_, feed)| feed.url == url) {
            return Err(format!("RSS feed with given URL already exists: {url}."));
        }
        Ok(())
    }

    pub fn insert(&mut self, path: &str, item: Item) -> Result<(), String> {
        self.check_destination(path)?;
        self.items.insert(path.to_owned(), item);
        Ok(())
    }

    fn check_destination(&self, path: &str) -> Result<(), String> {
        if path.split(SEPARATOR).any(str::is_empty) {
            return Err(format!("Incorrect RSS Item path: {path}."));
        }
        if self.items.contains_key(path) {
            return Err(format!("RSS item with given path already exists: {path}."));
        }
        let (parent, _) = split(path);
        if parent.is_empty() || matches!(self.items.get(parent), Some(Item::Folder)) {
            return Ok(());
        }
        Err(format!("Parent folder doesn't exist: {parent}."))
    }

    /// What is below the item goes with it.
    pub fn relocate(&mut self, from: &str, to: &str) -> Result<(), String> {
        if from.is_empty() {
            return Err("Cannot move root folder.".to_owned());
        }
        if !self.items.contains_key(from) {
            return Err(format!("Item doesn't exist: {from}."));
        }
        if from == to {
            return Ok(());
        }
        if is_below(to, from) {
            return Err("Can't move a folder into itself or its subfolders.".to_owned());
        }
        self.check_destination(to)?;
        let moves = |path: &str| path == from || is_below(path, from);
        for (path, item) in self.items.extract_if(.., |path, _| moves(path)).collect::<Vec<_>>() {
            self.items.insert(format!("{to}{}", &path[from.len()..]), item);
        }
        Ok(())
    }

    pub fn remove(&mut self, at: &str) -> Result<Vec<Item>, String> {
        if at.is_empty() {
            return Err("Cannot delete root folder.".to_owned());
        }
        if !self.items.contains_key(at) {
            return Err(format!("Item doesn't exist: {at}."));
        }
        Ok(self.items.extract_if(.., |path, _| path == at || is_below(path, at)).map(|(_, item)| item).collect())
    }

    /// Gives a feed that is named after `old` the name `new`, if nothing is in the way.
    pub fn rename_if_named(&mut self, uid: Uid, old: &str, new: &str) {
        let path = self.feeds().find(|(_, feed)| feed.uid == uid).map(|(path, _)| path.to_owned());
        if let Some(path) = path {
            let (parent, name) = split(&path);
            if name == old {
                let _ = self.relocate(&path, &join(parent, new));
            }
        }
    }

    pub fn items_json(&self, with_data: bool) -> Value {
        let mut root = json!({});
        for (path, item) in &self.items {
            // A folder comes before what is in it, because the path of the folder is a prefix.
            let (parent, name) = split(path);
            let names = parent.split(SEPARATOR).filter(|name| !name.is_empty());
            let folder = names.fold(&mut root, |folder, name| &mut folder[name]);
            folder[name] = match item {
                Item::Folder => json!({}),
                Item::Feed(feed) => feed.to_json(with_data),
            };
        }
        root
    }

    pub fn rule(&self, name: &str) -> Option<&Rule> {
        self.rules.iter().find(|rule| rule.name == name)
    }

    pub fn put_rule(&mut self, rule: Rule) {
        match self.rules.iter_mut().find(|other| other.name == rule.name) {
            Some(other) => *other = rule,
            None => self.rules.push(rule),
        }
        self.rules.sort_by_key(|rule| rule.priority);
    }

    pub fn rules_json(&self) -> Value {
        let rules: Map<_, _> = self.rules.iter().map(|rule| (rule.name.clone(), rule.to_json())).collect();
        rules.into()
    }

    /// The titles of the articles that a rule takes, by the name of the feed.
    pub fn matching(&self, name: &str) -> Value {
        let taken = self.rule(name).into_iter().flat_map(|rule| self.taken_by(rule));
        taken.map(|(path, _, titles)| (split(path).1.to_owned(), titles.into())).collect::<Map<_, Value>>().into()
    }

    /// The feeds with articles that the rule takes, by path, and the titles of these.
    pub fn taken_by<'a>(&'a self, rule: &'a Rule) -> impl Iterator<Item = (&'a str, &'a Feed, Vec<&'a str>)> {
        self.feeds().filter(|(_, feed)| rule.feeds.contains(&feed.url)).filter_map(|(path, feed)| {
            let articles = feed.articles.iter().filter(|article| rule.matches(article, &self.smart).is_some());
            let titles: Vec<_> = articles.map(|article| article.text(key::TITLE)).collect();
            (!titles.is_empty()).then_some((path, feed, titles))
        })
    }

    const fn downloads(&self) -> bool {
        self.config.downloads && self.is_ready
    }

    pub fn queue(&mut self, feed: Uid, articles: Vec<Article>) {
        if self.downloads() {
            let is_new = |article: &Article| {
                let url = article.torrent_url();
                !article.is_read() && !url.is_empty() && !self.waiting.contains(url)
            };
            let new: Vec<_> = articles.into_iter().filter(is_new).map(|article| Job { feed, article }).collect();
            self.jobs.extend(new);
        }
    }

    /// The rules have changed, so every unread article gets another chance.
    pub fn queue_again(&mut self) {
        self.jobs.clear();
        let all = self.feeds().map(|(_, feed)| (feed.uid, feed.articles.clone())).collect::<Vec<_>>();
        for (uid, articles) in all {
            self.queue(uid, articles);
        }
        self.jobs.make_contiguous().sort_by_key(|job| Reverse(job.article.date));
    }

    /// The next article that a rule takes.
    pub fn next_order(&mut self) -> Option<Order> {
        while let Some(Job { feed: uid, article }) = self.jobs.pop_front() {
            let Some(url) = self.feed(uid).map(|feed| feed.url.clone()) else { continue };
            let Self { rules, smart, .. } = self;
            let meant = rules.iter_mut().filter(|rule| rule.is_enabled && rule.feeds.contains(&url));
            let accepted =
                meant.filter_map(|rule| rule.matches(&article, smart).map(|episodes| (rule, episodes))).next();
            if let Some((rule, episodes)) = accepted {
                rule.accept(&article, episodes);
                self.are_rules_dirty = true;
                return Some(Order {
                    feed: uid,
                    article_id: article.text(key::ID).to_owned(),
                    title: article.text(key::TITLE).to_owned(),
                    rule: rule.name.clone(),
                    url: article.text(key::TORRENT_URL).to_owned(),
                    options: rule.add.clone(),
                });
            }
        }
        None
    }
}
