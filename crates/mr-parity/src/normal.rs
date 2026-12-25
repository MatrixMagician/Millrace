//! What may differ between two runs. Everything that these tables do not name must be equal.

use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::http::Response;
use crate::names::Names;

/// What a volatile value looks like. A value that does not look like this stays, so the comparison shows it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Integer,
    /// An integer or a fraction. Upstream never writes a whole number with a decimal point.
    Number,
    /// An integer that is 0 as long as nothing has been transferred.
    Traffic,
    /// A ratio as a text, or `-`.
    Ratio,
    /// Seconds or milliseconds since 1970. 0 and -1 mean "never" and are not volatile.
    Time,
    /// Seconds until something happens. 8640000 means "never" and is not volatile.
    Eta,
    Text,
    /// A text of digits.
    Digits,
    /// `qbt_` and 28 characters.
    ApiKey,
}

/// Volatile fields by name, in every answer.
const VOLATILE: &[(&str, Kind)] = &[
    ("added_on", Kind::Time),
    ("addition_date", Kind::Time),
    ("alltime_dl", Kind::Traffic),
    ("alltime_ul", Kind::Traffic),
    ("apiKey", Kind::ApiKey),
    ("average_time_queue", Kind::Integer),
    ("boost", Kind::Text),
    ("completion_date", Kind::Time),
    ("completion_on", Kind::Time),
    ("dl_info_speed", Kind::Integer),
    ("dl_speed", Kind::Integer),
    ("dl_speed_avg", Kind::Integer),
    ("dlspeed", Kind::Integer),
    ("eta", Kind::Eta),
    ("free_space_on_disk", Kind::Integer),
    ("global_ratio", Kind::Ratio),
    ("last_access_date", Kind::Time),
    ("last_activity", Kind::Time),
    ("last_modification_date", Kind::Time),
    ("last_seen", Kind::Time),
    ("launch_time", Kind::Time),
    ("libtorrent", Kind::Text),
    ("min_announce", Kind::Time),
    ("next_announce", Kind::Time),
    ("openssl", Kind::Text),
    ("peer_id_client", Kind::Text),
    ("popularity", Kind::Number),
    ("qt", Kind::Text),
    ("queued_io_jobs", Kind::Integer),
    ("reannounce", Kind::Integer),
    ("seeding_time", Kind::Integer),
    ("seen_complete", Kind::Time),
    ("time_active", Kind::Integer),
    ("time_elapsed", Kind::Integer),
    ("timestamp", Kind::Time),
    ("total_buffers_size", Kind::Integer),
    ("up_info_speed", Kind::Integer),
    ("up_speed", Kind::Integer),
    ("up_speed_avg", Kind::Integer),
    ("upspeed", Kind::Integer),
    ("web_ui_api_key", Kind::ApiKey),
    ("zlib", Kind::Text),
];

/// Also volatile in steps that are marked `in_transit`.
const IN_TRANSIT: &[(&str, Kind)] = &[
    ("amount_left", Kind::Integer),
    ("availability", Kind::Number),
    ("completed", Kind::Integer),
    ("contribution", Kind::Number),
    ("dl_info_data", Kind::Integer),
    ("downloaded", Kind::Integer),
    ("downloaded_session", Kind::Integer),
    ("files", Kind::Text),
    ("pieces_have", Kind::Integer),
    ("progress", Kind::Number),
    ("relevance", Kind::Number),
    ("total_downloaded", Kind::Integer),
    ("total_downloaded_session", Kind::Integer),
    ("total_wasted", Kind::Integer),
    ("total_wasted_session", Kind::Integer),
];

/// Volatile fields of one endpoint only. An empty name is the whole answer.
const VOLATILE_AT: &[(&str, &str, Kind)] = &[
    ("app/getDirectoryContent", "creation_date", Kind::Time),
    ("app/getFreeSpaceAtPath", "", Kind::Digits),
    ("log/main", "id", Kind::Integer),
    ("log/peers", "id", Kind::Integer),
    ("rss/items", "uid", Kind::Text),
    ("search/start", "id", Kind::Integer),
    ("search/status", "id", Kind::Integer),
    ("torrentcreator/addTask", "taskID", Kind::Text),
    ("torrentcreator/status", "taskID", Kind::Text),
    ("torrentcreator/status", "timeAdded", Kind::Time),
    ("torrentcreator/status", "timeFinished", Kind::Time),
    ("torrentcreator/status", "timeStarted", Kind::Time),
];

