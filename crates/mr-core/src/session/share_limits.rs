//! What happens to a torrent that has shared enough. Ported from
//! `SessionImpl::processTorrentShareLimits`.

use super::{Session, Slot};
use crate::torrent::{Torrent, ratio, seconds_since_activity};
use crate::{LogKind, ShareLimitAction, ShareLimits, ShareLimitsMode};

/// Which limit ends the sharing, in upstream's words, or `None` while it goes on.
fn reached(torrent: &Torrent, limits: &ShareLimits) -> Option<&'static str> {
    let status = &torrent.status;
    // Upstream counts a torrent that never transferred anything as active just now.
    let inactive_minutes = seconds_since_activity(status).unwrap_or(0) / 60;
    let at_least = |limit: i32, minutes: i64| (limit >= 0).then(|| minutes >= i64::from(limit));
    // `None` for a limit that is off.
    let checks = [
        ((limits.ratio >= 0.0).then(|| ratio(status) >= limits.ratio), "Torrent reached the share ratio limit."),
        (at_least(limits.seeding_minutes, status.finished_seconds / 60), "Torrent reached the seeding time limit."),
        (
            at_least(limits.inactive_seeding_minutes, inactive_minutes),
            "Torrent reached the inactive seeding time limit.",
        ),
    ];
    if limits.mode == ShareLimitsMode::MatchAny {
        return checks.into_iter().find(|(is_reached, _)| *is_reached == Some(true)).map(|(_, text)| text);
    }
    let mut active = checks.iter().filter_map(|(is_reached, _)| *is_reached).peekable();
    (active.peek().is_some() && active.all(|is_reached| is_reached)).then_some("Torrent reached the share limit(s).")
}

impl Session {
    pub(crate) fn check_share_limits(&mut self) {
        for slot in self.torrents.keys().copied().collect::<Vec<_>>() {
            self.check_share_limits_of(slot);
        }
    }

    pub(super) fn check_share_limits_of(&mut self, slot: Slot) {
        let Some(torrent) = self.torrents.get(&slot).filter(|torrent| torrent.is_complete() && !torrent.is_forced())
        else {
            return;
        };
        let inherited = self.categories.share_limits(&torrent.category, self.applied.share_limits);
        let limits = torrent.share_limits.or(inherited);
        let Some(reason) = reached(torrent, &limits) else { return };
        let (id, name, stopped) = (torrent.id(), torrent.display_name(), torrent.stopped);
        let has_super_seeding = torrent.flags().contains(mr_engine::TorrentFlags::SUPER_SEEDING);
        let log = |action: &str| self.log.add(LogKind::Normal, format!("{reason} {action} Torrent: \"{name}\"."));
        match limits.action {
            ShareLimitAction::Remove => {
                log("Removing torrent.");
                self.remove(id, false);
            }
            ShareLimitAction::RemoveWithContent => {
                log("Removing torrent and deleting its content.");
                self.remove(id, true);
            }
            ShareLimitAction::Stop if !stopped => {
                log("Torrent stopped.");
                self.stop_slot(slot);
            }
            ShareLimitAction::EnableSuperSeeding if !stopped && !has_super_seeding => {
                log("Super seeding enabled.");
                self.set_super_seeding(id, true);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use mr_engine::{TorrentStatus, clock_now};

    use super::reached;
    use crate::testing::{Rig, take, torrent};
    use crate::{ShareLimitAction, ShareLimits, ShareLimitsMode};

    const SEEDING: i32 = 5;
    const A: &str = "magnet:?xt=urn:btih:000000000000000000000000000000000000000a";
    const NONE: ShareLimits = ShareLimits {
        ratio: -1.0,
        seeding_minutes: -1,
        inactive_seeding_minutes: -1,
        mode: ShareLimitsMode::MatchAny,
        action: ShareLimitAction::Stop,
    };

    #[test]
    fn any_or_all_limits_count() {
        let mut torrent = torrent();
        // A ratio of 2, 10 minutes of seeding and 5 minutes without a transfer.
        torrent.status = TorrentStatus {
            all_time_upload: 200,
            all_time_download: 100,
            finished_seconds: 659,
            last_upload: clock_now() - 330,
            ..torrent.status
        };
        let (ratio, seeding) = (Some("share ratio"), Some("seeding time"));
        for (limits, any, all) in [
            ((-1.0, -1, -1), None, false),
            ((2.0, -1, -1), ratio, true),
            ((2.1, -1, -1), None, false),
            ((0.0, -1, -1), ratio, true),
            ((-1.0, 10, -1), seeding, true),
            ((-1.0, 11, -1), None, false),
            ((-1.0, -1, 5), Some("inactive seeding time"), true),
            ((-1.0, -1, 6), None, false),
            ((2.0, 11, 6), ratio, false),
            ((3.0, 10, 5), seeding, false),
            ((2.0, 10, 5), ratio, true),
        ] {
            let (ratio, seeding_minutes, inactive_seeding_minutes) = limits;
            let mut limits = ShareLimits { ratio, seeding_minutes, inactive_seeding_minutes, ..NONE };
            let expected = any.map(|name| format!("Torrent reached the {name} limit."));
            assert_eq!(reached(&torrent, &limits).map(str::to_owned), expected, "{limits:?}");
            limits.mode = ShareLimitsMode::MatchAll;
            assert_eq!(reached(&torrent, &limits).is_some(), all, "{limits:?}");
        }
    }

    #[test]
    fn each_action_is_carried_out_once() {
        for (action, call, is_gone) in [
            (ShareLimitAction::Stop, "pause", false),
            (ShareLimitAction::EnableSuperSeeding, "set_flags TorrentFlags(SUPER_SEEDING)", false),
            (ShareLimitAction::Remove, "remove", true),
            (ShareLimitAction::RemoveWithContent, "remove", true),
        ] {
            let mut rig = Rig::new();
            rig.add(A);
            let slot = *rig.session.torrents.keys().next().unwrap();
            let id = rig.session.torrents[&slot].id();
            rig.session.set_share_limits(id, ShareLimits { ratio: 1.0, action, ..NONE });
            take(&rig.calls);
            let lines =
                |rig: &Rig| rig.log.since(None).iter().filter(|line| line.text.contains("share ratio limit")).count();
            let mut check = |change: &dyn Fn(&mut crate::torrent::Torrent)| {
                if let Some(torrent) = rig.session.torrents.get_mut(&slot) {
                    change(torrent);
                }
                rig.session.check_share_limits();
                (lines(&rig), take(&rig.calls))
            };
            // Still downloading, then seeding with too little uploaded.
            assert_eq!(check(&|torrent| torrent.status.all_time_upload = 5).0, 0);
            assert_eq!(check(&|t| (t.status.state, t.status.all_time_download) = (SEEDING, 10)).0, 0);
            // Forced torrents have no limits.
            let forced = crate::OperatingMode::Forced;
            assert_eq!(check(&|t| (t.status.all_time_upload, t.operating_mode) = (10, forced)).0, 0);
            let (count, calls) = check(&|torrent| torrent.operating_mode = crate::OperatingMode::AutoManaged);
            assert_eq!(count, 1, "{action:?}");
            assert!(calls.iter().any(|line| line.contains(call)), "{action:?} {calls:?}");
            // The engine reports the flag with the next status.
            check(&|torrent| torrent.status.flags |= mr_engine::TorrentFlags::SUPER_SEEDING.bits());
            assert_eq!(rig.session.torrents.is_empty(), is_gone);
        }
    }
}
