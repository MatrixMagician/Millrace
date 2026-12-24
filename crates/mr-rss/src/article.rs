//! Ported from upstream's `rss_article.cpp`.

use serde_json::{Map, Value};

use crate::date::Date;

/// The fields that mean something. Feeds may have others, which stay.
pub(crate) mod key {
    pub const ID: &str = "id";
    pub const DATE: &str = "date";
    pub const TITLE: &str = "title";
    pub const AUTHOR: &str = "author";
    pub const DESCRIPTION: &str = "description";
    pub const TORRENT_URL: &str = "torrentURL";
    pub const LINK: &str = "link";
    pub const IS_READ: &str = "isRead";
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Article {
    /// `None` until the feed gives it one.
    pub date: Option<Date>,
    /// All but the date.
    pub fields: Map<String, Value>,
}

impl Article {
    pub fn set(&mut self, name: &str, value: String) {
        self.fields.insert(name.to_owned(), value.into());
    }

    /// Empty if the field is absent.
    pub fn text(&self, name: &str) -> &str {
        self.fields.get(name).and_then(Value::as_str).unwrap_or_default()
    }

    pub fn is_read(&self) -> bool {
        self.fields.get(key::IS_READ).and_then(Value::as_bool).unwrap_or(false)
    }

    /// The link, if the article has nothing better.
    pub fn torrent_url(&self) -> &str {
        Some(self.text(key::TORRENT_URL)).filter(|url| !url.is_empty()).unwrap_or(self.text(key::LINK))
    }

    pub fn to_json(&self) -> Value {
        let mut fields = self.fields.clone();
        let date = self.date.map(|date| date.to_string()).unwrap_or_default();
        fields.insert(key::DATE.to_owned(), date.into());
        fields.into()
    }
}