/// Answers with a torrent that the program has just made. It holds the time and the name of the program.
const NEW_TORRENTS: &[&str] = &["torrentcreator/torrentFile"];

/// Lists without an order, because upstream fills them from a hash table or a directory. `*` is any name.
const UNORDERED: &[(&str, &str)] = &[
    ("app/getDirectoryContent", ""),
    ("rss/items", "/*"),
    ("search/plugins", ""),
    ("search/status", "/plugins"),
    ("sync/maindata", "/categories_removed"),
    ("sync/maindata", "/tags"),
    ("sync/maindata", "/tags_removed"),
    ("sync/maindata", "/torrents_removed"),
    ("sync/maindata", "/trackers/*"),
    ("sync/maindata", "/trackers_removed"),
    ("torrents/add", "/added_torrent_ids"),
    ("torrents/info", ""),
    ("torrents/parseMetadata", ""),
];

/// Lists of network interfaces and addresses, which only have those of the loopback interface in common.
const INTERFACES: &[&str] = &["app/networkInterfaceAddressList", "app/networkInterfaceList"];
const LOOPBACK: &[&str] = &["lo", "127.0.0.1", "::1"];

/// Answers that only hold what has changed since the last one. A volatile field may or may not have.
const PARTIAL: &[&str] = &["sync/maindata", "sync/torrentPeers"];

/// Fields that Millrace adds, from section 6.10 of the specification.
const ADDED: &[(&str, &str)] = &[("app/buildInfo", "millrace")];

/// The headers that every answer has by default. The transcript only says that they are there.
const STANDARD_HEADERS: &[(&str, &str)] = &[
    (
        "content-security-policy",
        "default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; script-src 'self' 'unsafe-inline'; object-src 'none'; form-action 'self'; frame-src 'self' blob:; frame-ancestors 'self';",
    ),
    ("cross-origin-opener-policy", "same-origin"),
    ("referrer-policy", "same-origin"),
    ("x-content-type-options", "nosniff"),
    ("x-frame-options", "SAMEORIGIN"),
    ("x-xss-protection", "1; mode=block"),
];

/// Longer texts are recorded as a checksum.
const LONG: usize = 4096;

/// How to read one answer.
pub struct Reader<'a> {
    pub names: &'a Names,
    pub endpoint: &'a str,
    /// The request asked for an order.
    pub is_sorted: bool,
    pub in_transit: bool,
}

