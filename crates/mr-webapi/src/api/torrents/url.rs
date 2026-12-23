//! URLs as `QUrl` reads, compares and shows them. A URL standard for browsers would add slashes and
//! drop ports, and so miss trackers and web seeds that the user names.

use std::fmt;
use std::net::Ipv6Addr;

use percent_encoding::percent_decode;

use crate::api::parse;

/// Two URLs are equal if they look the same to the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Url(String);

impl Url {
    /// Reads what a user types and repairs it.
    pub fn parse(text: &str) -> Option<Self> {
        read(text, false).map(Self)
    }

    /// Refuses characters that a URL has to escape.
    pub fn parse_strict(text: &str) -> Option<Self> {
        read(text, true).map(Self)
    }

    pub fn scheme(&self) -> &str {
        self.0.split_once(':').map_or("", |(scheme, _)| scheme)
    }
}

impl fmt::Display for Url {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// `QUrl::fromPercentEncoding` after `QString::toLatin1`
pub fn decode_percent(text: &str) -> String {
    percent_decode(&parse::to_latin1(text)).decode_utf8_lossy().into_owned()
}

fn read(text: &str, strict: bool) -> Option<String> {
    if text.is_empty() {
        return None;
    }
    let mut url = String::new();
    let first_part = text.split(['/', '?', '#']).next().unwrap_or_default();
    let mut rest = text;
    if let Some((scheme, after)) = first_part.find(':').map(|colon| (&text[..colon], &text[colon + 1..])) {
        let is_valid = |c: char| c.is_ascii_alphanumeric() || "+-.".contains(c);
        if !scheme.starts_with(|c: char| c.is_ascii_alphabetic()) || !scheme.chars().all(is_valid) {
            return None;
        }
        url = scheme.to_ascii_lowercase() + ":";
        rest = after;
    }
    if let Some(after) = rest.strip_prefix("//") {
        let end = after.find(['/', '?', '#']).unwrap_or(after.len());
        url += "//";
        url += &authority(&after[..end], strict)?;
        rest = &after[end..];
    }
    Some(url + &clean(rest, strict)?)
}

fn authority(text: &str, strict: bool) -> Option<String> {
    let (user, server) = match text.rsplit_once('@') {
        Some((user, server)) => (clean(user, strict)? + "@", server),
        None => (String::new(), text),
    };
    let (name, port) = match server.rsplit_once(':').filter(|(_, port)| !port.contains(']')) {
        Some((name, port)) => (name, port),
        None => (server, ""),
    };
    let port = match port {
        "" => String::new(),
        _ if !port.bytes().all(|byte| byte.is_ascii_digit()) => return None,
        _ => format!(":{}", port.parse::<u16>().ok()?),
    };
    Some(user + &host(name, strict)? + &port)
}

fn host(text: &str, strict: bool) -> Option<String> {
    if let Some(address) = text.strip_prefix('[') {
        let address = address.strip_suffix(']')?;
        let (address, zone) = address.find('%').map_or((address, ""), |at| address.split_at(at));
        return Some(format!("[{}{zone}]", address.parse::<Ipv6Addr>().ok()?));
    }
    if strict && text.contains('%') {
        return None;
    }
    let name = percent_decode(text.as_bytes()).decode_utf8().ok()?.to_lowercase();
    if let Some(address) = mr_net::parse_ipv4(&name) {
        return Some(address.to_string());
    }
    let is_label = |label: &str| {
        let is_valid = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_' || !c.is_ascii();
        !label.is_empty() && !label.starts_with('-') && !label.ends_with('-') && label.chars().all(is_valid)
    };
    let labels = name.strip_suffix('.').unwrap_or(&name);
    (name.is_empty() || labels.split('.').all(is_label)).then_some(name)
}

/// Decodes every escape that is safe to show and escapes what must not appear.
fn clean(text: &str, strict: bool) -> Option<String> {
    let escaped = |text: &str| {
        let digits = text.strip_prefix('%').and_then(|digits| digits.get(..2));
        digits.is_some_and(|digits| digits.bytes().all(|byte| byte.is_ascii_hexdigit()))
    };
    let is_bad = |c: char| c.is_ascii_control() || "\"<>\\^`{|}".contains(c);
    let has_stray_percent = text.match_indices('%').any(|(at, _)| !escaped(&text[at..]));
    if strict && (has_stray_percent || text.contains(|c| c == ' ' || is_bad(c))) {
        return None;
    }
    let mut clean = String::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if c == '%' && !has_stray_percent {
            let run = rest.as_bytes().chunks(3).take_while(|chunk| chunk.len() == 3 && chunk[0] == b'%').count() * 3;
            let bytes: Vec<u8> = percent_decode(&rest.as_bytes()[..run]).collect();
            show(&bytes, &mut clean);
            rest = &rest[run..];
            continue;
        }
        if c == '%' || is_bad(c) {
            clean += &format!("%{:02X}", u32::from(c));
        } else {
            clean.push(c);
        }
        rest = &rest[c.len_utf8()..];
    }
    Some(clean)
}

