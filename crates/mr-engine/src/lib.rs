//! The BitTorrent engine behind traits, with libtorrent as the only backend.

mod alert;
mod engine;
mod libtorrent;
mod torrent;

pub use alert::{AddFailure, Added, Alert, AlertBody, SessionEvent, TorrentEvent};
pub use engine::{
    Engine, EngineSettings, IpFilter, IpRange, MoveMode, RemoveMode, ResumeFlags, SessionProxy, SettingValue,
    TorrentFlags, TorrentHandle, TorrentKey, TorrentQueries,
};
pub use libtorrent::{
    LibtorrentEngine, clock_now, close_descriptors_on_exec, has_setting, report_crashes, session_metrics, versions,
};
pub use mr_lt_sys::ffi::{
    AnnounceFailure, AnnounceInfo, BlockReason, CreateRequest, CreatedTorrent, DiskIo, Endpoint, ErrorInfo, FileEntry,
    InfoHashes, InitialState, ListenEvent, LoadLimits, Metadata, Metric, NewFile, ParamsFields, ParamsInfo,
    PartialPiece, PeerInfo, PortProtocol, PortmapEvent, RenamedFile, SessionOptions, TorrentFormat, TorrentStatus,
    TrackerEndpoint, TrackerEntry, TrackerEvent, TrackerSpec, Versions,
};
pub use torrent::{AddParams, TorrentInfo, TorrentState, count_pieces, create_torrent};

/// A request libtorrent refused. The text comes from libtorrent.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct EngineError(String);

impl EngineError {
    pub(crate) fn new(text: &str) -> Self {
        Self(text.to_owned())
    }
}

impl From<cxx::Exception> for EngineError {
    fn from(error: cxx::Exception) -> Self {
        Self(error.what().to_owned())
    }
}

pub type Result<T> = std::result::Result<T, EngineError>;
