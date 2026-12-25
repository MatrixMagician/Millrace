//! Reads the description of an RSS article into text with a few styles, links and images. Everything else is left out.
//! Ported from `RSSWidget::renderArticle` in upstream's `rsswidget.cpp`, which leaves the reading to Qt.

use std::sync::LazyLock;

use mr_rss::html_entity;
use pcre2::bytes::{Captures, Regex, RegexBuilder};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Style {
    pub is_bold: bool,
    pub is_italic: bool,
    pub is_underlined: bool,
    pub is_struck: bool,
    pub is_monospace: bool,
    pub is_heading: bool,
    pub link: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Piece {
    Text(String, Style),
    /// Its address, and that of the link around it.
    Image(String, Option<String>),
}

/// Reads a description, which may be HTML or plain text with BBCode. `link` is that of the article.
pub fn read(description: &str, link: &str) -> Vec<Piece> {
    let mut reader = Reader { origin: origin(link), ..Reader::default() };
    if might_be_html(description) {
        reader.read(description);
    } else {
        reader.read(&format!("<pre>{}</pre>", from_bbcode(description)));
    }
    reader.pieces
}

/// The scheme and the host of an address, such as `http://a.example`.
fn origin(link: &str) -> Option<(String, String)> {
    let (scheme, rest) = link.split_once("://")?;
    let host = rest.split(['/', '?', '#']).next().filter(|host| !host.is_empty())?;
    Some((scheme.to_owned(), host.to_owned()))
}

/// The tags that Qt knows.
const KNOWN_TAGS: &[&str] = &[
    "a",
    "address",
    "b",
    "big",
    "blockquote",
    "body",
    "br",
    "caption",
    "center",
    "cite",
    "code",
    "dd",
    "dfn",
    "div",
    "dl",
    "dt",
    "em",
    "font",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "head",
    "hr",
    "html",
    "i",
    "img",
    "kbd",
    "li",
    "link",
    "meta",
    "nobr",
    "ol",
    "p",
    "pre",
    "qt",
    "s",
    "samp",
    "script",
    "small",
    "span",
    "strong",
    "style",
    "sub",
    "sup",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "title",
    "tr",
    "tt",
    "u",
    "ul",
    "var",
];

/// `Qt::mightBeRichText`, which looks at the first tag of the first line only.
fn might_be_html(text: &str) -> bool {
    let mut text = text.trim_start();
    if text.starts_with("<?xml") {
        text = text.split_once("?>").map_or("", |(_, rest)| rest.trim_start());
    }
    if text.get(..5).is_some_and(|start| start.eq_ignore_ascii_case("<!doc")) {
        return true;
    }
    let end = text.find(['<', '\n']).unwrap_or(text.len());
    if text[..end].contains("&lt;") {
        return true;
    }
    let Some((tag, _)) = text[end..].strip_prefix('<').and_then(|rest| rest.split_once('>')) else { return false };
    let tag = tag.trim_start_matches(|letter: char| letter == '!' || letter.is_whitespace());
    let (name, rest) = tag.split_at(tag.find(|letter: char| !letter.is_alphanumeric()).unwrap_or(tag.len()));
    let ends_well = rest.is_empty() || rest == "/" || rest.starts_with(char::is_whitespace);
    ends_well && KNOWN_TAGS.contains(&name.to_lowercase().as_str())
}

/// Makes the tag for what a pattern found.
type ToTag = fn(&Captures) -> String;

/// Makes tags of the BBCode that upstream knows. Colors and sizes do not show, so they only go.
fn from_bbcode(text: &str) -> String {
    static CODES: LazyLock<Vec<(Regex, ToTag)>> = LazyLock::new(|| {
        fn part(found: &Captures, index: usize) -> String {
            found.get(index).map_or(String::new(), |part| String::from_utf8_lossy(part.as_bytes()).into_owned())
        }
        let codes: [(&str, ToTag); 5] = [
            (r"\[img\](.+?)\[/img\]", |found| format!("<img src=\"{}\">", part(found, 1))),
            (r#"\[url=("?)(.+?)\1\]"#, |found| format!("<a href=\"{}\">", part(found, 2))),
            (r"\[/url\]", |_| "</a>".to_owned()),
            (r"\[(/?)([bius])\]", |found| format!("<{}{}>", part(found, 1), part(found, 2))),
            (r"\[/?(?:color|size)(?:=[^\]]*)?\]", |_| String::new()),
        ];
        let compile = |pattern: &str| RegexBuilder::new().caseless(true).utf(true).build(pattern);
        codes.into_iter().map(|(pattern, tag)| (compile(pattern).expect("the pattern is valid"), tag)).collect()
    });
    CODES.iter().fold(text.to_owned(), |text, (code, tag)| replace(&text, code, tag))
}

fn replace(text: &str, pattern: &Regex, with: &dyn Fn(&Captures) -> String) -> String {
    let (mut replaced, mut end) = (String::new(), 0);
    for found in pattern.captures_iter(text.as_bytes()).flatten() {
        let Some(whole) = found.get(0) else { continue };
        replaced.push_str(&text[end..whole.start()]);
        replaced.push_str(&with(&found));
        end = whole.end();
    }
    replaced + &text[end..]
}

/// Replaces the entities. What is none stays as it is.
pub fn decode(text: &str) -> String {
    let mut decoded = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('&') {
        decoded.push_str(before);
        // No entity is longer than this.
        let end = after.bytes().take(10).position(|byte| byte == b';');
        let entity = end.and_then(|end| Some((resolve(&after[..end])?, end)));
        if let Some((letters, end)) = entity {
            decoded.push_str(&letters);
            rest = &after[end + 1..];
        } else {
            decoded.push('&');
            rest = after;
        }
    }
    decoded + rest
}

fn resolve(name: &str) -> Option<String> {
    let Some(number) = name.strip_prefix('#') else {
        let basic = match name {
            "amp" => "&",
            "lt" => "<",
            "gt" => ">",
            "quot" => "\"",
            "apos" => "'",
            _ => html_entity(name)?,
        };
        return Some(basic.to_owned());
    };
    let code = match number.strip_prefix(['x', 'X']) {
        Some(digits) => u32::from_str_radix(digits, 16),
        None => number.parse(),
    };
    char::from_u32(code.ok()?).filter(|letter| *letter != '\0').map(String::from)
}

#[derive(Default)]
struct Reader {
    origin: Option<(String, String)>,
    pieces: Vec<Piece>,
    /// The open tags that matter, each with the style before it.
    open: Vec<(String, Style)>,
    style: Style,
    /// The number of the next entry for each open list. `None` for one with dots.
    lists: Vec<Option<u32>>,
    /// How many line ends the text ends with. The start counts as an empty line.
    line_ends: Option<usize>,
    needs_space: bool,
}

impl Reader {
    fn read(&mut self, html: &str) {
        let mut rest = html;
        while let Some(start) = rest.find('<') {
            self.text(&decode(&rest[..start]));
            rest = &rest[start..];
            if let Some(comment) = rest.strip_prefix("<!--") {
                rest = comment.split_once("-->").map_or("", |(_, rest)| rest);
                continue;
            }
            let is_tag = rest[1..].starts_with(|letter: char| letter.is_ascii_alphabetic() || "/!?".contains(letter));
            let Some(end) = tag_end(rest).filter(|_| is_tag) else {
                self.text("<");
                rest = &rest[1..];
                continue;
            };
            let tag = &rest[1..end];
            rest = &rest[end + 1..];
            if let Some(name) = self.tag(tag) {
                // The content of these is no text.
                let close = format!("</{name}");
                let found = rest.to_ascii_lowercase().find(&close);
                rest = found.map_or("", |start| &rest[start..]);
            }
        }
        self.text(&decode(rest));
        while let Some(Piece::Text(text, _)) = self.pieces.last_mut() {
            text.truncate(text.trim_end().len());
            if !text.is_empty() {
                break;
            }
            self.pieces.pop();
        }
    }

    /// Returns the name of a tag whose content has to be skipped.
    fn tag(&mut self, tag: &str) -> Option<&'static str> {
        let (is_end, tag) = tag.strip_prefix('/').map_or((false, tag), |tag| (true, tag));
        let end = tag.find(|letter: char| !letter.is_ascii_alphanumeric()).unwrap_or(tag.len());
        let (name, attributes) = (tag[..end].to_ascii_lowercase(), &tag[end..]);
        let name = name.as_str();
        match name {
            "script" | "style" | "head" | "title" | "iframe" | "object" if !is_end => {
                return ["script", "style", "head", "title", "iframe", "object"]
                    .into_iter()
                    .find(|known| *known == name);
            }
            "br" => return self.end_line(None),
            "img" => {
                let source = attribute(attributes, "src").and_then(|source| self.absolute(&source));
                if let Some(source) = source.filter(|source| is_web(source)) {
                    self.space();
                    self.pieces.push(Piece::Image(source, self.style.link.clone()));
                    self.line_ends = Some(0);
                }
                return None;
            }
            "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "blockquote" | "pre" | "table" => self.break_to(2),
            "ul" | "ol" => {
                // A list in a list has no empty line around it.
                self.break_to(if self.lists.is_empty() || is_end && self.lists.len() == 1 { 2 } else { 1 });
                if is_end {
                    self.lists.pop();
                } else {
                    self.lists.push((name == "ol").then_some(1));
                }
            }
            "div" | "li" | "tr" | "dd" | "dt" | "dl" | "hr" | "center" | "address" => self.break_to(1),
            "td" | "th" => self.needs_space = true,
            _ => {}
        }
        if name == "li" && !is_end {
            let depth = self.lists.len().saturating_sub(1);
            let mark = match self.lists.last_mut() {
                Some(Some(number)) => {
                    *number += 1;
                    format!("{}. ", *number - 1)
                }
                _ => "\u{2022} ".to_owned(),
            };
            self.push(&format!("{}{mark}", "    ".repeat(depth)));
        }
        if is_end {
            if let Some(index) = self.open.iter().rposition(|(open, _)| open == name) {
                self.style = self.open.swap_remove(index).1;
                self.open.truncate(index);
            }
            return None;
        }
        let mut style = self.style.clone();
        match name {
            "b" | "strong" | "th" => style.is_bold = true,
            "i" | "em" | "cite" | "var" | "dfn" | "address" => style.is_italic = true,
            "u" | "ins" => style.is_underlined = true,
            "s" | "del" | "strike" => style.is_struck = true,
            "pre" | "code" | "tt" | "kbd" | "samp" => style.is_monospace = true,
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => style.is_heading = true,
            "a" => style.link = attribute(attributes, "href").and_then(|link| self.absolute(&link)),
            _ => return None,
        }
        // A space before the tag does not belong to it.
        self.space();
        self.open.push((name.to_owned(), std::mem::replace(&mut self.style, style)));
        None
    }

    fn end_line(&mut self, most: Option<usize>) -> Option<&'static str> {
        let ends = self.line_ends.unwrap_or(2);
        if most.is_none_or(|most| ends < most) {
            self.push("\n");
        }
        None
    }

    /// Makes sure that the text ends with this many line ends.
    fn break_to(&mut self, count: usize) {
        self.needs_space = false;
        while self.line_ends.unwrap_or(2) < count {
            self.push("\n");
        }
    }

    fn text(&mut self, text: &str) {
        if self.open.iter().any(|(name, _)| name == "pre") {
            return self.push(&text.replace('\r', ""));
        }
        // A space that must not break is one of the text.
        let is_space = |letter: char| letter.is_ascii_whitespace();
        for (index, word) in text.split(is_space).enumerate() {
            self.needs_space |= index > 0;
            if !word.is_empty() {
                self.space();
                self.push(word);
            }
        }
    }

    /// Any number of spaces and line ends are one space, and none at the start of a line.
    fn space(&mut self) {
        if std::mem::take(&mut self.needs_space) && self.line_ends == Some(0) {
            self.push(" ");
        }
    }

    fn push(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let ends = text.len() - text.trim_end_matches('\n').len();
        let before = if ends == text.len() { self.line_ends.unwrap_or(2) } else { 0 };
        self.line_ends = Some(before + ends);
        if ends > 0 {
            self.needs_space = false;
        }
        match self.pieces.last_mut() {
            Some(Piece::Text(last, style)) if *style == self.style => last.push_str(text),
            _ => self.pieces.push(Piece::Text(text.to_owned(), self.style.clone())),
        }
    }

    /// `None` for what leads nowhere, or to something that a feed must not open.
    fn absolute(&self, address: &str) -> Option<String> {
        let address = address.trim();
        let scheme = address.split_once(':').map(|(scheme, _)| scheme).filter(|scheme| {
            scheme.starts_with(|letter: char| letter.is_ascii_alphabetic())
                && scheme.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"+-.".contains(&byte))
        });
        if let Some(scheme) = scheme {
            let is_safe = ["http", "https", "ftp", "magnet", "mailto"].contains(&scheme.to_ascii_lowercase().as_str());
            return is_safe.then(|| address.to_owned());
        }
        let (scheme, host) = self.origin.as_ref().filter(|_| !address.is_empty() && !address.starts_with('#'))?;
        // Upstream loses the path of these.
        if let Some(rest) = address.strip_prefix("//") {
            return Some(format!("{scheme}://{rest}"));
        }
        Some(format!("{scheme}://{host}/{}", address.strip_prefix('/').unwrap_or(address)))
    }
}

