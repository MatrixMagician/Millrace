use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use mr_net::{Reporter, Severity};

/// The values are those of the Web API.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogKind {
    Normal = 1,
    Info = 2,
    Warning = 4,
    Critical = 8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogMessage {
    pub id: u64,
    pub unix_seconds: u64,
    pub kind: LogKind,
    pub text: String,
}

/// A peer that was banned or refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoggedPeer {
    pub id: u64,
    pub unix_seconds: u64,
    pub address: String,
    /// False for a ban.
    pub blocked: bool,
    pub reason: String,
}

const CAPACITY: usize = 20_000;

type Listener = Box<dyn Fn(&LogMessage) + Send + Sync>;

/// The program's log: the last 20,000 messages and peers, and a listener that sees each new message.
#[derive(Default)]
pub struct Log {
    messages: Mutex<Recent<LogMessage>>,
    peers: Mutex<Recent<LoggedPeer>>,
    listener: Option<Listener>,
}

struct Recent<T> {
    next_id: u64,
    kept: VecDeque<T>,
}

impl<T> Default for Recent<T> {
    fn default() -> Self {
        Self { next_id: 0, kept: VecDeque::new() }
    }
}

impl<T: Clone> Recent<T> {
    fn add(&mut self, build: impl FnOnce(u64) -> T) -> T {
        let entry = build(self.next_id);
        self.next_id += 1;
        if self.kept.len() == CAPACITY {
            self.kept.pop_front();
        }
        self.kept.push_back(entry.clone());
        entry
    }

    fn since(&self, last_known: Option<u64>) -> Vec<T> {
        let first = self.next_id - self.kept.len() as u64;
        let skipped = last_known.map_or(0, |id| id.saturating_add(1).saturating_sub(first));
        self.kept.iter().skip(usize::try_from(skipped).unwrap_or(usize::MAX)).cloned().collect()
    }
}

impl Log {
    /// `listener` runs on the thread that logs, after the message is stored.
    pub fn with_listener(listener: impl Fn(&LogMessage) + Send + Sync + 'static) -> Self {
        Self { listener: Some(Box::new(listener)), ..Self::default() }
    }

    pub fn add(&self, kind: LogKind, text: impl Into<String>) {
        let unix_seconds = unix_time();
        let build = |id| LogMessage { id, unix_seconds, kind, text: text.into() };
        let message = lock(&self.messages).add(build);
        if let Some(listener) = &self.listener {
            listener(&message);
        }
    }

    /// Lets the services of `mr-net` write here.
    pub fn reporter(self: &Arc<Self>) -> Reporter {
        let log = Arc::clone(self);
        Reporter::new(move |severity, text| {
            let kind = match severity {
                Severity::Normal => LogKind::Normal,
                Severity::Info => LogKind::Info,
                Severity::Warning => LogKind::Warning,
                Severity::Critical => LogKind::Critical,
            };
            log.add(kind, text);
        })
    }

    /// Messages with a greater ID, or all of them.
    pub fn since(&self, last_known: Option<u64>) -> Vec<LogMessage> {
        lock(&self.messages).since(last_known)
    }

    pub fn add_peer(&self, address: &str, blocked: bool, reason: &str) {
        let (address, reason) = (address.to_owned(), reason.to_owned());
        lock(&self.peers).add(|id| LoggedPeer { id, unix_seconds: unix_time(), address, blocked, reason });
    }

    /// Peers with a greater ID, or all of them.
    pub fn peers_since(&self, last_known: Option<u64>) -> Vec<LoggedPeer> {
        lock(&self.peers).since(last_known)
    }
}

fn lock<T>(entries: &Mutex<Recent<T>>) -> MutexGuard<'_, Recent<T>> {
    entries.lock().unwrap_or_else(PoisonError::into_inner)
}

fn unix_time() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs())
}

#[cfg(test)]
mod tests {
    use super::{CAPACITY, Log, LogKind};

    #[test]
    fn readers_continue_where_they_stopped() {
        let log = Log::default();
        assert!(log.peers_since(None).is_empty());
        for number in 0..CAPACITY + 5 {
            log.add_peer(&number.to_string(), number % 2 == 0, "IP filter");
        }
        let all = log.peers_since(None);
        assert_eq!((all.len(), all[0].id, all[0].address.as_str()), (CAPACITY, 5, "5"));
        assert_eq!(log.peers_since(Some(1)).len(), CAPACITY);
        let last = CAPACITY as u64 + 4;
        let newest = log.peers_since(Some(last - 1));
        assert_eq!((newest.len(), newest[0].id, newest[0].blocked), (1, last, true));
        assert!(log.peers_since(Some(last)).is_empty() && log.peers_since(Some(u64::MAX)).is_empty());

        log.add(LogKind::Info, "a");
        assert_eq!(log.since(None)[0].id, 0);
    }
}
