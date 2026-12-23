use std::sync::Arc;

use mr_lt_sys::ffi::{self, AlertKind};

use crate::{
    AddParams, BlockReason, Endpoint, ErrorInfo, InfoHashes, ListenEvent, PortmapEvent, Result, TorrentHandle,
    TorrentInfo, TorrentKey, TorrentStatus, TrackerEvent,
};

pub struct Alert {
    /// libtorrent's own description, for the log.
    pub message: String,
    pub body: AlertBody,
}

pub enum AlertBody {
    Added {
        key: TorrentKey,
        result: std::result::Result<Added, AddFailure>,
    },
    /// The key is `None` when the torrent is already gone.
    Torrent {
        key: Option<TorrentKey>,
        event: TorrentEvent,
    },
    /// The files of a removed torrent are gone, or could not be deleted.
    FilesDeleted {
        hashes: InfoHashes,
        error: Option<ErrorInfo>,
    },
    StatusUpdates(Vec<TorrentStatus>),
    /// Indexed by `Metric::index`.
    SessionStats(Vec<i64>),
    Session(SessionEvent),
}

#[derive(Clone)]
pub struct Added {
    pub handle: Arc<dyn TorrentHandle>,
    /// As it was when the session created the torrent.
    pub status: Box<TorrentStatus>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AddFailure {
    Duplicate(TorrentKey),
    Error(ErrorInfo),
}

pub enum TorrentEvent {
    Removed(InfoHashes),
    /// With the info-hashes that the metadata has.
    MetadataReceived(InfoHashes),
    Checked,
    Finished,
    NeedCertificate,
    /// Received metadata belongs to a hybrid torrent whose other half is already in the session.
    Conflict(TorrentInfo),
    ResumeData(AddParams),
    /// Nothing changed since the last save.
    ResumeDataUnmodified,
    ResumeDataFailed(ErrorInfo),
    ResumeDataRejected {
        path: String,
        error: ErrorInfo,
    },
    FileCompleted(i32),
    FileError {
        path: String,
        error: ErrorInfo,
    },
    FilePrioritiesSet,
    FileRenamed {
        index: i32,
        path: String,
        old_path: String,
    },
    FileRenameFailed {
        index: i32,
        error: ErrorInfo,
    },
    StorageMoved {
        path: String,
        old_path: String,
    },
    StorageMoveFailed {
        path: String,
        error: ErrorInfo,
    },
    TrackerAnnounce(TrackerEvent),
    TrackerReply(TrackerEvent),
    TrackerWarning(TrackerEvent),
    TrackerError(TrackerEvent, ErrorInfo),
    /// `message` is the answer of the server, or empty when the request itself failed.
    UrlSeedError {
        url: String,
        message: String,
        error: ErrorInfo,
    },
}

#[derive(Clone, Debug)]
pub enum SessionEvent {
    ExternalIp(String),
    ListenSucceeded(ListenEvent),
    ListenFailed(ListenEvent, ErrorInfo),
    PortMapped(PortmapEvent),
    PortMapFailed(PortmapEvent, ErrorInfo),
    PeerBlocked {
        peer: Endpoint,
        reason: BlockReason,
    },
    PeerBanned(Endpoint),
    /// libtorrent 2.1 only.
    IpBanned(String),
    Performance,
    Error(ErrorInfo),
    Socks5Error {
        proxy: Endpoint,
        error: ErrorInfo,
    },
    I2pError(ErrorInfo),
    /// libtorrent discarded alerts because its queue was full.
    AlertsDropped,
}

impl AlertBody {
    /// Returns `None` for an alert that nothing above this crate uses. `Added` is built by the caller.
    pub(crate) fn read(batch: &ffi::AlertBatch, index: usize, kind: AlertKind) -> Result<Option<Self>> {
        use TorrentEvent as T;
        let error = || batch.error(index);
        let event = match kind {
            AlertKind::StateUpdate => {
                // The torrent behind a key of 0 is already gone.
                let statuses = batch.statuses(index)?.into_iter().filter(|status| status.key != 0);
                return Ok(Some(Self::StatusUpdates(statuses.collect())));
            }
            AlertKind::SessionStats => return Ok(Some(Self::SessionStats(batch.counters(index)?))),
            AlertKind::TorrentDeleted => {
                return Ok(Some(Self::FilesDeleted { hashes: batch.info_hashes(index)?, error: None }));
            }
            AlertKind::TorrentDeleteFailed => {
                return Ok(Some(Self::FilesDeleted { hashes: batch.info_hashes(index)?, error: Some(error()?) }));
            }
            AlertKind::TorrentRemoved => T::Removed(batch.info_hashes(index)?),
            AlertKind::MetadataReceived => T::MetadataReceived(batch.info_hashes(index)?),
            AlertKind::TorrentChecked => T::Checked,
            AlertKind::TorrentFinished => T::Finished,
            AlertKind::TorrentNeedCert => T::NeedCertificate,
            AlertKind::TorrentConflict => match TorrentInfo::new(batch.conflicting_metadata(index)?) {
                Some(metadata) => T::Conflict(metadata),
                None => return Ok(None),
            },
            AlertKind::SaveResumeData => T::ResumeData(AddParams(batch.params(index)?)),
            AlertKind::SaveResumeDataFailed if batch.is_unmodified(index)? => T::ResumeDataUnmodified,
            AlertKind::SaveResumeDataFailed => T::ResumeDataFailed(error()?),
            AlertKind::FastresumeRejected => T::ResumeDataRejected { path: batch.path(index)?, error: error()? },
            AlertKind::FileCompleted => T::FileCompleted(batch.file_index(index)?),
            AlertKind::FileError => T::FileError { path: batch.path(index)?, error: error()? },
            AlertKind::FilePriorities => T::FilePrioritiesSet,
            AlertKind::FileRenamed => T::FileRenamed {
                index: batch.file_index(index)?,
                path: batch.path(index)?,
                old_path: batch.old_path(index)?,
            },
            AlertKind::FileRenameFailed => T::FileRenameFailed { index: batch.file_index(index)?, error: error()? },
            AlertKind::StorageMoved => T::StorageMoved { path: batch.path(index)?, old_path: batch.old_path(index)? },
            AlertKind::StorageMovedFailed => T::StorageMoveFailed { path: batch.path(index)?, error: error()? },
            AlertKind::TrackerAnnounce => T::TrackerAnnounce(batch.tracker(index)?),
            AlertKind::TrackerReply => T::TrackerReply(batch.tracker(index)?),
            AlertKind::TrackerWarning => T::TrackerWarning(batch.tracker(index)?),
            AlertKind::TrackerError => T::TrackerError(batch.tracker(index)?, error()?),
            AlertKind::UrlSeed => {
                T::UrlSeedError { url: batch.path(index)?, message: batch.server_message(index)?, error: error()? }
            }
            _ => return Ok(SessionEvent::read(batch, index, kind)?.map(Self::Session)),
        };
        Ok(Some(Self::Torrent { key: TorrentKey::new(batch.torrent_key(index)?), event }))
    }
}

impl SessionEvent {
    fn read(batch: &ffi::AlertBatch, index: usize, kind: AlertKind) -> Result<Option<Self>> {
        let error = || batch.error(index);
        Ok(Some(match kind {
            AlertKind::ExternalIp => Self::ExternalIp(batch.peer(index)?.address),
            AlertKind::ListenSucceeded => Self::ListenSucceeded(batch.listen(index)?),
            AlertKind::ListenFailed => Self::ListenFailed(batch.listen(index)?, error()?),
            AlertKind::Portmap => Self::PortMapped(batch.portmap(index)?),
            AlertKind::PortmapError => Self::PortMapFailed(batch.portmap(index)?, error()?),
            AlertKind::PeerBlocked => {
                Self::PeerBlocked { peer: batch.peer(index)?, reason: batch.block_reason(index)? }
            }
            AlertKind::PeerBan => Self::PeerBanned(batch.peer(index)?),
            AlertKind::IpBan => Self::IpBanned(batch.peer(index)?.address),
            AlertKind::Performance => Self::Performance,
            AlertKind::SessionError => Self::Error(error()?),
            AlertKind::Socks5 => Self::Socks5Error { proxy: batch.peer(index)?, error: error()? },
            AlertKind::I2pError => Self::I2pError(error()?),
            AlertKind::AlertsDropped => Self::AlertsDropped,
            _ => return Ok(None),
        }))
    }
}
