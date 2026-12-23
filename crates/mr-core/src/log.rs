use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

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

const CAPACITY: usize = 20_000;

type Listener = Box<dyn Fn(&LogMessage) + Send + Sync>;

/// The program's log: the last 20,000 messages, and listeners that see each new one.
#[derive(Default)]
pub struct Log {
    messages: Mutex<Messages>,
    listener: Option<Listener>,
}

#[derive(Default)]
struct Messages {
    next_id: u64,
    kept: VecDeque<LogMessage>,
}

impl Log {
    /// `listener` runs on the thread that logs, after the message is stored.
    pub fn with_listener(listener: impl Fn(&LogMessage) + Send + Sync + 'static) -> Self {
        Self { listener: Some(Box::new(listener)), ..Self::default() }
    }

    pub fn add(&self, kind: LogKind, text: impl Into<String>) {
        let unix_seconds = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs());
        let message = {
            let mut messages = self.messages.lock().unwrap_or_else(PoisonError::into_inner);
            let message = LogMessage { id: messages.next_id, unix_seconds, kind, text: text.into() };
            messages.next_id += 1;
            if messages.kept.len() == CAPACITY {
                messages.kept.pop_front();
            }
            messages.kept.push_back(message.clone());
            message
        };
        if let Some(listener) = &self.listener {
            listener(&message);
        }
    }

    /// Messages with a greater ID, or all of them.
    pub fn since(&self, last_known: Option<u64>) -> Vec<LogMessage> {
        let messages = self.messages.lock().unwrap_or_else(PoisonError::into_inner);
        messages.kept.iter().filter(|message| last_known.is_none_or(|id| message.id > id)).cloned().collect()
    }
}
