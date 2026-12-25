//! The icons of trackers in the sidebar. Ported from `TrackersFilterWidget::downloadFavicon`.

use std::cell::RefCell;
use std::collections::HashSet;
use std::net::IpAddr;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;

use gtk4::{gdk, glib};
use mr_config::SettingsStore;

use crate::Sidebar;
use crate::sidebar_rows::Section;

const ENABLED: &str = "GUI/DownloadTrackerFavicon";

/// The answer to a request for a URL. `None` if there is none.
pub type Fetched = Pin<Box<dyn Future<Output = Option<Vec<u8>>>>>;

pub struct Favicons {
    settings: Arc<SettingsStore>,
    /// Each site is asked only once.
    asked: RefCell<HashSet<String>>,
    fetch: Rc<dyn Fn(String) -> Fetched>,
}

impl Favicons {
    pub fn new(settings: Arc<SettingsStore>, fetch: impl Fn(String) -> Fetched + 'static) -> Self {
        Self { settings, asked: RefCell::default(), fetch: Rc::new(fetch) }
    }

    /// Gets the icons of trackers that are new in the sidebar, if the user wants them.
    pub fn update(&self, sidebar: &Sidebar) {
        if !self.settings.get(ENABLED, false) {
            return;
        }
        for (host, _) in sidebar.names(Section::Trackers) {
            let site = site(&host).to_owned();
            if !self.asked.borrow_mut().insert(site.clone()) {
                continue;
            }
            let (sidebar, fetch) = (sidebar.clone(), Rc::clone(&self.fetch));
            glib::spawn_future_local(async move {
                for extension in ["ico", "png"] {
                    let answer = fetch(format!("http://{site}/favicon.{extension}")).await;
                    let icon = answer.and_then(|data| gdk::Texture::from_bytes(&glib::Bytes::from_owned(data)).ok());
                    if let Some(icon) = icon {
                        return sidebar.set_site_icon(&site, icon);
                    }
                }
            });
        }
    }
}

/// The last two parts of a host name, or a whole address.
pub fn site(host: &str) -> &str {
    let address = host.trim_start_matches('[').trim_end_matches(']');
    if address.parse::<IpAddr>().is_ok() {
        return host;
    }
    host.rmatch_indices('.').nth(1).map_or(host, |(dot, _)| &host[dot + 1..])
}

#[cfg(test)]
mod tests {
    use super::site;

    #[test]
    fn sites() {
        for (host, expected) in [
            ("tracker.a.example", "a.example"),
            ("a.example", "a.example"),
            ("localhost", "localhost"),
            ("10.0.0.1", "10.0.0.1"),
            ("[::1]", "[::1]"),
        ] {
            assert_eq!(site(host), expected);
        }
    }
}