impl Reader<'_> {
    pub fn headers(&self, response: &Response, is_head: bool) -> Value {
        let mut headers = Map::new();
        let is_standard = STANDARD_HEADERS.iter().all(|(name, value)| response.header(name) == Some(value));
        let mut names: Vec<_> = response.headers.iter().map(|(name, _)| name.as_str()).collect();
        names.sort_unstable();
        for name in names {
            let mut values = response.headers.iter().filter(|(known, _)| known == name).map(|(_, value)| value);
            let first = values.next().map(String::as_str).unwrap_or_default();
            let value = match name {
                "date" => continue,
                "connection" if first.eq_ignore_ascii_case("keep-alive") => continue,
                "content-length" if !is_head => continue,
                "content-length" => look(&Value::from(first), Kind::Digits),
                _ if is_standard && STANDARD_HEADERS.iter().any(|(known, _)| *known == name) => continue,
                "set-cookie" => self.cookie(first, response.header("date")),
                _ => Value::from(self.names.hide(first)),
            };
            let others: Vec<_> = values.map(|value| Value::from(self.names.hide(value))).collect();
            let value = if others.is_empty() { value } else { [vec![value], others].concat().into() };
            headers.insert(name.to_owned(), value);
        }
        if is_standard {
            headers.insert("standard headers".to_owned(), true.into());
        }
        Value::Object(headers)
    }

    /// Splits a cookie into its attributes, and turns the end date into seconds from now.
    fn cookie(&self, text: &str, now: Option<&str>) -> Value {
        let mut parts = text.split(';').map(str::trim);
        let (name, value) = parts.next().and_then(|pair| pair.split_once('=')).unwrap_or_default();
        let mut cookie = Map::new();
        cookie.insert("name".to_owned(), self.names.hide(name).into());
        cookie.insert("value".to_owned(), if value.is_empty() { "" } else { "<text>" }.into());
        for part in parts {
            let (key, value) = part.split_once('=').map_or((part, None), |(key, value)| (key, Some(value)));
            let key = key.to_ascii_lowercase();
            let value = match value {
                None => true.into(),
                Some(value) if key == "expires" => {
                    let left = now.and_then(seconds).and_then(|now| Some(seconds(value)? - now));
                    // The two dates may lie on both sides of a full second.
                    left.map_or_else(|| value.into(), |left| (((left + 5).div_euclid(10)) * 10).into())
                }
                Some(value) => value.into(),
            };
            cookie.insert(key, value);
        }
        sorted(cookie)
    }

    pub fn body(&self, response: &Response) -> Value {
        if response.body.is_empty() {
            return Value::Null;
        }
        if NEW_TORRENTS.contains(&self.endpoint) && response.body.starts_with(b"d") {
            return self.summary(&without_origin(&response.body));
        }
        let Ok(text) = std::str::from_utf8(&response.body) else { return self.summary(&response.body) };
        if response.header("content-type") == Some("application/json") {
            return serde_json::from_str(text).map_or_else(
                |error| json!({"invalid JSON": text, "error": error.to_string()}),
                |body| self.json(body),
            );
        }
        let text = without_cache_id(&self.names.hide(text));
        let text = if NEW_TORRENTS.contains(&self.endpoint) { without_file_size(&text) } else { text };
        if text.len() > LONG {
            return self.summary(text.as_bytes());
        }
        self.whole(Value::from(sort_schemes(&text)))
    }

    fn summary(&self, bytes: &[u8]) -> Value {
        use base64::{Engine, prelude::BASE64_STANDARD};
        if bytes.len() <= LONG {
            return json!({"base64": BASE64_STANDARD.encode(bytes)});
        }
        let hash: String = Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect();
        json!({"sha256": hash, "size": bytes.len()})
    }

    fn whole(&self, value: Value) -> Value {
        let row = VOLATILE_AT.iter().find(|(endpoint, name, _)| *endpoint == self.endpoint && name.is_empty());
        row.map_or_else(|| value.clone(), |(_, _, kind)| look(&value, *kind))
    }

    fn json(&self, body: Value) -> Value {
        let is_partial = PARTIAL.contains(&self.endpoint) && body.get("full_update").is_none();
        self.whole(self.value(body, "", is_partial))
    }

    fn value(&self, value: Value, path: &str, is_partial: bool) -> Value {
        match value {
            Value::String(text) => self.names.hide(&text).into(),
            Value::Array(mut items) => {
                if INTERFACES.contains(&self.endpoint) {
                    let name = |item: &Value| item.get("value").unwrap_or(item).as_str().map(str::to_owned);
                    items.retain(|item| name(item).is_some_and(|name| LOOPBACK.contains(&name.as_str())));
                }
                let mut items: Vec<_> = items.into_iter().map(|item| self.value(item, path, is_partial)).collect();
                let is_unordered = |(endpoint, list): &(&str, &str)| {
                    *endpoint == self.endpoint
                        && list.strip_suffix('*').map_or(path == *list, |parent| path.starts_with(parent))
                };
                if !self.is_sorted && UNORDERED.iter().any(is_unordered) {
                    items.sort_by_key(ToString::to_string);
                }
                items.into()
            }
            Value::Object(fields) => {
                let mut kept = Map::new();
                for (name, value) in fields {
                    if ADDED.contains(&(self.endpoint, name.as_str())) {
                        continue;
                    }
                    let kind = self.kind(&name);
                    if is_partial && kind.is_some() {
                        continue;
                    }
                    let is_container = matches!(&value, Value::Object(fields) if !fields.is_empty());
                    let value = self.value(value, &format!("{path}/{name}"), is_partial);
                    if is_partial && is_container && value.as_object().is_some_and(Map::is_empty) {
                        continue;
                    }
                    let value = kind.map_or_else(|| self.port(&name, value.clone()), |kind| look(&value, kind));
                    kept.insert(self.names.hide(&name), value);
                }
                sorted(kept)
            }
            other => other,
        }
    }

    fn kind(&self, name: &str) -> Option<Kind> {
        let here = VOLATILE_AT.iter().filter(|(endpoint, _, _)| *endpoint == self.endpoint);
        let mut here = here.map(|(_, name, kind)| (*name, *kind));
        let moving = IN_TRANSIT.iter().filter(|_| self.in_transit);
        here.find(|(known, _)| *known == name)
            .or_else(|| VOLATILE.iter().chain(moving).copied().find(|(known, _)| *known == name))
            .map(|(_, kind)| kind)
    }

    fn port(&self, name: &str, value: Value) -> Value {
        let port = value.as_u64().filter(|_| name.ends_with("port")).and_then(|port| self.names.port_name(port));
        port.map_or(value, |port| format!("<integer {{{port}}}>").into())
    }
}

