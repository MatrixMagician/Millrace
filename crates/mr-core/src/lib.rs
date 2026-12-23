//! The torrent session. Ported from upstream's `src/base/bittorrent`.
//!
//! `Session` holds the state and the rules and never waits. The actor in `Core` runs it on one
//! task: commands go in as closures, and readers take the latest `SessionView` without a lock.

mod actor;
mod bencode;
mod categories;
mod category;
mod content;
mod id;
mod log;
mod params;
mod resume;
mod session;
mod settings;
mod source;
mod tag;
#[cfg(test)]
mod testing;
mod torrent;
mod view;

pub use actor::{Core, CoreConfig, CoreError, CoreHandle, Identity};
pub use categories::{Categories, DefaultPaths};
pub use category::{CategoryOptions, DownloadPathOption};
pub use content::FoundFiles;
pub use id::TorrentId;
pub use log::{Log, LogKind, LogMessage};
pub use params::{
    ContentLayout, OperatingMode, ShareLimitAction, ShareLimits, ShareLimitsMode, SslParameters, StopCondition,
    TorrentParams,
};
pub use resume::{ResumeError, ResumeStore};
pub use session::{AddError, AddOptions, Session};
pub use settings::SessionSettings;
pub use tag::Tag;
pub use torrent::TorrentState;
pub use view::{Event, SessionView, TorrentView};
