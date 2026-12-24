//! The proxy for the plugins. Ported from `SearchPluginManager::applyProxySettings` in upstream's
//! `searchpluginmanager.cpp`.

use mr_config::SettingsStore;
use percent_encoding::{AsciiSet, CONTROLS, percent_encode};
use tokio::process::Command;
use url::Host;

/// Python's `urllib` reads the first two, and nova3's `helpers.py` the third.
const HTTP: &str = "http_proxy";
const HTTPS: &str = "https_proxy";
const SOCKS: &str = "qbt_socks_proxy";

/// Sets the proxy of the settings, or none, whatever our own environment says.
pub fn apply_proxy(settings: &SettingsStore, command: &mut Command) {
    for name in [HTTP, HTTPS, SOCKS] {
        command.env_remove(name);
    }
    let Some(url) = proxy_url(settings) else { return };
    if url.starts_with("http:") {
        command.env(HTTP, &url).env(HTTPS, &url);
    } else {
        command.env(SOCKS, &url);
    }
}

fn proxy_url(settings: &SettingsStore) -> Option<String> {
    let key = |name: &str| format!("Network/Proxy/{name}");
    let flag = |name: &str, default| settings.get(&key(name), default);
    if !flag("Profiles/Misc", false) {
        return None;
    }
    let proxy_looks_names_up = flag("HostnameLookupEnabled", true);
    let scheme = match settings.get(&key("Type"), String::new()).as_str() {
        "HTTP" => "http",
        "SOCKS5" if proxy_looks_names_up => "socks5h",
        "SOCKS5" => "socks5",
        "SOCKS4" if proxy_looks_names_up => "socks4a",
        "SOCKS4" => "socks4",
        _ => return None,
    };
    // Qt tells an empty text from none.
    let text = |name: &str| settings.contains(&key(name)).then(|| settings.get(&key(name), String::new()));
    let mut login = String::new();
    if flag("AuthEnabled", false) && !scheme.starts_with("socks4") {
        let (user, password) = (text("Username"), text("Password"));
        let has_login = user.is_some() || password.is_some();
        login.push_str(&encode(&user.unwrap_or_default(), USER));
        if let Some(password) = password {
            login = format!("{login}:{}", encode(&password, PASSWORD));
        }
        if has_login {
            login.push('@');
        }
    }
    let host = settings.get(&key("IP"), "0.0.0.0".to_owned());
    let host = if host.contains(':') { format!("[{host}]") } else { host };
    // Qt too makes nothing of a wrong name.
    let host = Host::parse(&host).map(|host| host.to_string()).unwrap_or_default();
    Some(format!("{scheme}://{login}{host}:{}", settings.get(&key("Port"), 8080_u16)))
}

/// What `QUrl::toString` encodes. It leaves spaces and all that is not ASCII.
const PASSWORD: &AsciiSet = &CONTROLS
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'/')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'@')
    .add(b'[')
    .add(b'\\')
    .add(b']')
    .add(b'^')
    .add(b'`')
    .add(b'{')
    .add(b'|')
    .add(b'}');
const USER: &AsciiSet = &PASSWORD.add(b':');

/// `utf8_percent_encode` would encode what is not ASCII too.
fn encode(text: &str, set: &'static AsciiSet) -> String {
    let mut encoded = String::new();
    for letter in text.chars() {
        match u8::try_from(letter) {
            Ok(byte) if byte.is_ascii() => encoded.extend(percent_encode(&[byte], set)),
            _ => encoded.push(letter),
        }
    }
    encoded
}
