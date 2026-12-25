//! Building blocks for unit tests.

use std::collections::BTreeSet;
use std::fs;
use std::sync::Arc;

use mr_core::{FileView, MAX_ETA, ShareLimits, StopCondition, TorrentId, TorrentState, TorrentView};
use mr_engine::{FileEntry, InfoHashes, Metadata, TorrentStatus};

use crate::api::Request;

pub fn request(params: &[(&str, &str)]) -> Request {
    let params = params.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned()));
    Request { params: params.collect(), ..Request::default() }
}

/// A torrent with the layout of the fixture `hybrid-multi-padded`, with nothing downloaded. The ID
/// follows the name.
pub fn torrent(name: &str) -> TorrentView {
    const PIECE: i64 = 65536;
    let mut v1 = [0; 20];
    v1[..name.len()].copy_from_slice(name.as_bytes());
    let hashes = InfoHashes { has_v1: true, v1, ..InfoHashes::default() };

    let sizes = [("a.bin", 700_001), ("empty", 0), ("one", 1), ("sub/\u{e9}\u{4e2d}.bin", 300_000), ("z.bin", 40_000)];
    let (mut entries, mut files, mut offset) = (Vec::new(), Vec::new(), 0);
    for (path, size) in sizes {
        let path = format!("multi/{path}");
        files.push(FileView {
            path: mr_config::Utf8Path::new(&path).into(),
            size,
            priority: 1,
            progress: if size == 0 { 1.0 } else { 0.0 },
            disk_path: mr_config::Utf8Path::new(&path).into(),
            engine_index: i32::try_from(entries.len()).unwrap(),
        });
        entries.push(FileEntry { path, size, offset, is_pad: false });
        offset += size;
        let padding = (PIECE - offset % PIECE) % PIECE;
        if padding > 0 && size > 0 {
            entries.push(FileEntry { path: ".pad/1".to_owned(), size: padding, offset, is_pad: true });
            offset += padding;
        }
    }
    let metadata = Metadata {
        name: "multi".to_owned(),
        info_hashes: hashes,
        piece_length: 65536,
        num_pieces: 18,
        total_size: 1_040_002,
        is_private: false,
        files: entries,
    };
    TorrentView {
        id: TorrentId::new(&hashes),
        hashes,
        name: name.to_owned(),
        state: TorrentState::StoppedDownloading,
        progress: 0.0,
        category: String::new(),
        tags: BTreeSet::new(),
        save_path: "/downloads".into(),
        download_path: "".into(),
        location: "/downloads".into(),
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
        eta: MAX_ETA,
        creator: String::new(),
        creation_date: 0,
        trackers: Arc::default(),
        url_seeds: Arc::default(),
        has_first_last_piece_priority: false,
        files: files.into(),
        metadata: Some(Arc::new(metadata)),
        error: None,
        status: TorrentStatus::default(),
    }
}

/// The torrent file of a fixture that upstream has too.
pub fn fixture(name: &str) -> Vec<u8> {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tests/parity/fixtures/torrents");
    fs::read(format!("{folder}/{name}.torrent")).unwrap()
}
