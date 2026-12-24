use std::sync::Arc;

use mr_core::{ShareLimits, StopCondition, TorrentId, TorrentState, TorrentView};
use mr_engine::{InfoHashes, TorrentStatus};

/// A torrent without metadata that never transferred anything.
pub fn torrent() -> TorrentView {
    let hashes = InfoHashes { has_v1: true, v1: [1; 20], ..InfoHashes::default() };
    TorrentView {
        id: TorrentId::new(&hashes),
        hashes,
        name: "torrent".to_owned(),
        state: TorrentState::Downloading,
        progress: 0.0,
        category: String::new(),
        tags: Default::default(),
        save_path: "/downloads".into(),
        download_path: "".into(),
        location: "".into(),
        comment: String::new(),
        is_auto_tmm: false,
        is_stopped: false,
        is_forced: false,
        was_finished: false,
        stop_condition: StopCondition::None,
        share_limits: ShareLimits::default(),
        effective_share_limits: ShareLimits::default(),
        download_limit: 0,
        upload_limit: 0,
        eta: 0,
        creator: String::new(),
        creation_date: 0,
        trackers: Arc::default(),
        url_seeds: Arc::default(),
        has_first_last_piece_priority: false,
        files: Arc::default(),
        metadata: None,
        error: None,
        status: TorrentStatus::default(),
    }
}
