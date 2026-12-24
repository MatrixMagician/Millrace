//! Tells the user by mail that a torrent has finished. Ported from upstream's `application.cpp`.

use mr_core::{Log, LogKind, TorrentView};
use mr_net::{Services, friendly_duration, friendly_unit};

pub fn torrent_finished(services: &Services, log: &Log, torrent: &TorrentView) {
    if services.mailer.is_enabled() {
        log.add(LogKind::Normal, format!("Torrent: {}, sending mail notification", torrent.name));
        let subject = format!("Torrent \"{}\" has finished downloading", torrent.name);
        services.mailer.send(&subject, &content(torrent));
    }
}

fn content(torrent: &TorrentView) -> String {
    format!(
        "Torrent name: {}\nTorrent size: {}\nSave path: {}\n\nThe torrent was downloaded in {}.\n\n\n\
         Thank you for using Millrace.\n",
        torrent.name,
        friendly_unit(torrent.status.total_wanted.try_into().ok()),
        torrent.save_path,
        friendly_duration(torrent.status.active_seconds)
    )
}
