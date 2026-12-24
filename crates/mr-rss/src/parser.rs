//! Reads the articles of RSS and Atom feeds. Ported from upstream's `rss_parser.cpp`.

use std::collections::HashSet;
use std::sync::LazyLock;

use encoding_rs::{Encoding, UTF_8};
use regex::bytes::Regex;
use serde_json::Value;

use crate::article::{Article, key};
use crate::date::Date;
use crate::xml::{Element, Reader, Token};

/// What a feed says of itself. It stays from one download to the next.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Channel {
    pub title: String,
    pub last_build_date: String,
}

pub(crate) struct Parsed {
    pub channel: Channel,
    /// The last of the document comes first.
    pub articles: Vec<Article>,
    pub error: Option<String>,
}

/// Reads as much as it can. A feed that has not changed since `known` has no articles.
pub(crate) fn parse(data: &[u8], known: Channel, now: Date) -> Parsed {
    let text = decode(data);
    let mut parser = Parser { xml: Reader::new(&text), channel: known, articles: Vec::new(), ids: HashSet::new(), now };
    let found = parser.document();
    let Parser { xml, channel, mut articles, .. } = parser;
    articles.reverse();
    let error = xml.into_error().or_else(|| (!found).then(|| "Invalid RSS feed.".to_owned()));
    Parsed { channel, articles, error }
}

fn decode(data: &[u8]) -> String {
    static DECLARED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"^\s*<\?xml[^>]*\sencoding\s*=\s*["']([A-Za-z0-9._-]+)["']"#).expect("the pattern is valid")
    });
    let declared = DECLARED.captures(data).and_then(|found| Encoding::for_label(&found[1]));
    // A byte order mark counts more than the declaration.
    let (text, _, _) = declared.unwrap_or(UTF_8).decode(data);
    text.replace("\r\n", "\n").replace('\r', "\n")
}

struct Parser<'a> {
    xml: Reader<'a>,
    channel: Channel,
    articles: Vec<Article>,
    ids: HashSet<String>,
    now: Date,
}

impl Parser<'_> {
    /// Whether there is a feed.
    fn document(&mut self) -> bool {
        while let Some(root) = self.xml.next_child() {
            match root.name.as_str() {
                "rss" => {
                    while let Some(element) = self.xml.next_child() {
                        if element.name == "channel" {
                            self.channel("lastBuildDate", "item", |parser| parser.rss_article());
                            return true;
                        }
                        self.xml.skip();
                    }
                    return false;
                }
                "feed" => {
                    let base = root.attribute("xml:base").to_owned();
                    self.channel("updated", "entry", |parser| parser.atom_article(&base));
                    return true;
                }
                _ => self.xml.skip(),
            }
        }
        false
    }

    /// Reads to the end of the document. As in upstream, a title inside an image is one of the channel too.
    fn channel(&mut self, date: &str, article: &str, mut read_article: impl FnMut(&mut Self)) {
        loop {
            match self.xml.next() {
                Token::Start(element) if element.name == "title" => self.channel.title = self.xml.text(),
                Token::Start(element) if element.name == date => {
                    let text = self.xml.text();
                    if !text.is_empty() {
                        if self.channel.last_build_date == text {
                            return;
                        }
                        self.channel.last_build_date = text;
                    }
                }
                Token::Start(element) if element.name == article => read_article(self),
                Token::Stop => return,
                _ => {}
            }
        }
    }

    fn trimmed(&mut self) -> String {
        self.xml.text().trim().to_owned()
    }

    fn rss_article(&mut self) {
        let mut article = Article::default();
        let mut untyped_enclosure = String::new();
        loop {
            let element = match self.xml.next() {
                Token::Start(element) => element,
                Token::End(name) if name == "item" => break,
                Token::Stop => break,
                _ => continue,
            };
            match element.name.as_str() {
                "title" => article.set(key::TITLE, self.trimmed()),
                "enclosure" => match element.attribute("type") {
                    "application/x-bittorrent" => article.set(key::TORRENT_URL, element.attribute("url").to_owned()),
                    "" => element.attribute("url").clone_into(&mut untyped_enclosure),
                    _ => {}
                },
                "link" => {
                    let link = self.trimmed();
                    article.set(if is_magnet(&link) { key::TORRENT_URL } else { key::LINK }, link);
                }
                "description" => article.set(key::DESCRIPTION, self.xml.text_with_children()),
                "pubDate" => article.date = Date::from_feed(&self.xml.text(), self.now),
                "author" => article.set(key::AUTHOR, self.trimmed()),
                "guid" => article.set(key::ID, self.trimmed()),
                other => article.set(other, self.xml.text_with_children()),
            }
        }
        if article.text(key::TORRENT_URL).is_empty() && !untyped_enclosure.is_empty() {
            article.set(key::TORRENT_URL, untyped_enclosure);
        }
        self.add(article);
    }

    fn atom_article(&mut self, base: &str) {
        let mut article = Article::default();
        let mut has_content = false;
        loop {
            let element = match self.xml.next() {
                Token::Start(element) => element,
                Token::End(name) if name == "entry" => break,
                Token::Stop => break,
                _ => continue,
            };
            match element.name.as_str() {
                "title" => article.set(key::TITLE, self.trimmed()),
                "link" => {
                    let link = self.atom_link(&element);
                    if is_magnet(&link) {
                        article.set(key::TORRENT_URL, link);
                    } else {
                        article.set(key::LINK, format!("{base}{link}"));
                    }
                }
                "summary" | "content" if has_content => self.xml.skip(),
                "summary" | "content" => {
                    let text = self.xml.text_with_children().trim().to_owned();
                    if !text.is_empty() {
                        article.set(key::DESCRIPTION, text);
                        has_content = true;
                    }
                }
                "updated" => article.date = Some(Date::from_iso(self.xml.text().trim()).unwrap_or(self.now)),
                "author" => {
                    while let Some(part) = self.xml.next_child() {
                        if part.name == "name" {
                            let name = self.trimmed();
                            article.set(key::AUTHOR, name);
                        } else {
                            self.xml.skip();
                        }
                    }
                }
                "id" => article.set(key::ID, self.trimmed()),
                other => article.set(other, self.xml.text_with_children()),
            }
        }
        self.add(article);
    }

    fn atom_link(&mut self, element: &Element) -> String {
        if element.attributes.is_empty() { self.trimmed() } else { element.attribute("href").to_owned() }
    }

    /// Drops an article that nothing identifies, or that has the ID of another one.
    fn add(&mut self, mut article: Article) {
        if article.text(key::TORRENT_URL).is_empty() {
            let link = article.fields.get(key::LINK).cloned().unwrap_or(Value::Null);
            article.fields.insert(key::TORRENT_URL.to_owned(), link);
        }
        let names = [key::ID, key::TORRENT_URL, key::TITLE];
        let Some(id) = names.into_iter().map(|name| article.text(name)).find(|text| !text.is_empty()) else { return };
        let id = id.to_owned();
        if self.ids.insert(id.clone()) {
            article.set(key::ID, id);
            self.articles.push(article);
        }
    }
}

fn is_magnet(link: &str) -> bool {
    link.get(..7).is_some_and(|start| start.eq_ignore_ascii_case("magnet:"))
}
