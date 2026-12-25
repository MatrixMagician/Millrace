//! A rule of the auto-downloader. Ported from upstream's `rss_autodownloadrule.cpp`.

use std::collections::BTreeMap;

use mr_config::{DateTime, FileItem, Setting, Value as Stored, clean_path};
use mr_core::{AddOptions, ContentLayout, wildcard_to_regex};
use pcre2::bytes::{Regex, RegexBuilder};
use serde_json::{Map, Value, json};

use crate::article::{Article, key};
use crate::date::Date;

#[derive(Clone, Debug)]
pub struct Rule {
    pub name: String,
    pub is_enabled: bool,
    pub priority: i32,
    pub uses_regex: bool,
    /// Without `uses_regex`, alternatives of wildcards with `|` between them.
    pub must_contain: String,
    pub must_not_contain: String,
    pub episode_filter: String,
    pub feeds: Vec<String>,
    pub(crate) last_match: Option<Date>,
    pub ignore_days: i32,
    pub is_smart: bool,
    pub(crate) matched_episodes: Vec<String>,
    pub add: AddOptions,
}

/// As in upstream, the episodes do not count.
impl PartialEq for Rule {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
            && self.is_enabled == other.is_enabled
            && self.priority == other.priority
            && self.uses_regex == other.uses_regex
            && self.must_contain == other.must_contain
            && self.must_not_contain == other.must_not_contain
            && self.episode_filter == other.episode_filter
            && self.feeds == other.feeds
            && self.last_match == other.last_match
            && self.ignore_days == other.ignore_days
            && self.is_smart == other.is_smart
            && self.add == other.add
    }
}

/// How to tell episodes apart, from the settings.
pub(crate) struct SmartFilter {
    /// `None` if the patterns of the user are not valid.
    regex: Option<Regex>,
    takes_repacks: bool,
}

impl SmartFilter {
    pub fn new(patterns: &[String], takes_repacks: bool) -> Self {
        let pattern = format!(r"(?:_|\b)(?:{})(?:_|\b)", patterns.join("|"));
        let regex = RegexBuilder::new().caseless(true).extended(true).utf(true).ucp(true).build(&pattern).ok();
        Self { regex, takes_repacks }
    }

    /// Such as `1x2`. `None` if the title names no episode.
    fn episode(&self, title: &str) -> Option<String> {
        let found = self.regex.as_ref()?.captures(title.as_bytes()).ok()??;
        let parts = (1..found.len()).filter_map(|index| found.get(index)).map(|part| text_of(part.as_bytes()));
        let parts = parts.filter(|part| !part.is_empty());
        let parts: Vec<_> = parts.map(|part| part.parse::<i32>().map_or(part, |number| number.to_string())).collect();
        Some(parts.join("x")).filter(|episode| !episode.is_empty())
    }
}

