//! Building blocks for unit tests.

use std::sync::Arc;

use mr_engine::{
    AddParams, Endpoint, FileEntry, Metadata, MoveMode, PartialPiece, PeerInfo, Result, ResumeFlags, TorrentFlags,
    TorrentHandle, TorrentInfo, TorrentKey, TorrentQueries, TorrentStatus, TrackerEntry, TrackerSpec,
};

use crate::TorrentParams;
use crate::torrent::Torrent;

/// A handle that accepts every command and answers no question.
struct NoEngine;

macro_rules! accept {
    ($($name:ident($($type:ty),*);)*) => {
        $(fn $name(&self, $(_: $type),*) -> Result<()> {
            Ok(())
        })*
    };
}

impl TorrentHandle for NoEngine {
    fn key(&self) -> Option<TorrentKey> {
        None
    }

    accept! {
        pause();
        resume();
        set_flags(TorrentFlags, TorrentFlags);
        force_recheck();
        force_reannounce(Option<u16>);
        force_dht_announce();
        move_storage(&str, MoveMode);
        rename_file(i32, &str);
        prioritize_files(&[u8]);
        prioritize_pieces(&[u8]);
        add_tracker(&TrackerSpec);
        replace_trackers(&[TrackerSpec]);
        add_url_seed(&str);
        remove_url_seed(&str);
        connect_peer(&Endpoint);
        clear_peers();
        clear_error();
        flush_cache();
        set_upload_limit(i32);
        set_download_limit(i32);
        set_max_connections(i32);
        set_max_uploads(i32);
        set_ssl_certificate(&str, &str, &str);
        queue_position_up();
        queue_position_down();
        queue_position_top();
        queue_position_bottom();
        queue_position_set(i32);
        save_resume_data(ResumeFlags);
    }
}

macro_rules! refuse {
    ($($name:ident($($type:ty),*) -> $result:ty;)*) => {
        $(fn $name(&self, $(_: $type),*) -> Result<$result> {
            unimplemented!("unit tests have no engine to ask")
        })*
    };
}

impl TorrentQueries for NoEngine {
    refuse! {
        set_metadata(&TorrentInfo) -> bool;
        status() -> TorrentStatus;
        metadata() -> Option<TorrentInfo>;
        trackers() -> Vec<TrackerEntry>;
        url_seeds() -> Vec<String>;
        peers() -> Vec<PeerInfo>;
        piece_availability() -> Vec<i32>;
        file_progress(bool) -> Vec<i64>;
        download_queue() -> Vec<PartialPiece>;
    }
}

/// Files of these sizes, in pieces of 16 KiB.
pub fn metadata(sizes: &[i64]) -> Metadata {
    let mut offset = 0;
    let files = sizes.iter().enumerate().map(|(index, size)| {
        let file = FileEntry { path: format!("t/{index}"), size: *size, offset, is_pad: false };
        offset += size;
        file
    });
    let files: Vec<_> = files.collect();
    Metadata {
        name: "t".to_owned(),
        info_hashes: Default::default(),
        piece_length: 16384,
        num_pieces: i32::try_from(offset.div_euclid(16384)).expect("a small torrent"),
        total_size: offset,
        is_private: false,
        files,
    }
}

/// A running torrent with metadata and nothing downloaded.
pub fn torrent() -> Torrent {
    let magnet = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567";
    let params = TorrentParams::new(AddParams::from_magnet(magnet).expect("a valid link"));
    let status = TorrentStatus { state: 3, ..Default::default() };
    let mut torrent = Torrent::new(TorrentKey::new(1).expect("not 0"), Arc::new(NoEngine), status, params);
    torrent.set_metadata(metadata(&[16384]));
    torrent
}
