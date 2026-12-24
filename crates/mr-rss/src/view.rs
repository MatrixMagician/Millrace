//! What a window shows of the feeds.

use std::cmp::Reverse;

use mr_config::Utf8PathBuf;
use mr_core::parse_magnet;

use crate::article::{Article, key};
use crate::feed::Feed;
use crate::state::{Item, State, is_below, split};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RssView {
    /// By path, so a folder comes before what is in it.
    pub items: Vec<ItemView>,
    /// Whether the feeds refresh on their own.
    pub refreshes: bool,
    /// Whether the rules download.
    pub downloads: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ItemView {
    /// With `\` between the names.
    pub path: String,
    /// Of a folder, those of all feeds in it.
    pub unread: usize,
    /// `None` for a folder.
    pub feed: Option<FeedView>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FeedView {
    /// Stays the same when the feed moves or gets another name.
    pub uid: String,
    pub url: String,
    /// Empty until the feed was read.
    pub title: String,
    /// In seconds. 0 follows the settings.
    pub refresh_interval: u64,
    pub is_loading: bool,
    pub has_error: bool,
    /// The file may not exist.
    pub icon: Utf8PathBuf,
    /// The newest first.
    pub articles: Vec<ArticleView>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ArticleView {
    /// Of the feed.
    pub path: String,
    /// Of the feed. Two feeds can have articles with the same ID.
    pub feed_uid: String,
    pub feed_title: String,
    pub id: String,
    pub title: String,
    pub author: String,
    pub link: String,
    /// The link, if the article has nothing better.
    pub torrent_url: String,
    /// Milliseconds since the Unix epoch.
    pub date: Option<i64>,
    pub is_read: bool,
}

impl ArticleView {
    fn new(path: &str, feed: &Feed, article: &Article) -> Self {
        let text = |name| article.text(name).to_owned();
        Self {
            path: path.to_owned(),
            feed_uid: feed.uid.hex(),
            feed_title: feed.channel.title.clone(),
            id: text(key::ID),
            title: text(key::TITLE),
            author: text(key::AUTHOR),
            link: text(key::LINK),
            torrent_url: article.torrent_url().to_owned(),
            date: article.date.map(|date| date.unix_ms()),
            is_read: article.is_read(),
        }
    }

    /// A feed must not make the program open a file of the user.
    pub fn has_supported_url(&self) -> bool {
        let scheme = self.torrent_url.split_once(':').map(|(scheme, _)| scheme.to_lowercase());
        matches!(scheme.as_deref(), Some("http" | "https" | "magnet")) || parse_magnet(&self.torrent_url).is_ok()
    }
}

impl ItemView {
    pub fn name(&self) -> &str {
        split(&self.path).1
    }

    /// Empty at the top.
    pub fn parent(&self) -> &str {
        split(&self.path).0
    }
}

impl RssView {
    pub fn item(&self, path: &str) -> Option<&ItemView> {
        self.items.iter().find(|item| item.path == path)
    }

    pub fn unread(&self) -> usize {
        self.items.iter().filter(|item| item.feed.is_some()).map(|item| item.unread).sum()
    }

    /// Those at or below the path, the newest first. The root has an empty path.
    pub fn articles(&self, path: &str) -> Vec<&ArticleView> {
        let items = self.items.iter().filter(|item| item.path == path || is_below(&item.path, path));
        let mut articles: Vec<_> =
            items.filter_map(|item| item.feed.as_ref()).flat_map(|feed| &feed.articles).collect();
        articles.sort_by_key(|article| Reverse(article.date));
        articles
    }
}

impl State {
    pub(crate) fn view(&self, icon: impl Fn(&Feed) -> Utf8PathBuf) -> RssView {
        let unread_in = |feed: &Feed| feed.articles.iter().filter(|article| !article.is_read()).count();
        let items = self.items.iter().map(|(path, item)| match item {
            Item::Folder => {
                let inside = self.feeds().filter(|(other, _)| is_below(other, path));
                ItemView { path: path.clone(), unread: inside.map(|(_, feed)| unread_in(feed)).sum(), feed: None }
            }
            Item::Feed(feed) => ItemView {
                path: path.clone(),
                unread: unread_in(feed),
                feed: Some(FeedView {
                    uid: feed.uid.hex(),
                    url: feed.url.clone(),
                    title: feed.channel.title.clone(),
                    refresh_interval: feed.refresh_interval,
                    is_loading: feed.is_loading,
                    has_error: feed.has_error,
                    icon: icon(feed),
                    articles: feed.articles.iter().map(|article| ArticleView::new(path, feed, article)).collect(),
                }),
            },
        });
        RssView { items: items.collect(), refreshes: self.config.refreshes, downloads: self.config.downloads }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Map, json};

    use super::*;
    use crate::rule::Rule;
    use crate::state::Config;
    use crate::uid::Uid;

    fn state() -> State {
        let config = Config {
            refreshes: true,
            refresh_seconds: 60,
            fetch_delay: 0,
            most_articles: 50,
            downloads: false,
            episode_filters: Vec::new(),
            takes_repacks: true,
        };
        let mut state = State::new(config);
        let feed = |url: &str, articles: serde_json::Value| {
            let mut feed = Feed::new(Uid::random(), url.to_owned(), 0);
            let articles = articles.as_array().unwrap().clone();
            assert!(feed.load(articles, 50).is_empty());
            Item::Feed(Box::new(feed))
        };
        let article = |id: &str, day: u8, is_read: bool| {
            let date = format!("0{day} Jan 2024 00:00:00 +0000");
            json!({"id": id, "title": format!("Show {id}"), "date": date, "isRead": is_read, "link": "http://a/b"})
        };
        state.insert("shows", Item::Folder).unwrap();
        let first = json!([article("1", 1, false), article("3", 3, true)]);
        state.insert("shows\\one", feed("http://one", first)).unwrap();
        state.insert("shows two", feed("http://two", json!([article("2", 2, false)]))).unwrap();
        state
    }

    #[test]
    fn folders_have_what_is_below_them() {
        let view = state().view(|feed| feed.url.clone().into());
        let items: Vec<_> = view.items.iter().map(|item| (item.name(), item.parent(), item.unread)).collect();
        assert_eq!(items, [("shows", "", 1), ("shows two", "", 1), ("one", "shows", 1)]);
        let ids = |path| view.articles(path).iter().map(|article| article.id.as_str()).collect::<Vec<_>>();
        assert_eq!((ids(""), ids("shows"), ids("shows two")), (vec!["3", "2", "1"], vec!["3", "1"], vec!["2"]));
        assert_eq!(view.unread(), 2);
    }

    #[test]
    fn a_rule_can_be_tried_before_it_is_saved() {
        let state = state();
        let mut rule = Rule::from_json(&Map::new(), "new");
        assert!(rule.is_enabled);
        rule.feeds = vec!["http://one".to_owned(), "http://gone".to_owned()];
        rule.must_contain = "show 3".to_owned();
        let taken: Vec<_> = state.taken_by(&rule).map(|(path, _, titles)| (path, titles)).collect();
        assert_eq!(taken, [("shows\\one", vec!["Show 3"])]);
    }

    #[test]
    fn files_are_no_torrent_links() {
        let mut article = state().view(|_| "".into()).articles("")[0].clone();
        let mut check = |url: &str| {
            url.clone_into(&mut article.torrent_url);
            article.has_supported_url()
        };
        assert!(check("HTTPS://a/b") && check("0123456789abcdef0123456789abcdef01234567"));
        assert!(!check("file:///etc/passwd") && !check("/etc/passwd") && !check(""));
    }
}