fn show(bytes: &[u8], out: &mut String) {
    let escape = |bytes: &[u8]| bytes.iter().map(|byte| format!("%{byte:02X}")).collect::<String>();
    for chunk in bytes.utf8_chunks() {
        for c in chunk.valid().chars() {
            if !c.is_ascii() || c.is_ascii_alphanumeric() || "-._~ ".contains(c) {
                out.push(c);
            } else {
                out.push_str(&escape(c.encode_utf8(&mut [0; 4]).as_bytes()));
            }
        }
        out.push_str(&escape(chunk.invalid()));
    }
}

/// The expected values come from Qt 6.8.
#[cfg(test)]
mod tests {
    use super::{Url, decode_percent};

    #[test]
    fn urls_look_like_qts() {
        // The text, how it looks after repair, and whether it was right without.
        for (text, shown, strict) in [
            ("http://host", "http://host", true),
            ("HTTP://HoSt:080/Path", "http://host:80/Path", true),
            ("http://host:/a", "http://host/a", true),
            ("http://host/a b", "http://host/a b", false),
            ("http://host/a%20b", "http://host/a b", true),
            ("http://host/a%2520b", "http://host/a%2520b", true),
            ("http://host/a%2fb%41%7e", "http://host/a%2FbA~", true),
            ("http://host/a%zz%20b", "http://host/a%25zz%2520b", false),
            ("http://host/%", "http://host/%25", false),
            ("http://host/a|b\"\u{1}", "http://host/a%7Cb%22%01", false),
            ("http://host/%C3%A4%ff", "http://host/ä%FF", true),
            ("http://host/?q=%2B+[]#x#y", "http://host/?q=%2B+[]#x#y", true),
            ("http://user:pa%3Ass@host/x", "http://user:pa%3Ass@host/x", true),
            ("http://ho%41st/", "http://hoast/", false),
            ("http://1.2.3/x", "http://1.2.0.3/x", true),
            ("http://999.1.1.1/", "http://999.1.1.1/", true),
            ("http://[2001:DB8::0:1]:8/x", "http://[2001:db8::1]:8/x", true),
            ("http://[fe80::1%25eth0]/", "http://[fe80::1%25eth0]/", true),
            ("http://ho_st./x", "http://ho_st./x", true),
            ("http:///a", "http:///a", true),
            ("udp://tracker:80", "udp://tracker:80", true),
            ("magnet:?xt=a", "magnet:?xt=a", true),
            ("not a url", "not a url", false),
            ("relative", "relative", true),
        ] {
            assert_eq!(Url::parse(text).map(|url| url.to_string()).as_deref(), Some(shown), "{text}");
            let expected = strict.then_some(shown);
            assert_eq!(Url::parse_strict(text).map(|url| url.to_string()).as_deref(), expected, "strict {text}");
        }
        for text in [
            "",
            ":",
            ":80",
            "1http://a/",
            "a b://c",
            " http://host/",
            "http://a b/",
            "http://host:x/",
            "http://host:65536/",
            "http://h:+80/",
            "http://[::1/x",
            "http://[1.2.3.4]/",
            "http://-host/",
            "http://a..b/",
            "http://ho*st/",
            "http://%/a",
        ] {
            assert_eq!(Url::parse(text), None, "{text}");
        }
    }

    #[test]
    fn percent_encoding() {
        for (text, expected) in
            [("a%20b+c", "a b+c"), ("a%C3%A4", "aä"), ("a%E4", "a\u{fffd}"), ("%4", "%4"), ("\u{65e5}", "?")]
        {
            assert_eq!(decode_percent(text), expected, "{text}");
        }
    }
}
