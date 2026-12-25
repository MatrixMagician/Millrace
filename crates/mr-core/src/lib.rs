//! The torrent session. Ported from upstream's `src/base/bittorrent`.
//!
//! `Session` holds the state and the rules and never waits. The actor in `Core` runs it on one
//! task: commands go in as closures, and readers take the latest `SessionView` without a lock.

mod actor;
mod backup;
mod banned;
mod bencode;
mod categories;
mod category;
mod content;
mod embedded_tracker;
mod filter;
mod filter_file;
mod id;
mod log;
mod params;
mod peer;
mod queries;
mod resume;
mod schedule;
mod session;
mod settings;
mod source;
mod speed;
mod status;
mod tag;
#[cfg(test)]
mod testing;
mod torrent;
mod torrent_creator;
mod tracker;
mod view;
mod watcher;
mod wildcard;

pub use actor::{Core, CoreConfig, CoreError, CoreHandle, Identity, free_space};
pub use backup::valid_file_name;
pub use banned::parse_ban;
pub use categories::{Categories, DefaultPaths};
pub use category::{CategoryOptions, DownloadPathOption};
pub use content::{
    ExcludedNames, FoundFiles, apply_layout, is_reserved, is_valid_file_name, plan_file_rename, plan_folder_rename,
    root_folder, without_extension,
};
pub use filter::{AnnounceProblem, StatusFilter, TorrentFilter, tracker_host};
pub use id::{TorrentId, hex};
pub use log::{Log, LogKind, LogMessage, LoggedPeer};
pub use params::{
    ContentLayout, OperatingMode, ShareLimitAction, ShareLimits, ShareLimitsMode, SslParameters, StopCondition,
    TorrentParams,
};
pub use peer::{PeerAddress, PeerView, count_by_source, peer_bit};
pub use resume::{ResumeError, ResumeStore, adopt_torrents};
pub use session::{AddError, AddOptions, QueueStep, RenameError, Session};
pub use settings::{SessionSettings, parse_trackers};
pub use source::{AddOutcome, Addition, LoadedTorrent, is_link, parse_magnet};
pub use status::{SessionStatus, TrafficRates};
pub use tag::Tag;
pub use torrent::TorrentState;
pub use torrent_creator::{
    CreatedFile, CreatorParams, CreatorTask, TorrentCreator, count_pieces, is_valid_path, seed_options,
};
pub use tracker::{AnnounceStatus, TrackerEndpoint, TrackerState, TrackerStatus};
pub use view::{Event, FileView, FolderRename, MAX_ETA, SessionView, TorrentView, TrackerAnswer};
pub use watcher::{WatchedFolderOptions, WatchedFolders, pretty_json};
pub use wildcard::wildcard_to_regex;
