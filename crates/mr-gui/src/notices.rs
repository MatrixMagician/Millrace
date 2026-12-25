//! Tells the user on the desktop what happened. Ported from upstream's `application.cpp` and `desktopintegration.cpp`.

use std::sync::Arc;

use mr_config::SettingsStore;
use mr_core::Event;
use mr_desktop::Notifier;

const ENABLED: &str = "GUI/Notifications/Enabled";
const TELLS_ADDED: &str = "GUI/Notifications/TorrentAdded";
const TIMEOUT: &str = "GUI/Notifications/Timeout";

pub struct Notices {
    notifier: Notifier,
    settings: Arc<SettingsStore>,
}

impl Notices {
    pub fn new(notifier: Notifier, settings: Arc<SettingsStore>) -> Self {
        Self { notifier, settings }
    }

    /// Does nothing if the user wants no notifications.
    pub fn show(&self, title: &str, text: &str) {
        if self.settings.get(ENABLED, true) {
            self.notifier.show(title, text, self.settings.get(TIMEOUT, -1));
        }
    }

    pub fn tell(&self, event: &Event) {
        match event {
            Event::TorrentIoError { torrent, message } => {
                let text = format!("An I/O error occurred for torrent '{}'.\n Reason: {message}", torrent.name);
                self.show("I/O Error", &text);
            }
            Event::TorrentFinished(torrent) => {
                self.show("Download completed", &format!("'{}' has finished downloading.", torrent.name));
            }
            Event::SourceAdded { torrent, .. } if self.settings.get(TELLS_ADDED, false) => {
                self.show("Torrent added", &format!("'{}' was added.", torrent.name));
            }
            Event::SourceRefused { source, reason } => {
                self.show("Add torrent failed", &format!("Couldn't add torrent '{source}', reason: {reason}."));
            }
            _ => {}
        }
    }
}
