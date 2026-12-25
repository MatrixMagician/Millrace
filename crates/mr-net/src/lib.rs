//! Downloads over HTTP and the services that use the network beside the session. Ported from upstream's `src/base/net`.

mod address;
mod cookie;
mod countries;
mod country_database;
mod country_names;
mod dynamic_dns;
#[cfg(test)]
mod dynamic_dns_tests;
mod error;
mod fetch;
mod host_names;
mod jar;
mod limit;
mod mail;
#[cfg(test)]
mod mail_tests;
mod proxy;
mod report;
mod services;
mod size;
mod smtp;
#[cfg(test)]
mod tests;
pub mod time;
mod tls;
mod turns;
mod url;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use mr_config::SettingsStore;

pub use address::parse_ipv4;
pub use countries::Countries;
pub use country_names::country_name;
pub use host_names::HostNames;
pub use mail::Mailer;
pub use report::{Reporter, Severity};
pub use services::{Services, Sites};
pub use size::{friendly_duration, friendly_speed, friendly_unit, friendly_unit_with, per_second, unit_name};
pub use url::Url;

use crate::dynamic_dns::DynamicDns;
use crate::jar::Jar;
use crate::limit::HostLimits;
use crate::turns::Turns;

/// Downloads files with the proxy and the cookies from the settings. Cheap to clone.
#[derive(Clone)]
pub struct Downloader {
    settings: Arc<SettingsStore>,
    jar: Arc<Mutex<Jar>>,
    hosts: HostLimits,
    turns: Turns,
    /// How long a transfer may stand still.
    timeout: Duration,
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Request<'a> {
    pub url: &'a str,
    /// The largest answer to accept, in bytes. 0 means no limit.
    pub limit: u64,
    /// `None` for that of a browser.
    pub user_agent: Option<&'a str>,
    /// Name and password for a server that asks for them. Another server never gets them.
    pub credentials: Option<(&'a str, &'a str)>,
    /// RSS has its own switch for the proxy.
    pub is_feed: bool,
    /// Does not wait for other downloads from the host.
    pub skips_turns: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Downloaded {
    Data(Vec<u8>),
    /// The server sent us on to a magnet link.
    Magnet(String),
}

/// The text is upstream's.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct DownloadError(pub String);

/// A cookie that downloads send. The fields are those of `app/cookies`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cookie {
    pub name: String,
    pub domain: String,
    pub path: String,
    pub value: String,
    /// Seconds since the Unix epoch. `None` for a session cookie.
    pub expires: Option<i64>,
}

impl Downloader {
    pub fn new(settings: Arc<SettingsStore>) -> Self {
        let jar = Arc::new(Mutex::new(Jar::load(&settings)));
        // Qt's default transfer timeout.
        Self { settings, jar, hosts: HostLimits::default(), turns: Turns::default(), timeout: Duration::from_secs(30) }
    }

    /// Whether `download` can take this URL.
    pub fn supports(url: &str) -> bool {
        fetch::scheme(url).is_some()
    }

    /// `limit` is the largest answer to accept, in bytes. 0 means no limit.
    pub async fn download(&self, url: &str, limit: u64) -> Result<Downloaded, DownloadError> {
        self.fetch(Request { url, limit, ..Request::default() }).await
    }

    /// Downloads a feed or the icon of one.
    pub async fn download_for_rss(&self, url: &str) -> Result<Downloaded, DownloadError> {
        self.fetch(Request { url, is_feed: true, ..Request::default() }).await
    }

    /// Downloads an image of an article at once, even if the feeds of its host take turns.
    pub async fn download_image(&self, url: &str, limit: u64) -> Result<Downloaded, DownloadError> {
        self.fetch(Request { url, limit, is_feed: true, skips_turns: true, ..Request::default() }).await
    }

    /// Where the icon of a site usually is.
    pub fn icon_url(url: &str) -> Option<String> {
        let url = reqwest::Url::parse(url).ok()?;
        Some(format!("{}://{}/favicon.ico", url.scheme(), url.host_str()?))
    }

    /// From now on, downloads from the host of `url` run one after the other with this pause between them.
    pub fn take_turns(&self, url: &str, pause: Duration) {
        self.turns.set(url, pause);
    }

    pub(crate) async fn fetch(&self, request: Request<'_>) -> Result<Downloaded, DownloadError> {
        fetch::download(self, &request).await
    }

    pub fn cookies(&self) -> Vec<Cookie> {
        self.jar().list()
    }

    /// Replaces every cookie, without checking any of them, as upstream does.
    pub fn set_cookies(&self, cookies: Vec<Cookie>) {
        let mut jar = self.jar();
        jar.replace(cookies);
        jar.store(&self.settings);
    }

    // Every change to the jar leaves it whole, so a panic elsewhere cannot spoil it.
    fn jar(&self) -> MutexGuard<'_, Jar> {
        self.jar.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
