//! Tells the user by mail that a torrent has finished. Ported from upstream's `application.cpp`.

use std::sync::Arc;

use mr_core::{CoreHandle, Event, Log, LogKind, TorrentView};
use mr_net::{Services, friendly_unit};

/// Runs until the session ends. Torrents that finish while the saved ones return cause no mail.
pub async fn report_finished(core: CoreHandle, services: Arc<Services>, log: Arc<Log>) {
    let mut events = core.subscribe();
    // The answer shows that the subscription is in place, so `Restored` is in the view or still to come.
    core.call(|_| ()).await;
    let mut is_restored = core.view().is_restored;
    while let Some(event) = events.recv().await {
        match event {
            Event::Restored => is_restored = true,
            Event::TorrentFinished(torrent) if is_restored && services.mailer.is_enabled() => {
                log.add(LogKind::Normal, format!("Torrent: {}, sending mail notification", torrent.name));
                let subject = format!("Torrent \"{}\" has finished downloading", torrent.name);
                services.mailer.send(&subject, &content(&torrent));
            }
            _ => {}
        }
    }
}

fn content(torrent: &TorrentView) -> String {
    format!(
        "Torrent name: {}\nTorrent size: {}\nSave path: {}\n\nThe torrent was downloaded in {}.\n\n\n\
         Thank you for using Millrace.\n",
        torrent.name,
        friendly_unit(torrent.status.total_wanted.try_into().ok()),
        torrent.save_path,
        duration(torrent.status.active_seconds)
    )
}

/// Ported from `Utils::Misc::userFriendlyDuration`.
fn duration(seconds: i64) -> String {
    let (minutes, hours, days) = (seconds / 60, seconds / 3600, seconds / 86400);
    match seconds {
        ..0 => "∞".to_owned(),
        0 => "0".to_owned(),
        1..60 => "< 1m".to_owned(),
        _ if minutes < 60 => format!("{minutes}m"),
        _ if hours < 24 => format!("{hours}h {}m", minutes % 60),
        _ if days < 365 => format!("{days}d {}h", hours % 24),
        _ => format!("{}y {}d", days / 365, days % 365),
    }
}

#[cfg(test)]
mod tests {
    use super::duration;

    #[test]
    fn durations_have_two_units_at_most() {
        let cases = [
            (-1, "∞"),
            (0, "0"),
            (59, "< 1m"),
            (60, "1m"),
            (3599, "59m"),
            (3600, "1h 0m"),
            (86_399, "23h 59m"),
            (93_600, "1d 2h"),
            (31_536_000, "1y 0d"),
        ];
        for (seconds, text) in cases {
            assert_eq!(duration(seconds), text, "{seconds}");
        }
    }
}
