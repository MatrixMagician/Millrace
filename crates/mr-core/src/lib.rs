//! The torrent session. Ported from upstream's `src/base/bittorrent`.

mod bencode;
mod category;
mod id;
mod log;
mod params;
mod resume;
mod tag;

pub use category::{CategoryOptions, DownloadPathOption};
pub use id::TorrentId;
pub use log::{Log, LogKind, LogMessage};
pub use params::{
    ContentLayout, OperatingMode, ShareLimitAction, ShareLimits, ShareLimitsMode, SslParameters, StopCondition,
    TorrentParams,
};
pub use resume::{ResumeError, ResumeStore};
pub use tag::Tag;
