//! Everything the WebUI takes from the settings. Ported from `configure` in upstream's
//! `webapplication.cpp` and `webui.cpp`.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use mr_config::{Setting, SettingsStore, Utf8PathBuf};
use mr_core::{Log, LogKind};
use regex::{Regex, RegexBuilder};

use crate::files::{Files, Root};
use crate::http::Headers;
use crate::net::{Subnet, parse_address};
use crate::password::is_valid_api_key;
use crate::sessions::SessionLimits;
use crate::translation::system_locale;

/// Does not change. A change of the settings makes a new one.
pub struct Configuration {
    pub user: String,
    pub password_hash: Vec<u8>,
    pub api_key: Option<String>,
    pub needs_login_on_loopback: bool,
    /// Clients in these need no login.
    pub trusted_subnets: Vec<Subnet>,
    pub sessions: SessionLimits,
    pub cookie_name: String,
    pub secure_cookie: bool,
    /// Failed logins until a ban. `None` for no limit.
    pub max_failed_logins: Option<u32>,
    pub ban_duration: Option<Duration>,
    pub checks_origin: bool,
    pub checks_host: bool,
    pub domains: Vec<Regex>,
    pub is_https: bool,
    /// `None` without support for reverse proxies.
    pub trusted_proxies: Option<Vec<Subnet>>,
    /// Sent with every answer.
    pub headers: Headers,
    pub files: Arc<Files>,
}

/// One group of keys in the settings.
pub struct WebSettings<'a>(pub &'a SettingsStore);

impl WebSettings<'_> {
    pub fn get<T: Setting>(&self, key: &str, default: T) -> T {
        self.0.get(&format!("WebUI/{key}"), default)
    }

    pub fn flag(&self, key: &str, default: bool) -> bool {
        self.get(key, default)
    }

    pub fn text(&self, key: &str, default: &str) -> String {
        self.get(key, default.to_owned())
    }

    pub fn path(&self, key: &str) -> Utf8PathBuf {
        self.get(key, Utf8PathBuf::new())
    }

    pub fn port(&self) -> u16 {
        self.get("Port", 8080)
    }
}

impl Configuration {
    pub fn load(
        store: &SettingsStore,
        password_hash: Vec<u8>,
        previous: Option<&Self>,
        cache_id: &str,
        log: &Log,
    ) -> Self {
        let settings = WebSettings(store);
        let files = load_files(store, previous.map(|previous| &previous.files), cache_id, log);
        let is_https = settings.flag("HTTPS/Enabled", false);
        let trusted_subnets = if settings.flag("AuthSubnetWhitelistEnabled", false) {
            settings.get("AuthSubnetWhitelist", Vec::new())
        } else {
            Vec::new()
        };
        let positive = |key, default| u32::try_from(settings.get::<i32>(key, default)).ok().filter(|&value| value > 0);
        let api_key = settings.text("APIKey", "");
        Self {
            user: settings.text("Username", "admin"),
            password_hash,
            api_key: if api_key.is_empty() || is_valid_api_key(&api_key) {
                Some(api_key).filter(|key| !key.is_empty())
            } else {
                previous.and_then(|previous| previous.api_key.clone())
            },
            needs_login_on_loopback: settings.flag("LocalHostAuth", true),
            trusted_subnets: trusted_subnets.iter().filter_map(|text: &String| Subnet::parse(text.trim())).collect(),
            sessions: SessionLimits {
                timeout: positive("SessionTimeout", 3600).map(|seconds| Duration::from_secs(seconds.into())),
                count: positive("SessionsCountLimit", 15).and_then(|count| count.try_into().ok()),
            },
            cookie_name: format!("QBT_SID_{}", settings.port()),
            secure_cookie: settings.flag("SecureCookie", true),
            max_failed_logins: positive("MaxAuthenticationFailCount", 5),
            ban_duration: u64::try_from(settings.get::<i32>("BanDuration", 3600)).ok().map(Duration::from_secs),
            checks_origin: settings.flag("CSRFProtection", true),
            checks_host: settings.flag("HostHeaderValidation", true),
            domains: entries(&settings.text("ServerDomains", "*"))
                .filter_map(|domain| wildcard(domain.trim()))
                .collect(),
            is_https,
            trusted_proxies: trusted_proxies(&settings),
            headers: headers(&settings, *files.root() == Root::Embedded, is_https, log),
            files,
        }
    }
}

fn entries(list: &str) -> impl Iterator<Item = &str> {
    list.split(';').filter(|entry| !entry.is_empty())
}

