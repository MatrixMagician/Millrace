//! The cookie jar. Ported from `NetworkCookieJar` in upstream's `src/base/net/downloadmanager.cpp`,
//! the cookie settings in `src/base/preferences.cpp` and `QNetworkCookieJar`.

use std::cmp::Reverse;
use std::time::{SystemTime, UNIX_EPOCH};

use mr_config::SettingsStore;
use reqwest::Url;

use crate::Cookie;
use crate::cookie::Entry;

const KEY: &str = "Network/Cookies";
/// Single label domains that no public suffix list names, so that servers may set cookies for them.
const PRIVATE_LABELS: [&str; 8] = ["home", "internal", "invalid", "lan", "local", "localdomain", "localhost", "test"];
/// Far enough for any date, and safe to compute with.
const FAR: i64 = 1 << 45;

#[derive(Default)]
pub(crate) struct Jar(Vec<Entry>);

impl Jar {
    pub fn load(settings: &SettingsStore) -> Self {
        let now = now();
        let stored: Vec<String> = settings.get(KEY, Vec::new());
        let lines = stored.iter().flat_map(|cookie| cookie.as_bytes().split(|&byte| byte == b'\n'));
        let entries = lines.filter_map(|line| Entry::parse(line, now));
        Self(entries.filter(|entry| lasts(entry, now)).collect())
    }

    pub fn store(&self, settings: &SettingsStore) {
        let now = now();
        let kept = self.0.iter().filter(|entry| lasts(entry, now));
        let raw: Vec<String> = kept.map(|entry| from_latin1(&entry.raw_form())).collect();
        settings.set(KEY, &raw);
    }

    pub fn list(&self) -> Vec<Cookie> {
        self.0
            .iter()
            .map(|entry| Cookie {
                name: from_latin1(&entry.name),
                domain: entry.domain.clone(),
                path: entry.path.clone(),
                value: from_latin1(&entry.value),
                expires: entry.expires,
            })
            .collect()
    }

    pub fn replace(&mut self, cookies: Vec<Cookie>) {
        self.0 = cookies
            .into_iter()
            .map(|cookie| Entry {
                // `QString::toLatin1` for the name and UTF-8 for the value, as `app/setCookies` does.
                name: cookie.name.chars().map(|c| u8::try_from(c).unwrap_or(b'?')).collect(),
                value: cookie.value.into_bytes(),
                domain: cookie.domain,
                path: cookie.path,
                expires: cookie.expires.map(|expires| expires.clamp(-FAR, FAR)),
                ..Entry::default()
            })
            .collect();
    }

    /// Takes the `Set-Cookie` values of an answer from `url`.
    pub fn receive<'a>(&mut self, lines: impl Iterator<Item = &'a [u8]>, url: &Url) {
        let now = now();
        let host = host(url);
        let path = decoded_path(url);
        let directory = &path[..path.rfind('/').map_or(0, |at| at + 1)];
        for mut entry in lines.filter_map(|line| Entry::parse(line, now)) {
            if entry.path.is_empty() {
                entry.path = if directory.is_empty() { "/".to_owned() } else { directory.to_owned() };
            }
            if entry.domain.is_empty() {
                entry.domain.clone_from(&host);
            } else if !entry.domain.starts_with('.') && entry.domain.parse::<std::net::IpAddr>().is_err() {
                entry.domain.insert(0, '.');
            }
            if !may_set(&entry.domain, &host) {
                continue;
            }
            self.0.retain(|old| !old.same_as(&entry));
            if !entry.is_expired(now) {
                self.0.push(entry);
            }
        }
    }

    /// The `Cookie` header for a request to `url`.
    pub fn header(&self, url: &Url) -> Option<Vec<u8>> {
        let now = now();
        let host = host(url);
        let path = decoded_path(url);
        let mut matching: Vec<&Entry> = self
            .0
            .iter()
            .filter(|entry| !entry.secure || url.scheme() == "https")
            .filter(|entry| !entry.is_expired(now))
            .filter(|entry| is_parent_path(&path, &entry.path) && is_parent_domain(&host, &entry.domain))
            .collect();
        matching.sort_by_key(|entry| Reverse(entry.path.len()));
        let pairs: Vec<Vec<u8>> = matching.iter().map(|entry| entry.pair()).collect();
        (!pairs.is_empty()).then(|| pairs.join(&b"; "[..]))
    }
}

/// Whether a cookie outlives the run: session cookies and expired ones are not kept.
fn lasts(entry: &Entry, now: i64) -> bool {
    entry.expires.is_some() && !entry.is_expired(now)
}

fn now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
}

fn from_latin1(bytes: &[u8]) -> String {
    bytes.iter().map(|&byte| char::from(byte)).collect()
}

/// Without the brackets of an IPv6 address.
fn host(url: &Url) -> String {
    url.host_str().unwrap_or_default().trim_matches(['[', ']']).to_owned()
}

fn decoded_path(url: &Url) -> String {
    let mut bytes = url.path().bytes();
    let mut out = Vec::new();
    while let Some(byte) = bytes.next() {
        let mut rest = bytes.clone();
        let hex = |digit: Option<u8>| char::from(digit?).to_digit(16);
        match (byte, hex(rest.next()), hex(rest.next())) {
            (b'%', Some(high), Some(low)) => {
                out.push(u8::try_from(high * 16 + low).unwrap_or(byte));
                bytes = rest;
            }
            _ => out.push(byte),
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn is_parent_path(path: &str, parent: &str) -> bool {
    path.strip_prefix(parent).is_some_and(|rest| rest.is_empty() || parent.ends_with('/') || rest.starts_with('/'))
}

/// Whether `domain` is covered by `parent`. Without a leading dot a parent covers only itself.
fn is_parent_domain(domain: &str, parent: &str) -> bool {
    match parent.strip_prefix('.') {
        Some(bare) => domain.ends_with(parent) || domain == bare,
        None => domain == parent,
    }
}

fn may_set(domain: &str, host: &str) -> bool {
    if !is_parent_domain(domain, host) && !is_parent_domain(host, domain) {
        return false;
    }
    let bare = domain.strip_prefix('.').unwrap_or(domain);
    let top_level = !bare.contains(['.', ':']) && !PRIVATE_LABELS.contains(&bare);
    !top_level || host == bare
}