pub fn is_web(address: &str) -> bool {
    let scheme = address.split_once("://").map(|(scheme, _)| scheme.to_ascii_lowercase());
    matches!(scheme.as_deref(), Some("http" | "https"))
}

/// Where the tag ends. A `>` in quotes is part of an attribute.
fn tag_end(html: &str) -> Option<usize> {
    let (mut quote, mut is_value) = (None, false);
    for (index, byte) in html.bytes().enumerate() {
        match (quote, byte) {
            (Some(open), _) if open == byte => quote = None,
            (Some(_), _) => {}
            (None, b'"' | b'\'') if is_value => quote = Some(byte),
            (None, b'>') => return Some(index),
            _ => {}
        }
        if !byte.is_ascii_whitespace() {
            is_value = byte == b'=';
        }
    }
    // A quote that never ends.
    html.find('>')
}

fn attribute(attributes: &str, wanted: &str) -> Option<String> {
    let mut rest = attributes;
    loop {
        rest = rest.trim_start_matches(|letter: char| letter.is_whitespace() || letter == '/');
        if rest.is_empty() {
            return None;
        }
        let end = rest.find(|letter: char| letter.is_whitespace() || letter == '=').unwrap_or(rest.len());
        let name = &rest[..end];
        rest = rest[end..].trim_start();
        let mut value = "";
        if let Some(after) = rest.strip_prefix('=') {
            let after = after.trim_start();
            let quoted = after.chars().next().filter(|quote| "\"'".contains(*quote));
            (value, rest) = match quoted.and_then(|quote| after[1..].split_once(quote)) {
                Some(parts) => parts,
                None => after.split_at(after.find(char::is_whitespace).unwrap_or(after.len())),
            };
        }
        if name.eq_ignore_ascii_case(wanted) {
            return Some(decode(value));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINK: &str = "https://a.example/news/1?page=2";

    fn text(html: &str) -> String {
        let pieces = read(html, LINK).into_iter();
        pieces.map(|piece| if let Piece::Text(text, _) = piece { text } else { "[image]".to_owned() }).collect()
    }

    #[test]
    fn blocks_and_spaces() {
        assert_eq!(text("<p>One\n  two</p>\n<p>three<br>four</p>"), "One two\n\nthree\nfour");
        assert_eq!(text("<div>a</div><div><div>b </div> c</div>"), "a\nb\nc");
        assert_eq!(text("<ol><li>a<ul><li>b</ul><li>c</ol>end"), "1. a\n    \u{2022} b\n2. c\n\nend");
        assert_eq!(text("<table><tr><td>a<td>b<tr><td>c</table>"), "a b\nc");
        assert_eq!(text("<pre>a\n  b</pre>"), "a\n  b");
        assert_eq!(text("<b>a</b> <i>b</i>c"), "a bc");
    }

    #[test]
    fn styles_end_with_their_tags() {
        let pieces = read("<b>a<i>b</b>c</i><h1>d</h1>", LINK);
        let bold = Style { is_bold: true, ..Style::default() };
        let both = Style { is_italic: true, ..bold.clone() };
        let heading = Style { is_heading: true, ..Style::default() };
        assert_eq!(pieces[..2], [Piece::Text("a".to_owned(), bold), Piece::Text("b".to_owned(), both)]);
        assert_eq!(pieces[2], Piece::Text("c\n\n".to_owned(), Style::default()));
        assert_eq!(pieces[3], Piece::Text("d".to_owned(), heading));
        let link = Style { link: Some("http://b/".to_owned()), ..Style::default() };
        let expected = [Piece::Text("a ".to_owned(), Style::default()), Piece::Text("b".to_owned(), link)];
        assert_eq!(read("<p>a <a href='http://b/'>b</a>", LINK), expected);
    }

    #[test]
    fn what_a_feed_must_not_do() {
        assert_eq!(text("<p>a<script>if (1 < 2) x('<b>');</script><style>p {}</style>b<!-- <p> -->c"), "abc");
        for link in ["javascript:x()", "file:///etc/passwd", "data:text/html,x", "#top", ""] {
            assert_eq!(read(&format!("<a href='{link}'>a"), LINK), [Piece::Text("a".to_owned(), Style::default())]);
        }
        assert!(read("<p><img src='file:///etc/passwd'><img src='data:x'><img>", LINK).is_empty());
    }

    #[test]
    fn links_and_images_become_absolute() {
        for (address, expected) in [
            ("/x.png", "https://a.example/x.png"),
            ("x.png", "https://a.example/x.png"),
            ("//b.example/x.png", "https://b.example/x.png"),
            ("http://c.example/?a=1&amp;b=2", "http://c.example/?a=1&b=2"),
        ] {
            let html = format!("<a class=x HREF = \"{address}\"><img alt='>' src='{address}'/></a>");
            assert_eq!(read(&html, LINK), [Piece::Image(expected.to_owned(), Some(expected.to_owned()))]);
        }
        assert!(read("<img src='/x.png'>", "").is_empty());
    }

    #[test]
    fn plain_text_and_bbcode() {
        assert_eq!(text("a < b\n  [size=3]c[/size]"), "a < b\n  c");
        let pieces = read("[url=\"http://b/\"]x[/URL] [B]y[/b] [img]http://b/i[/img]", LINK);
        let plain = Style { is_monospace: true, ..Style::default() };
        let link = Style { link: Some("http://b/".to_owned()), ..plain.clone() };
        let bold = Style { is_bold: true, ..plain.clone() };
        let expected = [
            Piece::Text("x".to_owned(), link),
            Piece::Text(" ".to_owned(), plain.clone()),
            Piece::Text("y".to_owned(), bold),
            Piece::Text(" ".to_owned(), plain),
            Piece::Image("http://b/i".to_owned(), None),
        ];
        assert_eq!(pieces, expected);
    }

    #[test]
    fn broken_html_and_entities() {
        assert_eq!(text("<p>&eacute;&#65;&#x42; &amp;lt; &nope; & &#0; 1 < 2 <"), "éAB &lt; &nope; & &#0; 1 < 2 <");
        assert_eq!(text("<p>é&日本語本語; <a href=\"x>y"), "é&日本語本語; y");
        assert_eq!(text(""), "");
    }

    #[test]
    fn html_is_told_from_text_as_in_qt() {
        for html in ["<p>a", "a <br/> b", "<!DOCTYPE html>", "<?xml version='1'?> <b>x", "a &lt;b", "<a href='x'>"] {
            assert!(might_be_html(html), "{html}");
        }
        for text in ["", "a", "1 < 2 > 1", "<unknown>", "first\n<b>second</b>", "<a@b.example>", "<b"] {
            assert!(!might_be_html(text), "{text}");
        }
    }
}
