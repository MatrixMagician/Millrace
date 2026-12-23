//! Questions that only the engine can answer. They wait for it on a thread that may block.
//! `None` means that the torrent is gone.

use mr_engine::{PeerInfo, TorrentHandle};
use tokio::task::spawn_blocking;

use crate::{CoreHandle, TorrentId};

impl CoreHandle {
    async fn ask<T: Default + Send + 'static>(
        &self,
        id: TorrentId,
        question: impl FnOnce(&dyn TorrentHandle) -> mr_engine::Result<T> + Send + 'static,
    ) -> Option<T> {
        self.call(move |session| session.ask(id, question)).await??.await.ok()
    }

    pub async fn peers(&self, id: TorrentId) -> Option<Vec<PeerInfo>> {
        self.ask(id, |torrent| torrent.peers()).await
    }

    /// Peers that have each piece. Empty while seeding and without metadata.
    pub async fn piece_availability(&self, id: TorrentId) -> Option<Vec<i32>> {
        self.ask(id, |torrent| torrent.piece_availability()).await
    }

    /// Pieces that are being downloaded.
    pub async fn downloading_pieces(&self, id: TorrentId) -> Option<Vec<i32>> {
        self.ask(id, |torrent| Ok(torrent.download_queue()?.into_iter().map(|piece| piece.index).collect())).await
    }

    /// Concatenated SHA-1 hashes. Empty for a v2-only torrent and without metadata.
    pub async fn piece_hashes(&self, id: TorrentId) -> Option<Vec<u8>> {
        let info = self.call(move |session| session.torrent_info(id)).await??;
        spawn_blocking(move || info.map(|info| info.piece_hashes()).unwrap_or_default()).await.ok()
    }

    /// The torrent as a file. The error is the text for the user.
    pub async fn export(&self, id: TorrentId) -> Option<Result<Vec<u8>, String>> {
        let Some(params) = self.call(move |session| session.exported(id)).await?? else {
            return Some(Err("Missing metadata".to_owned()));
        };
        let write = move || params.to_torrent_file().map_err(|error| error.to_string());
        Some(spawn_blocking(write).await.unwrap_or_else(|error| Err(error.to_string())))
    }
}
