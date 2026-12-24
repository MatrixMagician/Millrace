//! What the program does when something happens to a torrent. Ported from upstream's `application.cpp`.

use std::sync::Arc;

use mr_config::SettingsStore;
use mr_core::{CoreHandle, Event, Log};
use mr_net::Services;
use tokio::sync::mpsc::UnboundedSender;

use crate::{mail, programs};

/// Runs until the session ends. Nothing happens for the saved torrents while they return. Without `quit` the program
/// stays when all downloads have finished. A window asks its user first, so it looks after that itself.
pub async fn follow(
    core: CoreHandle,
    settings: Arc<SettingsStore>,
    services: Arc<Services>,
    log: Arc<Log>,
    quit: Option<UnboundedSender<()>>,
) {
    let mut events = core.subscribe();
    // The answer shows that the subscription is in place, so `Restored` is in the view or still to come.
    core.call(|_| ()).await;
    let mut is_restored = core.view().is_restored;
    while let Some(event) = events.recv().await {
        match event {
            Event::Restored => is_restored = true,
            Event::TorrentAdded(torrent) if is_restored => programs::torrent_added(&settings, &log, &torrent),
            Event::TorrentFinished(torrent) if is_restored => {
                programs::torrent_finished(&settings, &log, &torrent);
                mail::torrent_finished(&services, &log, &torrent);
            }
            Event::AllTorrentsFinished if is_restored => {
                let exits = settings.get("Preferences/Downloads/AutoShutDownqBTOnCompletion", false);
                if let Some(quit) = quit.as_ref().filter(|_| exits) {
                    // The program may be ending already.
                    let _ = quit.send(());
                }
            }
            _ => {}
        }
    }
}
