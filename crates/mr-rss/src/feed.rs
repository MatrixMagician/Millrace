//! A feed and its articles. Ported from upstream's `rss_feed.cpp` and `feed_serializer.cpp`.

use std::cmp::Reverse;

use serde_json::{Map, Value, json};
use tokio::task::AbortHandle;
use tokio::time::Instant;

use crate::article::{Article, key};
use crate::date::Date;
use crate::parser::Channel;
use crate::uid::Uid;

pub(crate) struct Feed {
    pub uid: Uid,
    pub url: String,
    /// In seconds. 0 follows the settings.
    pub refresh_interval: u64,
    pub channel: Channel,
    pub is_loading: bool,
    pub has_error: bool,
    /// The newest first.
    pub articles: Vec<Article>,
    /// The articles are not saved yet.
    pub is_dirty: bool,
    /// `None` until the first one.
    pub next_refresh: Option<Instant>,
    pub download: Option<AbortHandle>,
}

impl Drop for Feed {
    fn drop(&mut self) {
        if let Some(download) = &self.download {
            download.abort();
        }
    }
}

impl Feed {
    pub fn new(uid: Uid, url: String, refresh_interval: u64) -> Self {
        Self {
            uid,
            url,
            refresh_interval,
            channel: Channel::default(),
            is_loading: false,
            has_error: false,
            articles: Vec::new(),
            is_dirty: false,
            next_refresh: None,
            download: None,
        }
    }

    pub fn to_json(&self, with_data: bool) -> Value {
        let mut json = json!({"uid": self.uid.to_string(), "url": self.url});
        if self.refresh_interval > 0 {
            json["refreshInterval"] = self.refresh_interval.into();
        }
        if with_data {
            json["title"] = self.channel.title.as_str().into();
            json["lastBuildDate"] = self.channel.last_build_date.as_str().into();
            json["isLoading"] = self.is_loading.into();
            json["hasError"] = self.has_error.into();
            json["articles"] = self.articles_json();
        }
        json
    }

    pub fn articles_json(&self) -> Value {
        // Upstream takes them out of a hash table by their ID.
        self.articles.iter().map(Article::to_json).collect()
    }

    /// Takes the articles of a file. Those that are none are reported by their index.
    pub fn load(&mut self, items: Vec<Value>, most: usize) -> Vec<usize> {
        let mut wrong = Vec::new();
        for (index, item) in items.into_iter().enumerate() {
            let Value::Object(mut fields) = item else {
                wrong.push(index);
                continue;
            };
            let date = fields.remove(key::DATE);
            let date = date.as_ref().and_then(Value::as_str).and_then(Date::from_rfc2822);
            let article = Article { date, fields };
            if self.article(article.text(key::ID)).is_none() {
                self.articles.push(article);
            }
        }
        self.articles.sort_by_key(|article| Reverse(article.date));
        self.articles.truncate(most);
        wrong
    }

    pub fn article(&self, id: &str) -> Option<&Article> {
        self.articles.iter().find(|article| article.text(key::ID) == id)
    }

    /// Marks one article, or all of them. False if nothing changed.
    pub fn mark_as_read(&mut self, id: Option<&str>) -> bool {
        let is_meant = |article: &&mut Article| id.is_none_or(|id| article.text(key::ID) == id);
        let mut has_changed = false;
        for article in self.articles.iter_mut().filter(is_meant).filter(|article| !article.is_read()) {
            article.fields.insert(key::IS_READ.to_owned(), true.into());
            has_changed = true;
        }
        self.is_dirty |= has_changed;
        has_changed
    }

    /// Keeps the newest articles, and returns those that are new, the oldest first.
    pub fn update(&mut self, loaded: Vec<Article>, most: usize, now: Date) -> Vec<Article> {
        // An article without a date gets one that puts it next to its neighbours in the feed.
        let mut stand_in = now;
        let mut new = Vec::new();
        for mut article in loaded {
            if let Some(known) = self.article(article.text(key::ID)) {
                stand_in = known.date.unwrap_or(now).just_before();
                continue;
            }
            article.date.get_or_insert(stand_in);
            new.push(article);
        }
        if new.is_empty() {
            return new;
        }
        let mut dates: Vec<_> = self.articles.iter().chain(&new).map(|article| article.date).collect();
        dates.sort_by_key(|date| Reverse(*date));
        let mut room = most;
        new.sort_by_key(|article| Reverse(article.date));
        new.retain(|article| {
            let newer = dates.partition_point(|date| *date > article.date);
            let fits = newer < most && room > 0;
            room -= usize::from(fits);
            fits
        });
        new.reverse();
        for article in &new {
            let place = self.articles.partition_point(|other| other.date > article.date);
            self.articles.insert(place, article.clone());
        }
        self.articles.truncate(most);
        self.is_dirty |= !new.is_empty();
        new
    }
}

/// `None` for what is not a list.
pub(crate) fn read_articles(data: &[u8]) -> Result<Option<Vec<Value>>, serde_json::Error> {
    Ok(match serde_json::from_slice(data)? {
        Value::Array(items) => Some(items),
        _ => None,
    })
}

/// An entry of `feeds.json` that is a feed.
pub(crate) fn is_feed(json: &Map<String, Value>) -> bool {
    json.contains_key("url")
}