/// Keeps the files with their translations unless the folder or the language changed.
fn load_files(store: &SettingsStore, previous: Option<&Arc<Files>>, cache_id: &str, log: &Log) -> Arc<Files> {
    let settings = WebSettings(store);
    let root = if settings.flag("AlternativeUIEnabled", false) {
        Root::Folder(settings.path("RootFolder"))
    } else {
        Root::Embedded
    };
    let locale = store.get("Preferences/General/Locale", String::new());
    let locale = if locale.is_empty() { system_locale() } else { locale };
    let has_same_root = previous.is_some_and(|previous| *previous.root() == root);
    let has_same_locale = previous.is_some_and(|previous| previous.locale() == locale);
    if let Some(previous) = previous.filter(|_| has_same_root && has_same_locale) {
        return Arc::clone(previous);
    }
    if !has_same_root {
        log.add(
            LogKind::Normal,
            match &root {
                Root::Embedded => "Using built-in WebUI.".to_owned(),
                Root::Folder(folder) => format!("Using custom WebUI. Location: \"{folder}\"."),
            },
        );
    }
    let files = Files::new(root, locale, cache_id.to_owned());
    let locale = files.locale();
    if has_same_locale {
        return Arc::new(files);
    }
    if files.has_translation() {
        let text = format!("WebUI translation for selected locale ({locale}) has been successfully loaded.");
        log.add(LogKind::Normal, text);
    } else {
        log.add(LogKind::Warning, format!("Couldn't load WebUI translation for selected locale ({locale})."));
    }
    Arc::new(files)
}

/// `QRegularExpression::wildcardToRegularExpression`. `None` for a pattern that matches nothing.
fn wildcard(pattern: &str) -> Option<Regex> {
    let mut expression = String::from("^(?:");
    let mut rest = pattern.chars();
    while let Some(c) = rest.next() {
        match c {
            '*' => expression += ".*",
            '?' => expression.push('.'),
            '[' if let Some((set, after)) = rest.as_str().split_once(']').filter(|(set, _)| !set.is_empty()) => {
                let (negation, set) = set.strip_prefix('!').map_or(("", set), |set| ("^", set));
                expression += &format!("[{negation}{}]", set.replace('\\', r"\\").replace('[', r"\["));
                rest = after.chars();
            }
            c => expression += &regex::escape(c.encode_utf8(&mut [0; 4])),
        }
    }
    RegexBuilder::new(&(expression + ")$")).case_insensitive(true).dot_matches_new_line(true).build().ok()
}

/// Without a single valid address the support is off.
fn trusted_proxies(settings: &WebSettings) -> Option<Vec<Subnet>> {
    if !settings.flag("ReverseProxySupportEnabled", false) {
        return None;
    }
    let list = settings.text("TrustedReverseProxiesList", "");
    let parse = |proxy| match parse_address(proxy) {
        // `10.1` is one address here, and a network of 16 bits elsewhere.
        Some(IpAddr::V4(_)) => Subnet::parse(&format!("{proxy}/32")),
        _ => Subnet::parse(proxy),
    };
    let proxies: Vec<Subnet> = entries(&list).filter_map(parse).collect();
    (!proxies.is_empty()).then_some(proxies)
}

fn headers(settings: &WebSettings, is_embedded: bool, is_https: bool, log: &Log) -> Headers {
    let blocks_frames = settings.flag("ClickjackingProtection", true);
    let mut policy = String::new();
    let mut headers = Headers::new();
    let mut insert = |name: &str, value: &str| headers.insert(name.to_owned(), value.to_owned());
    insert("x-xss-protection", "1; mode=block");
    insert("x-content-type-options", "nosniff");
    if is_embedded {
        insert("cross-origin-opener-policy", "same-origin");
        insert("referrer-policy", "same-origin");
        policy += "default-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; \
            script-src 'self' 'unsafe-inline'; object-src 'none'; form-action 'self'; frame-src 'self' blob:;";
    }
    if blocks_frames {
        insert("x-frame-options", "SAMEORIGIN");
        policy += " frame-ancestors 'self';";
    }
    if is_https {
        policy += " upgrade-insecure-requests;";
    }
    if !policy.is_empty() {
        insert("content-security-policy", &policy);
    }
    if settings.flag("CustomHTTPHeadersEnabled", false) {
        let custom = settings.text("CustomHTTPHeaders", "");
        for line in custom.trim().split('\n').filter(|line| !line.is_empty()) {
            if let Some((name, value)) = line.split_once(':') {
                insert(name.trim(), value.trim());
            } else {
                let text = format!("Missing ':' separator in WebUI custom HTTP header: \"{line}\"");
                log.add(LogKind::Warning, text);
            }
        }
    }
    headers
}