fn look(value: &Value, kind: Kind) -> Value {
    let number = value.as_i64();
    let text = value.as_str();
    let looks_right = match kind {
        Kind::Integer => value.is_i64(),
        Kind::Number => value.is_i64() || value.as_f64().is_some_and(|number| number.fract() != 0.0),
        Kind::Traffic => number.is_some_and(|number| number > 0),
        Kind::Ratio => text.is_some_and(|text| text.parse::<f64>().is_ok()),
        Kind::Time => number.is_some_and(|number| number > 0),
        Kind::Eta => number.is_some_and(|number| number != 8_640_000),
        Kind::Text => text.is_some(),
        Kind::Digits => text.is_some_and(|text| text.bytes().all(|byte| byte.is_ascii_digit())),
        Kind::ApiKey => text.is_some_and(|text| text.starts_with("qbt_") && text.len() == 32),
    };
    if !looks_right {
        return value.clone();
    }
    match kind {
        Kind::Integer | Kind::Traffic | Kind::Eta => "<integer>",
        Kind::Number => "<number>",
        Kind::Ratio => "<ratio>",
        Kind::Time => "<time>",
        Kind::Text => "<text>",
        Kind::Digits => "<digits>",
        Kind::ApiKey => "<API key>",
    }
    .into()
}

fn sorted(fields: Map<String, Value>) -> Value {
    let mut fields: Vec<_> = fields.into_iter().collect();
    fields.sort_by(|left, right| left.0.cmp(&right.0));
    Value::Object(fields.into_iter().collect())
}

/// Takes the creation date and the creator out of a torrent file. They stand next to each other.
fn without_origin(torrent: &[u8]) -> Vec<u8> {
    const START: &[u8] = b"10:created by";
    const DATE: &[u8] = b"13:creation datei";
    let find = |bytes: &[u8], part: &[u8]| bytes.windows(part.len()).position(|window| window == part);
    let Some(start) = find(torrent, START) else { return torrent.to_vec() };
    let end = find(&torrent[start..], DATE).and_then(|date| {
        let digits = start + date + DATE.len();
        find(&torrent[digits..], b"e").map(|length| digits + length + 1)
    });
    end.map_or_else(|| torrent.to_vec(), |end| [&torrent[..start], &torrent[end..]].concat())
}

/// The size of a new torrent file depends on the name of the program in it.
fn without_file_size(text: &str) -> String {
    const MARK: &str = "File size: ";
    let Some((start, rest)) = text.split_once(MARK) else { return text.to_owned() };
    let end = rest.trim_start_matches(|letter: char| letter.is_ascii_digit());
    if end.len() == rest.len() { text.to_owned() } else { format!("{start}{MARK}<digits>{end}") }
}