fn text_of(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Nothing matches a pattern that is not valid.
fn find(pattern: &str, text: &str) -> Option<Vec<String>> {
    let regex = RegexBuilder::new().caseless(true).utf(true).build(pattern).ok()?;
    let found = regex.captures(text.as_bytes()).ok()??;
    Some(
        (0..found.len()).map(|index| found.get(index).map_or(String::new(), |part| text_of(part.as_bytes()))).collect(),
    )
}

/// Qt reads a number as an int only if it has no fraction and fits.
fn int(json: &Value) -> i32 {
    let number = json.as_f64().filter(|number| number.fract() == 0.0);
    number.and_then(|number| i32::try_from(number as i64).ok()).unwrap_or(0)
}

/// A list of texts, or a single one.
fn texts(json: &Value) -> Vec<String> {
    match json {
        Value::String(text) => vec![text.clone()],
        Value::Array(items) => items.iter().map(|item| item.as_str().unwrap_or_default().to_owned()).collect(),
        _ => Vec::new(),
    }
}

impl Rule {
    /// What is missing or has another type gets its default.
    pub fn from_json(json: &Map<String, Value>, name: &str) -> Self {
        let field = |key: &str| json.get(key).unwrap_or(&Value::Null);
        let text = |key: &str| field(key).as_str().unwrap_or_default().to_owned();
        let flag = |key: &str| field(key).as_bool();
        Self {
            name: if name.is_empty() { text("name") } else { name.to_owned() },
            is_enabled: flag("enabled").unwrap_or(true),
            priority: int(field("priority")),
            uses_regex: flag("useRegex").unwrap_or(false),
            must_contain: text("mustContain"),
            must_not_contain: text("mustNotContain"),
            episode_filter: text("episodeFilter"),
            feeds: texts(field("affectedFeeds")),
            last_match: Date::from_rfc2822(&text("lastMatch")),
            ignore_days: int(field("ignoreDays")),
            is_smart: flag("smartFilter").unwrap_or(false),
            matched_episodes: texts(field("previouslyMatchedEpisodes")),
            add: match json.get("torrentParams") {
                Some(params) => AddOptions::from_json(params),
                None => older_options(json),
            },
        }
    }

    /// Of a rule from before qBittorrent 4.1. `None` if it has no name.
    pub fn from_old(fields: &BTreeMap<String, Stored>) -> Option<Self> {
        fn get<T: Setting + Default>(fields: &BTreeMap<String, Stored>, key: &str) -> T {
            fields.get(key).and_then(T::from_value).unwrap_or_default()
        }
        let text = |key| get::<String>(fields, key);
        let name = Some(text("name")).filter(|name| !name.is_empty())?;
        let save_path = clean_path(&text("save_path"));
        let last_match = fields.get("last_match");
        Some(Self {
            name,
            is_enabled: get(fields, "enabled"),
            priority: 0,
            uses_regex: get(fields, "use_regex"),
            must_contain: text("must_contain"),
            must_not_contain: text("must_not_contain"),
            episode_filter: text("episode_filter"),
            feeds: get(fields, "affected_feeds"),
            last_match: last_match
                .and_then(DateTime::from_value)
                .and_then(Date::from_stored)
                .or_else(|| Date::from_iso(&text("last_match"))),
            ignore_days: get(fields, "ignore_days"),
            is_smart: false,
            matched_episodes: Vec::new(),
            add: AddOptions {
                category: text("category_assigned"),
                stopped: match get::<i32>(fields, "add_paused") {
                    1 => Some(true),
                    2 => Some(false),
                    _ => None,
                },
                auto_tmm: (!save_path.as_str().is_empty()).then_some(false),
                save_path,
                ..AddOptions::default()
            },
        })
    }

    /// What `from_old` reads. It has no place for the rest of the rule.
    pub(crate) fn to_old(&self) -> BTreeMap<String, FileItem> {
        let text = |text: &str| FileItem::Text(text.to_owned());
        let stopped = match self.add.stopped {
            None => 0,
            Some(true) => 1,
            Some(false) => 2,
        };
        let fields = [
            ("name", text(&self.name)),
            ("must_contain", text(&self.must_contain)),
            ("must_not_contain", text(&self.must_not_contain)),
            ("save_path", text(self.add.save_path.as_str())),
            ("affected_feeds", FileItem::Texts(self.feeds.clone())),
            ("enabled", FileItem::Flag(self.is_enabled)),
            ("category_assigned", text(&self.add.category)),
            ("use_regex", FileItem::Flag(self.uses_regex)),
            ("add_paused", FileItem::Integer(stopped)),
            ("episode_filter", text(&self.episode_filter)),
            ("last_match", FileItem::Time(self.last_match.map(Date::to_stored))),
            ("ignore_days", FileItem::Integer(self.ignore_days)),
        ];
        fields.into_iter().map(|(name, item)| (name.to_owned(), item)).collect()
    }

    pub fn to_json(&self) -> Value {
        json!({
            "enabled": self.is_enabled,
            "priority": self.priority,
            "useRegex": self.uses_regex,
            "mustContain": self.must_contain,
            "mustNotContain": self.must_not_contain,
            "episodeFilter": self.episode_filter,
            "affectedFeeds": self.feeds,
            "lastMatch": self.last_match.map(|date| date.to_string()).unwrap_or_default(),
            "ignoreDays": self.ignore_days,
            "smartFilter": self.is_smart,
            "previouslyMatchedEpisodes": self.matched_episodes,
            // The next four are for older versions.
            "addPaused": self.add.stopped,
            "torrentContentLayout": self.add.content_layout.map(ContentLayout::as_str),
            "savePath": self.add.save_path.as_str(),
            "assignedCategory": self.add.category,
            "torrentParams": self.add.to_json(),
        })
    }

    /// `None` if the rule does not take the article, or else the episodes that it has seen then.
    pub(crate) fn matches(&self, article: &Article, smart: &SmartFilter) -> Option<Vec<String>> {
        if self.ignore_days > 0
            && let Some(last) = self.last_match
            && article.date < Some(last.plus_days(self.ignore_days))
        {
            return None;
        }
        let title = article.text(key::TITLE);
        let is_wanted = self.must_contain.is_empty() || self.contains(title, &self.must_contain);
        let is_unwanted = !self.must_not_contain.is_empty() && self.contains(title, &self.must_not_contain);
        if !is_wanted || is_unwanted || !self.has_episode(title) {
            return None;
        }
        self.new_episodes(title, smart)
    }

    /// Takes over the definition of another rule, but not what that one has downloaded.
    pub fn define_as(&mut self, other: &Self) {
        let matched_episodes = std::mem::take(&mut self.matched_episodes);
        *self = Self { last_match: self.last_match, matched_episodes, ..other.clone() };
    }

    /// How many days ago the rule took an article.
    pub fn days_since_match(&self) -> Option<i64> {
        self.last_match.map(|date| date.days_until(Date::now()))
    }

    /// Remembers what `matches` found.
    pub(crate) fn accept(&mut self, article: &Article, episodes: Vec<String>) {
        self.last_match = article.date;
        self.matched_episodes.extend(episodes);
    }

    fn contains(&self, title: &str, expression: &str) -> bool {
        if self.uses_regex {
            return find(expression, title).is_some();
        }
        // The order of the words does not matter. An alternative without words takes everything.
        let has = |word: &str| find(&wildcard_to_regex(word), title).is_some();
        expression.split('|').any(|words| words.split_whitespace().all(has))
    }

    /// The filter is a season and a list of episodes and ranges, such as `1x2;8-15;30-;`.
    fn has_episode(&self, title: &str) -> bool {
        if self.episode_filter.is_empty() {
            return true;
        }
        let Some(filter) = find(r"(^\d{1,4})x(.*;$)", &self.episode_filter) else { return false };
        let number = |digits: &str| digits.parse::<i32>().unwrap_or(0);
        let (season, episodes) = (&filter[1], &filter[2]);
        episodes.split(';').filter(|episode| !episode.is_empty()).any(|episode| {
            // Zeroes in front go, but a zero alone stays.
            let trimmed = episode.trim_start_matches('0');
            let episode = if trimmed.is_empty() { "0" } else { trimmed };
            let Some((first, last)) = episode.split_once('-') else {
                let single = format!(r"\b(?:s0?{season}[ -_\.]?e0?{episode}|{season}x0?{episode})(?:\D|\b)");
                return find(&single, title).is_some();
            };
            let theirs = find(r"\bs0?(\d{1,4})[ -_\.]?e(0?\d{1,4})(?:\D|\b)", title)
                .or_else(|| find(r"\b(\d{1,4})x(0?\d{1,4})(?:\D|\b)", title));
            let Some(theirs) = theirs else { return false };
            let (their_season, theirs) = (number(&theirs[1]), number(&theirs[2]));
            let is_season = their_season == number(season);
            if last.is_empty() {
                return is_season && theirs >= number(first) || their_season > number(season);
            }
            is_season && (number(first)..=number(last)).contains(&theirs)
        })
    }

    fn new_episodes(&self, title: &str, smart: &SmartFilter) -> Option<Vec<String>> {
        if !self.is_smart {
            return Some(Vec::new());
        }
        let episode = smart.episode(title)?;
        if !self.matched_episodes.contains(&episode) {
            return Some(vec![episode]);
        }
        let title = title.to_uppercase();
        let marks: Vec<&str> = ["-REPACK", "-PROPER"].into_iter().filter(|mark| title.contains(&mark[1..])).collect();
        let full = format!("{episode}{}", marks.concat());
        if !smart.takes_repacks || marks.is_empty() || self.matched_episodes.contains(&full) {
            return None;
        }
        let mut seen = vec![full];
        if marks.len() > 1 {
            // Neither alone is of use after both together.
            seen.extend(marks.iter().map(|mark| format!("{episode}{mark}")));
        }
        Some(seen)
    }
}

/// Of rules from before `torrentParams`.
fn older_options(json: &Map<String, Value>) -> AddOptions {
    let text = |key: &str| json.get(key).and_then(Value::as_str).unwrap_or_default();
    let flag = |key: &str| json.get(key).and_then(Value::as_bool);
    let save_path = clean_path(text("savePath"));
    let content_layout = if json.contains_key("torrentContentLayout") {
        let name = Some(text("torrentContentLayout")).filter(|name| !name.is_empty());
        name.map(|name| ContentLayout::parse(name).unwrap_or_default())
    } else {
        flag("createSubfolder")
            .map(|creates| if creates { ContentLayout::Original } else { ContentLayout::NoSubfolder })
    };
    AddOptions {
        category: text("assignedCategory").to_owned(),
        stopped: flag("addPaused"),
        auto_tmm: (!save_path.as_str().is_empty()).then_some(false),
        save_path,
        content_layout,
        ..AddOptions::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::EPISODE_FILTERS;

    fn smart() -> SmartFilter {
        SmartFilter::new(&EPISODE_FILTERS.iter().map(|filter| (*filter).to_owned()).collect::<Vec<_>>(), true)
    }

    #[test]
    fn episodes_have_one_name_however_they_are_written() {
        for (title, episode) in [
            ("Show S01E02 720p", Some("1x2")),
            ("Show_s1e02_720p", Some("1x2")),
            ("Show 01x02", Some("1x2")),
            ("Show 2026.12.01 720p", Some("2026.12.01")),
            ("Show 1-12-2026", Some("1-12-2026")),
            // Each pattern has to match whole words, at both ends.
            ("Shows01e02", None),
            ("Show s01e02x", None),
            ("Show a1x02", None),
            ("Show 1x02a", None),
            ("Show1-12-2026", None),
            ("Show 1-12-20267", None),
            ("Show 720p", None),
        ] {
            assert_eq!(smart().episode(title).as_deref(), episode, "{title}");
        }
    }

    #[test]
    fn a_known_episode_is_not_remembered_twice() {
        let mut rule = Rule::from_json(&Map::new(), "a");
        rule.is_smart = true;
        let mut take = |title: &str| {
            let new = rule.new_episodes(title, &smart());
            rule.matched_episodes.extend(new.clone().unwrap_or_default());
            new
        };
        assert_eq!(take("Show 720p"), None, "a title without an episode");
        assert_eq!(take("Show S01E01"), Some(vec!["1x1".to_owned()]));
        assert_eq!(take("Show 1x01"), None);
        let both = ["1x1-REPACK-PROPER", "1x1-REPACK", "1x1-PROPER"].map(str::to_owned);
        assert_eq!(take("Show S01E01 Proper Repack"), Some(both.to_vec()));
        assert_eq!(take("Show S01E01 REPACK"), None);
        assert_eq!(rule.matched_episodes, ["1x1", "1x1-REPACK-PROPER", "1x1-REPACK", "1x1-PROPER"]);
    }
}
