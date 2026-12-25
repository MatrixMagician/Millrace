//! Tells the user on the desktop what happened. Ported from upstream's `application.cpp` and `desktopintegration.cpp`.

use std::sync::Arc;

use mr_config::SettingsStore;
use mr_core::Event;
use mr_desktop::Notifier;

use crate::texts::{fill, tr, tr_as};

const ENABLED: &str = "GUI/Notifications/Enabled";
const TELLS_ADDED: &str = "Application/GUI/Notifications/TorrentAdded";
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
                let text = tr_as(
                    "Application",
                    "An I/O error occurred for torrent '%1'.\n Reason: %2",
                    "e.g: An error occurred for torrent 'xxx.avi'.\n Reason: disk is full.",
                );
                let text = fill(&text, &[&torrent.name, message]);
                self.show(&tr_as("Application", "I/O Error", "i.e: Input/Output Error"), &text);
            }
            Event::TorrentFinished(torrent) => {
                self.show(
                    &tr("Application", "Download completed"),
                    &fill(
                        &tr_as(
                            "Application",
                            "'%1' has finished downloading.",
                            "e.g: xxx.avi has finished downloading.",
                        ),
                        &[&torrent.name],
                    ),
                );
            }
            Event::SourceAdded { torrent, .. } if self.settings.get(TELLS_ADDED, false) => {
                let text = tr_as("Application", "'%1' was added.", "e.g: xxx.avi was added.");
                self.show(&tr("Application", "Torrent added"), &fill(&text, &[&torrent.name]));
            }
            Event::SourceRefused { source, reason } => {
                self.show(
                    &tr("Application", "Add torrent failed"),
                    &fill(&tr("Application", "Couldn't add torrent '%1', reason: %2."), &[source, reason]),
                );
            }
            _ => {}
        }
    }
}
