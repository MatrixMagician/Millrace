//! Tells the user by mail that a torrent has finished. Ported from upstream's `application.cpp`.

use mr_core::{Log, LogKind, TorrentView};
use mr_i18n::{fill, renamed, tr, tr_as};
use mr_net::{Services, friendly_duration, friendly_unit};

pub fn torrent_finished(services: &Services, log: &Log, torrent: &TorrentView) {
    if services.mailer.is_enabled() {
        log.add(LogKind::Normal, format!("Torrent: {}, sending mail notification", torrent.name));
        let subject = fill(&tr("Application", "Torrent \"%1\" has finished downloading"), &[&torrent.name]);
        services.mailer.send(&subject, &content(torrent));
    }
}

fn content(torrent: &TorrentView) -> String {
    let (size, time) = (torrent.status.total_wanted.try_into().ok(), torrent.status.active_seconds);
    let took = tr_as(
        "Application",
        "The torrent was downloaded in %1.",
        "The torrent was downloaded in 1 hour and 20 seconds",
    );
    format!(
        "{}\n{}\n{}\n\n{}\n\n\n{}\n",
        fill(&tr("Application", "Torrent name: %1"), &[&torrent.name]),
        fill(&tr("Application", "Torrent size: %1"), &[&friendly_unit(size)]),
        fill(&tr("Application", "Save path: %1"), &[torrent.save_path.as_str()]),
        fill(&took, &[&friendly_duration(time)]),
        renamed(tr("Application", "Thank you for using qBittorrent."))
    )
}
