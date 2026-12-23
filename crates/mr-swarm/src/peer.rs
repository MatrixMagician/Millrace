use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use mr_engine::{
    AddFailure, AddParams, Alert, AlertBody, DiskIo, Engine, EngineSettings, LibtorrentEngine, LoadLimits,
    SessionEvent, SessionOptions, SettingValue, TorrentEvent, TorrentHandle, TorrentKey,
};

/// Upstream's defaults.
pub const LIMITS: LoadLimits = LoadLimits {
    max_buffer_size: 100 << 20,
    max_pieces: 0x20_0000,
    max_decode_depth: 100,
    max_decode_tokens: 10_000_000,
};

const TIMEOUT: Duration = Duration::from_secs(30);

/// A session on the loopback interface that starts its torrents by itself.
pub struct Peer {
    pub engine: Box<dyn Engine>,
    pub port: u16,
    /// Whether to resume a torrent that the bridge stopped.
    pub resume_stopped: bool,
    wake: Receiver<()>,
    pending: std::collections::VecDeque<Alert>,
}

impl Peer {
    pub fn start(disk_io: DiskIo) -> Result<Self> {
        Self::start_on(disk_io, 0)
    }

    /// Port 0 selects a free one.
    pub fn start_on(disk_io: DiskIo, port: u16) -> Result<Self> {
        let engine = LibtorrentEngine::new(&settings(port), SessionOptions { disk_io, pex: true, i2p_pex: false })?;
        let (sender, wake) = channel();
        // The receiver may be gone while libtorrent shuts down.
        engine.set_alert_waker(Box::new(move || {
            let _ = sender.send(());
        }));
        engine.resume()?;
        let mut peer =
            Self { engine: Box::new(engine), port: 0, resume_stopped: true, wake, pending: Default::default() };
        peer.port = peer.wait_for("a listening socket", |alert| match &alert.body {
            AlertBody::Session(SessionEvent::ListenSucceeded(event)) => Some(event.local.port),
            _ => None,
        })?;
        Ok(peer)
    }

    /// Adds a torrent and waits for the answer. The outer error is a timeout.
    pub fn add(
        &mut self,
        mut params: AddParams,
        key: TorrentKey,
        save_path: &Path,
    ) -> Result<std::result::Result<Arc<dyn TorrentHandle>, AddFailure>> {
        let mut fields = params.fields();
        fields.save_path = save_path.to_str().context("non-UTF-8 path")?.to_owned();
        params.set_fields(&fields);
        self.engine.add_torrent(&params, key)?;
        self.wait_for("the add result", |alert| match &alert.body {
            AlertBody::Added { key: added, result } if *added == key => Some(result.clone().map(|added| added.handle)),
            _ => None,
        })
    }

    /// Waits for an event of one torrent.
    pub fn wait_for_event<T>(
        &mut self,
        what: &str,
        key: TorrentKey,
        mut pick: impl FnMut(&TorrentEvent) -> Option<T>,
    ) -> Result<T> {
        self.wait_for(what, |alert| match &alert.body {
            AlertBody::Torrent { key: from, event } if *from == Some(key) => pick(event),
            _ => None,
        })
    }

    /// Hands alerts to `pick` in order until it returns a value. Later alerts stay queued.
    pub fn wait_for<T>(&mut self, what: &str, mut pick: impl FnMut(&Alert) -> Option<T>) -> Result<T> {
        let deadline = Instant::now() + TIMEOUT;
        let mut seen = Vec::new();
        loop {
            while let Some(alert) = self.pending.pop_front() {
                if let Some(found) = pick(&alert) {
                    return Ok(found);
                }
                seen.push(alert.message);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if self.wake.recv_timeout(left).is_err() {
                bail!("no {what} within {TIMEOUT:?}. Alerts:\n{}", seen.join("\n"));
            }
            let mut alerts = Vec::new();
            self.engine.drain_alerts(&mut alerts)?;
            for alert in &alerts {
                self.start_if_stopped(alert)?;
            }
            self.pending.extend(alerts);
        }
    }

    /// Handles alerts for a while. The alert that a check ended may come after the one that the
    /// torrent is complete, and until it is handled the torrent stays stopped.
    pub fn run_for(&mut self, duration: Duration) -> Result<()> {
        let end = Instant::now() + duration;
        while self.wake.recv_timeout(end.saturating_duration_since(Instant::now())).is_ok() {
            let mut alerts = Vec::new();
            self.engine.drain_alerts(&mut alerts)?;
            alerts.iter().try_for_each(|alert| self.start_if_stopped(alert))?;
        }
        Ok(())
    }

    /// The bridge stops a torrent after a file check and after metadata arrives.
    fn start_if_stopped(&self, alert: &Alert) -> Result<()> {
        if self.resume_stopped
            && let AlertBody::Torrent {
                key: Some(key),
                event: TorrentEvent::Checked | TorrentEvent::MetadataReceived(_),
            } = &alert.body
            && let Some(handle) = self.engine.handle(*key)
        {
            handle.resume()?;
        }
        Ok(())
    }
}

fn settings(port: u16) -> EngineSettings {
    use SettingValue::{Bool, Int, Str};
    // Errors, peers, port mapping, storage, tracker, status, IP block, performance, file progress.
    let alert_mask = [0, 1, 2, 3, 4, 6, 8, 9, 21].iter().fold(0, |mask, bit| mask | 1 << bit);
    [
        ("alert_mask", Int(alert_mask)),
        ("listen_interfaces", Str(format!("127.0.0.1:{port}"))),
        ("user_agent", Str("mr-swarm".to_owned())),
        ("enable_dht", Bool(false)),
        ("enable_lsd", Bool(false)),
        ("enable_upnp", Bool(false)),
        ("enable_natpmp", Bool(false)),
        // Every peer of the swarm has the same address.
        ("allow_multiple_connections_per_ip", Bool(true)),
        // Stopping after metadata drops the only peer. The default makes it wait 60 seconds.
        ("min_reconnect_time", Int(1)),
        // A downloader that is stopped refuses every attempt. Keep trying until it runs again.
        ("max_failcount", Int(255)),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_owned(), value))
    .collect()
}
