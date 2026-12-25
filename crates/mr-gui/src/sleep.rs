//! Keeps the computer awake for the torrents. Ported from `MainWindow::updatePowerManagementState`.

use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use gtk4::glib;
use mr_config::SettingsStore;
use mr_core::{CoreHandle, SessionView, TorrentState, TorrentView};
use mr_desktop::SleepInhibitor;

use crate::torrent_offer::is_finished;

const FOR_DOWNLOADS: &str = "Preferences/General/PreventFromSuspendWhenDownloading";
const FOR_SEEDS: &str = "Preferences/General/PreventFromSuspendWhenSeeding";
/// The time between two looks at the torrents.
const INTERVAL: Duration = Duration::from_secs(60);
/// The time between two looks at the settings, which count at once.
const PAUSE: Duration = Duration::from_millis(500);

/// Runs until the inhibitor is gone. It only borrows it, because the end of the program has to stop it.
pub async fn keep_awake(core: CoreHandle, settings: Arc<SettingsStore>, inhibitor: Weak<SleepInhibitor>) {
    if !core.restored().await {
        return;
    }
    loop {
        let (revision, looked_at) = (settings.revision(), Instant::now());
        match inhibitor.upgrade() {
            Some(inhibitor) => inhibitor.set_busy(is_busy(&settings, &core.view())),
            None => return,
        }
        while settings.revision() == revision && looked_at.elapsed() < INTERVAL {
            glib::timeout_future(PAUSE).await;
        }
    }
}

fn is_busy(settings: &SettingsStore, view: &SessionView) -> bool {
    let (for_downloads, for_seeds) = (settings.get(FOR_DOWNLOADS, false), settings.get(FOR_SEEDS, false));
    let needs = |torrent: &TorrentView| {
        let has_error = matches!(torrent.state, TorrentState::MissingFiles | TorrentState::Error);
        let is_active =
            if is_finished(torrent) { for_seeds } else { for_downloads && !has_error && torrent.metadata.is_some() };
        (is_active && !torrent.is_stopped) || torrent.state == TorrentState::Moving
    };
    view.torrents.values().any(|torrent| needs(torrent))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use mr_config::{SettingsStore, Utf8PathBuf};
    use mr_core::{SessionView, TorrentState, TorrentView};
    use mr_engine::{InfoHashes, Metadata, TorrentStatus};

    use super::{FOR_DOWNLOADS, FOR_SEEDS, is_busy};
    use crate::testing::torrent;

    fn metadata() -> Metadata {
        Metadata {
            name: "t".to_owned(),
            info_hashes: InfoHashes::default(),
            total_size: 1,
            piece_length: 1,
            num_pieces: 1,
            is_private: false,
            files: Vec::new(),
        }
    }

    #[test]
    fn only_wanted_torrents_keep_the_computer_awake() {
        let folder = tempfile::tempdir().unwrap();
        let path = Utf8PathBuf::try_from(folder.path().join("a.conf")).unwrap();
        let settings = SettingsStore::open(path).unwrap();
        // For no option, for downloads and for seeds.
        let answers = |change: &dyn Fn(&mut TorrentView)| {
            let mut torrent = torrent();
            torrent.metadata = Some(Arc::new(metadata()));
            change(&mut torrent);
            let mut view = SessionView::default();
            view.torrents.insert(torrent.id, Arc::new(torrent));
            [(false, false), (true, false), (false, true)].map(|(for_downloads, for_seeds)| {
                settings.set(FOR_DOWNLOADS, &for_downloads);
                settings.set(FOR_SEEDS, &for_seeds);
                is_busy(&settings, &view)
            })
        };
        let seeding = || TorrentStatus { state: 5, ..TorrentStatus::default() };
        assert_eq!(answers(&|_| ()), [false, true, false]);
        assert_eq!(answers(&|torrent| torrent.metadata = None), [false; 3]);
        assert_eq!(answers(&|torrent| torrent.is_stopped = true), [false; 3]);
        assert_eq!(answers(&|torrent| torrent.state = TorrentState::Error), [false; 3]);
        assert_eq!(answers(&|torrent| torrent.state = TorrentState::MissingFiles), [false; 3]);
        assert_eq!(answers(&|torrent| torrent.state = TorrentState::Moving), [true; 3]);
        assert_eq!(answers(&|torrent| torrent.status = seeding()), [false, false, true]);
        let stopped = |torrent: &mut TorrentView| (torrent.status, torrent.is_stopped) = (seeding(), true);
        assert_eq!(answers(&stopped), [false; 3]);
    }
}
