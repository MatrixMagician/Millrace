//! The proxy for general downloads. Ported from upstream's `src/base/net/proxyconfigurationmanager.cpp`
//! and `DownloadManager::applyProxySettings`, with the keys of `src/base/preferences.cpp`.

use mr_config::SettingsStore;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Http,
    Socks5,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ProxyConfig {
    pub kind: Kind,
    pub host: String,
    pub port: u16,
    pub credentials: Option<(String, String)>,
}

/// `None` for a direct connection. Upstream downloads directly with a SOCKS4 proxy too.
///
/// `HostnameLookupEnabled` is not read: upstream hands a SOCKS5 proxy the host name either way, and
/// `reqwest` cannot connect through an HTTP proxy to an address while it checks the name's certificate.
///
/// `profile` is the switch for this kind of download, `Misc` or `RSS`.
pub(crate) fn from_settings(settings: &SettingsStore, profile: &str) -> Option<ProxyConfig> {
    let get = |name: &str| settings.get(&format!("Network/Proxy/{name}"), String::new());
    let flag = |name: &str| settings.get(&format!("Network/Proxy/{name}"), false);
    if !flag(&format!("Profiles/{profile}")) {
        return None;
    }
    let kind = match get("Type").as_str() {
        "HTTP" => Kind::Http,
        "SOCKS5" => Kind::Socks5,
        _ => return None,
    };
    Some(ProxyConfig {
        kind,
        host: settings.get("Network/Proxy/IP", "0.0.0.0".to_owned()),
        port: settings.get("Network/Proxy/Port", 8080),
        credentials: flag("AuthEnabled").then(|| (get("Username"), get("Password"))),
    })
}

impl ProxyConfig {
    pub fn build(&self) -> reqwest::Result<reqwest::Proxy> {
        // `socks5h` leaves the host name lookup to the proxy.
        let scheme = match self.kind {
            Kind::Http => "http",
            Kind::Socks5 => "socks5h",
        };
        let host = if self.host.contains(':') { format!("[{}]", self.host) } else { self.host.clone() };
        let proxy = reqwest::Proxy::all(format!("{scheme}://{host}:{}", self.port))?;
        Ok(match &self.credentials {
            Some((user, password)) => proxy.basic_auth(user, password),
            None => proxy,
        })
    }
}
