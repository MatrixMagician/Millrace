//! What the menu of the selected torrents offers. Ported from `TransferListWidget::displayListMenu`.

use std::collections::BTreeSet;

use mr_core::{Tag, TorrentState, TorrentView};
use mr_engine::{TorrentFlags, TorrentState as EngineState};

use crate::preview::has_preview;

/// Whether something holds for the selected torrents.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mark {
    #[default]
    None,
    Some,
    All,
}

impl Mark {
    fn new(is_same: bool, is_on: bool) -> Self {
        match (is_same, is_on) {
            (false, _) => Self::Some,
            (true, true) => Self::All,
            (true, false) => Self::None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Offer {
    pub count: usize,
    pub start: bool,
    pub stop: bool,
    pub force_start: bool,
    pub has_metadata: bool,
    pub has_unfinished: bool,
    pub has_preview: bool,
    pub reannounce: bool,
    pub has_v1: bool,
    pub has_v2: bool,
    /// If all have the same one.
    pub category: Option<String>,
    pub tags_in_all: BTreeSet<Tag>,
    pub tags_in_any: BTreeSet<Tag>,
    pub auto_tmm: Mark,
    pub super_seeding: Mark,
    pub sequential: Mark,
    pub first_last: Mark,
}

impl Offer {
    pub fn new<'a>(torrents: impl IntoIterator<Item = &'a TorrentView>, is_queueing: bool) -> Self {
        let torrents: Vec<_> = torrents.into_iter().collect();
        let Some(first) = torrents.first() else { return Self::default() };
        let any = |test: &dyn Fn(&TorrentView) -> bool| torrents.iter().any(|torrent| test(torrent));
        let all = |test: &dyn Fn(&TorrentView) -> bool| torrents.iter().all(|torrent| test(torrent));
        let needs_restart =
            |torrent: &TorrentView| matches!(torrent.state, TorrentState::MissingFiles | TorrentState::Error);

        // As in upstream, these compare with the first torrent only if it is one of those that they are about.
        let sequential = !is_finished(first) && has(first, TorrentFlags::SEQUENTIAL_DOWNLOAD);
        let first_last = !is_finished(first) && first.has_first_last_piece_priority;
        let super_seeding = is_finished(first) && first.metadata.is_some() && has(first, TorrentFlags::SUPER_SEEDING);
        let same_sequential =
            all(&|torrent| is_finished(torrent) || has(torrent, TorrentFlags::SEQUENTIAL_DOWNLOAD) == sequential);
        let same_first_last =
            all(&|torrent| is_finished(torrent) || torrent.has_first_last_piece_priority == first_last);
        let same_super_seeding =
            all(&|torrent| torrent.metadata.is_none() || has(torrent, TorrentFlags::SUPER_SEEDING) == super_seeding);

        Self {
            count: torrents.len(),
            start: any(&|torrent| {
                torrent.is_forced || torrent.is_stopped || needs_restart(torrent) || is_checking(torrent)
            }),
            stop: any(&|torrent| !torrent.is_stopped || is_checking(torrent)),
            force_start: any(&|torrent| !torrent.is_forced || needs_restart(torrent)),
            has_metadata: any(&|torrent| torrent.metadata.is_some()),
            has_unfinished: any(&|torrent| !is_finished(torrent)),
            has_preview: any(&has_preview),
            reannounce: any(&|torrent| {
                !torrent.is_stopped && !is_checking(torrent) && !(is_queueing && is_paused_by_queue(torrent))
            }),
            has_v1: any(&|torrent| torrent.hashes.has_v1),
            has_v2: any(&|torrent| torrent.hashes.has_v2),
            category: all(&|torrent| torrent.category == first.category).then(|| first.category.clone()),
            tags_in_all: first.tags.iter().filter(|tag| all(&|torrent| torrent.tags.contains(tag))).cloned().collect(),
            tags_in_any: torrents.iter().flat_map(|torrent| torrent.tags.iter().cloned()).collect(),
            auto_tmm: Mark::new(all(&|torrent| torrent.is_auto_tmm == first.is_auto_tmm), first.is_auto_tmm),
            super_seeding: Mark::new(same_super_seeding, super_seeding),
            sequential: Mark::new(same_sequential, sequential),
            first_last: Mark::new(same_first_last, first_last),
        }
    }

    pub fn tag(&self, tag: &Tag) -> Mark {
        if self.tags_in_all.contains(tag) {
            Mark::All
        } else if self.tags_in_any.contains(tag) {
            Mark::Some
        } else {
            Mark::None
        }
    }
}

pub fn has(torrent: &TorrentView, flag: TorrentFlags) -> bool {
    TorrentFlags::from_bits_retain(torrent.status.flags).contains(flag)
}

pub fn is_finished(torrent: &TorrentView) -> bool {
    matches!(EngineState::from(&torrent.status), EngineState::Finished | EngineState::Seeding)
}

fn is_checking(torrent: &TorrentView) -> bool {
    matches!(EngineState::from(&torrent.status), EngineState::CheckingFiles | EngineState::CheckingResumeData)
}

fn is_paused_by_queue(torrent: &TorrentView) -> bool {
    has(torrent, TorrentFlags::AUTO_MANAGED) && has(torrent, TorrentFlags::PAUSED)
}

#[cfg(test)]
mod tests {
    use mr_core::{Tag, TorrentState, TorrentView};
    use mr_engine::TorrentFlags;

    use super::{Mark, Offer};
    use crate::testing::torrent;

    // The numbers of `lt::torrent_status::state_t`.
    const CHECKING: i32 = 1;
    const DOWNLOADING: i32 = 3;
    const SEEDING: i32 = 5;

    fn with(state: i32, change: impl FnOnce(&mut TorrentView)) -> TorrentView {
        let mut torrent = torrent();
        torrent.status.state = state;
        change(&mut torrent);
        torrent
    }

    fn start_stop_force(torrent: &TorrentView) -> (bool, bool, bool) {
        let offer = Offer::new([torrent], true);
        (offer.start, offer.stop, offer.force_start)
    }

    #[test]
    fn starting_and_stopping() {
        assert_eq!(start_stop_force(&with(DOWNLOADING, |_| ())), (false, true, true));
        assert_eq!(start_stop_force(&with(DOWNLOADING, |t| t.is_stopped = true)), (true, false, true));
        assert_eq!(start_stop_force(&with(DOWNLOADING, |t| t.is_forced = true)), (true, true, false));
        assert_eq!(start_stop_force(&with(CHECKING, |t| t.is_stopped = true)), (true, true, true));
        let broken = with(DOWNLOADING, |t| (t.is_forced, t.state) = (true, TorrentState::MissingFiles));
        assert_eq!(start_stop_force(&broken), (true, true, true));
        assert_eq!(Offer::new([], true), Offer::default());
    }

    #[test]
    fn only_running_torrents_can_announce() {
        let queued = with(DOWNLOADING, |t| {
            t.status.flags = (TorrentFlags::AUTO_MANAGED | TorrentFlags::PAUSED).bits();
        });
        let can = |torrent: &TorrentView, is_queueing| Offer::new([torrent], is_queueing).reannounce;
        assert!(can(&with(DOWNLOADING, |_| ()), true));
        assert!(!can(&queued, true) && can(&queued, false));
        assert!(!can(&with(CHECKING, |_| ()), true));
        let stopped = with(DOWNLOADING, |t| t.is_stopped = true);
        assert!(!can(&stopped, true));
        assert!(Offer::new([&stopped, &with(SEEDING, |_| ())], true).reannounce);
    }

    #[test]
    fn marks_compare_the_torrents() {
        let sequential = with(DOWNLOADING, |t| t.status.flags = TorrentFlags::SEQUENTIAL_DOWNLOAD.bits());
        let (plain, finished) = (with(DOWNLOADING, |_| ()), with(SEEDING, |t| t.is_auto_tmm = true));
        let mark = |torrents: &[&TorrentView]| Offer::new(torrents.iter().copied(), true).sequential;
        assert_eq!(
            [mark(&[&sequential]), mark(&[&plain]), mark(&[&plain, &sequential])],
            [Mark::All, Mark::None, Mark::Some]
        );
        // A finished torrent counts only when it is the first, as in upstream.
        assert_eq!([mark(&[&sequential, &finished]), mark(&[&finished, &sequential])], [Mark::All, Mark::Some]);
        let offer = Offer::new([&plain, &finished], true);
        assert_eq!((offer.auto_tmm, offer.has_unfinished, offer.count), (Mark::Some, true, 2));
        assert!(!Offer::new([&finished], true).has_unfinished);
    }

    #[test]
    fn categories_and_tags() {
        let tag = |name: &str| Tag::new(name).unwrap();
        let first = with(DOWNLOADING, |t| (t.category, t.tags) = ("films".into(), [tag("a"), tag("b")].into()));
        let second = with(DOWNLOADING, |t| (t.category, t.tags) = ("films".into(), [tag("b")].into()));
        let offer = Offer::new([&first, &second], true);
        assert_eq!(offer.category.as_deref(), Some("films"));
        assert_eq!(["a", "b", "c"].map(|name| offer.tag(&tag(name))), [Mark::Some, Mark::All, Mark::None]);
        assert_eq!(Offer::new([&first, &torrent()], true).category, None);
    }
}