/// Every start of the program has another `v` in the addresses of scripts and style sheets.
fn without_cache_id(text: &str) -> String {
    const MARKS: &[&str] = &["?v=", "&v=", "v: \""];
    let is_part = |letter: char| letter.is_ascii_alphanumeric();
    MARKS.iter().fold(text.to_owned(), |text, mark| {
        let mut parts = text.split(mark);
        let first = parts.next().unwrap_or_default().to_owned();
        parts.fold(first, |cleaned, part| {
            let rest = part.trim_start_matches(is_part);
            let id = if rest.len() < part.len() { "<text>" } else { "" };
            cleaned + mark + id + rest
        })
    })
}

/// Upstream takes this list out of a hash table.
fn sort_schemes(text: &str) -> String {
    const START: &str = "URL scheme must be one of [";
    let Some(list) = text.strip_prefix(START).and_then(|rest| rest.strip_suffix(']')) else { return text.to_owned() };
    let mut schemes: Vec<_> = list.split(", ").collect();
    schemes.sort_unstable();
    format!("{START}{}]", schemes.join(", "))
}

/// Seconds since 1970 of a date like `Wed, 23 Dec 2026 17:00:00 GMT`.
fn seconds(date: &str) -> Option<i64> {
    const MONTHS: &str = "JanFebMarAprMayJunJulAugSepOctNovDec";
    let rest = date.split_once(", ")?.1;
    let mut words = rest.split([' ', '-']);
    let day: i64 = words.next()?.parse().ok()?;
    let month = i64::try_from(MONTHS.find(words.next()?)? / 3).ok()? + 1;
    let mut parts = rest.split([' ', '-', ':']).skip(2);
    let mut number = || parts.next()?.parse::<i64>().ok();
    let (year, hour, minute, second) = (number()?, number()?, number()?, number()?);
    // Counts years from March, so that the leap day comes last.
    let (year, month) = if month > 2 { (year, month - 3) } else { (year - 1, month + 9) };
    let days = 365 * year + year / 4 - year / 100 + year / 400 + (153 * month + 2) / 5 + day - 719_469;
    Some(((days * 24 + hour) * 60 + minute) * 60 + second)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(seconds("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
        assert_eq!(seconds("Sun, 06 Nov 1994 08:49:37 GMT"), Some(784_111_777));
        assert_eq!(seconds("Tue, 29-Feb-2028 12:00:00 GMT"), Some(1_835_438_400));
        assert_eq!(seconds("tomorrow"), None);
    }

    #[test]
    fn cache_ids() {
        assert_eq!(
            without_cache_id("a.js?locale=C&v=1a2b\" v=5 b.css?v=9"),
            "a.js?locale=C&v=<text>\" v=5 b.css?v=<text>"
        );
    }

    #[test]
    fn the_origin_of_a_torrent() {
        let torrent = b"d8:announce1:a10:created by4:some13:creation datei17e4:infodee";
        assert_eq!(without_origin(torrent), b"d8:announce1:a4:infodee");
        assert_eq!(without_origin(b"d4:infodee"), b"d4:infodee");
    }

    #[test]
    fn the_size_of_a_torrent_file() {
        let text = "File: \"a\". File size: 907. Size limit: 300";
        assert_eq!(without_file_size(text), "File: \"a\". File size: <digits>. Size limit: 300");
        assert_eq!(without_file_size("File size: none"), "File size: none");
    }

    #[test]
    fn a_volatile_value_keeps_its_type() {
        assert_eq!(look(&json!(5), Kind::Integer), "<integer>");
        for other in [json!("5"), json!(5.0), json!(null)] {
            assert_eq!(look(&other, Kind::Integer), other);
        }
        assert_eq!(look(&json!(0.5), Kind::Number), "<number>");
        assert_eq!(look(&json!(1.0), Kind::Number), json!(1.0));
        assert_eq!(look(&json!(-1), Kind::Time), json!(-1));
        assert_eq!(look(&json!(8_640_000), Kind::Eta), json!(8_640_000));
    }
}
