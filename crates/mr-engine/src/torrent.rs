use cxx::UniquePtr;
use mr_lt_sys::{CreateProgress, ffi};

use crate::{CreateRequest, CreatedTorrent, LoadLimits, Metadata, ParamsFields, ParamsInfo, Result, TorrentStatus};

/// What to add to a session, from a torrent file, a magnet link or saved resume data.
pub struct AddParams(pub(crate) UniquePtr<ffi::AddParams>);

impl AddParams {
    pub fn from_torrent(data: &[u8], limits: LoadLimits) -> Result<Self> {
        Ok(Self(ffi::params_from_torrent(data, limits)?))
    }

    pub fn from_magnet(uri: &str) -> Result<Self> {
        Ok(Self(ffi::params_from_magnet(uri)?))
    }

    pub fn from_resume_data(data: &[u8], limits: LoadLimits) -> Result<Self> {
        Ok(Self(ffi::params_from_resume(data, limits)?))
    }

    pub fn fields(&self) -> ParamsFields {
        self.0.fields()
    }

    pub fn set_fields(&mut self, fields: &ParamsFields) {
        self.0.pin_mut().set_fields(fields);
    }

    pub fn info(&self) -> ParamsInfo {
        self.0.info()
    }

    pub fn metadata(&self) -> Option<TorrentInfo> {
        TorrentInfo::new(self.0.metadata())
    }

    pub fn set_metadata(&mut self, metadata: &TorrentInfo) {
        self.0.pin_mut().set_metadata(&metadata.0);
    }

    /// Copies the metadata, comment, creator and creation date.
    pub fn copy_metadata(&mut self, from: &Self) {
        self.0.pin_mut().copy_metadata(&from.0);
    }

    /// Whether these parameters say which pieces are already complete.
    pub fn has_pieces(&self) -> bool {
        self.0.has_pieces()
    }

    pub fn clear_pieces(&mut self) {
        self.0.pin_mut().clear_pieces();
    }

    /// Copies complete, verified and partial pieces.
    pub fn copy_pieces(&mut self, from: &Self) {
        self.0.pin_mut().copy_pieces(&from.0);
    }

    pub fn to_resume_data(&self) -> Result<Vec<u8>> {
        Ok(self.0.to_resume_data()?)
    }

    /// Fails for a torrent without metadata.
    pub fn to_torrent_file(&self) -> Result<Vec<u8>> {
        Ok(self.0.to_torrent_file()?)
    }
}

impl Clone for AddParams {
    fn clone(&self) -> Self {
        Self(self.0.duplicate())
    }
}

/// The parsed `info` dictionary of a torrent.
pub struct TorrentInfo(pub(crate) UniquePtr<ffi::TorrentInfo>);

impl TorrentInfo {
    pub(crate) fn new(info: UniquePtr<ffi::TorrentInfo>) -> Option<Self> {
        (!info.is_null()).then_some(Self(info))
    }

    pub fn describe(&self) -> Result<Metadata> {
        Ok(self.0.describe()?)
    }

    /// Concatenated SHA-1 hashes. Empty for a v2-only torrent.
    pub fn piece_hashes(&self) -> Vec<u8> {
        self.0.piece_hashes()
    }

    pub fn info_section(&self) -> Vec<u8> {
        self.0.info_section()
    }
}

impl Clone for TorrentInfo {
    fn clone(&self) -> Self {
        Self(self.0.duplicate())
    }
}

/// Reads and hashes every file, so it blocks. `on_piece` gets the piece and the total, and returns
/// false to cancel.
pub fn create_torrent(
    request: &CreateRequest,
    on_piece: impl Fn(i32, i32) -> bool + Send + Sync + 'static,
) -> Result<CreatedTorrent> {
    Ok(ffi::create_torrent(request, &CreateProgress::new(on_piece))?)
}

/// How many pieces the torrent of `request` would have. Reads no file.
pub fn count_pieces(request: &CreateRequest) -> Result<i32> {
    Ok(ffi::count_pieces(request)?)
}

/// `lt::torrent_status::state_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TorrentState {
    CheckingFiles,
    DownloadingMetadata,
    Downloading,
    Finished,
    Seeding,
    CheckingResumeData,
    /// A value libtorrent no longer uses.
    Unknown,
}

impl From<&TorrentStatus> for TorrentState {
    fn from(status: &TorrentStatus) -> Self {
        match status.state {
            1 => Self::CheckingFiles,
            2 => Self::DownloadingMetadata,
            3 => Self::Downloading,
            4 => Self::Finished,
            5 => Self::Seeding,
            7 => Self::CheckingResumeData,
            _ => Self::Unknown,
        }
    }
}
