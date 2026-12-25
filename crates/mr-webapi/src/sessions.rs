//! Web sessions and failed logins. Ported from upstream's `websession.cpp` and `webapplication.cpp`.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::prelude::BASE64_STANDARD;

use crate::api::SessionState;

/// Safari forgets cookies after 7 days, so an active session renews its cookie at least daily.
const MAX_COOKIE_AGE: Duration = Duration::from_secs(24 * 60 * 60);
/// A cookie without an end still needs a date. This is the average year of `std::chrono`.
const DISTANT_FUTURE: Duration = Duration::from_secs(31_556_952);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionKind {
    Cookie,
    ApiKey,
}

struct WebSession {
    kind: SessionKind,
    last_used: Instant,
    /// Only for `Cookie`.
    renew_cookie_at: Instant,
    state: Arc<SessionState>,
}

impl WebSession {
    fn has_expired(&self, timeout: Option<Duration>, now: Instant) -> bool {
        self.kind == SessionKind::Cookie && timeout.is_some_and(|timeout| now - self.last_used > timeout)
    }
}

/// The session of one request.
#[derive(Clone)]
pub struct CurrentSession {
    pub id: String,
    pub state: Arc<SessionState>,
}

#[derive(Clone, Copy, Debug)]
pub struct SessionLimits {
    /// `None` keeps sessions for ever.
    pub timeout: Option<Duration>,
    pub count: Option<usize>,
}

#[derive(Default)]
pub struct Sessions(HashMap<String, WebSession>);

impl Sessions {
    pub fn find(&mut self, id: &str, kind: SessionKind, limits: SessionLimits) -> Option<CurrentSession> {
        let now = Instant::now();
        let session = self.0.get_mut(id).filter(|session| session.kind == kind)?;
        if session.has_expired(limits.timeout, now) {
            self.0.remove(id);
            return None;
        }
        session.last_used = now;
        Some(CurrentSession { id: id.to_owned(), state: Arc::clone(&session.state) })
    }

    pub fn start(&mut self, limits: SessionLimits) -> CurrentSession {
        let id = BASE64_STANDARD.encode(rand::random::<[u8; 24]>());
        self.insert(id, SessionKind::Cookie, limits)
    }

    /// The least recently used sessions make room for the new one.
    pub fn insert(&mut self, id: String, kind: SessionKind, limits: SessionLimits) -> CurrentSession {
        let now = Instant::now();
        self.0.retain(|_, session| !session.has_expired(limits.timeout, now));
        while limits.count.is_some_and(|count| self.0.len() >= count) {
            let oldest = self.0.iter().min_by_key(|(_, session)| session.last_used).map(|(id, _)| id.clone());
            let Some(oldest) = oldest else {
                break;
            };
            self.0.remove(&oldest);
        }
        let state = Arc::new(SessionState::default());
        self.0.insert(id.clone(), WebSession { kind, last_used: now, renew_cookie_at: now, state: Arc::clone(&state) });
        CurrentSession { id, state }
    }

    pub fn end(&mut self, id: &str) {
        self.0.remove(id);
    }

    /// How long the new cookie is valid, if it is time to send one.
    pub fn renew_cookie(&mut self, id: &str, limits: SessionLimits) -> Option<Duration> {
        let now = Instant::now();
        let session = self.0.get_mut(id).filter(|session| session.renew_cookie_at <= now)?;
        let valid_for = limits.timeout.unwrap_or(DISTANT_FUTURE);
        session.renew_cookie_at = now + Duration::from_secs(valid_for.as_secs() / 2).min(MAX_COOKIE_AGE);
        Some(valid_for)
    }

    /// The next answer to each client carries its cookie again.
    pub fn renew_all_cookies(&mut self) {
        let now = Instant::now();
        self.0.values_mut().for_each(|session| session.renew_cookie_at = now);
    }
}

#[derive(Default)]
struct FailedLogin {
    count: u32,
    banned_until: Option<Instant>,
}

#[derive(Default)]
pub struct FailedLogins(HashMap<IpAddr, FailedLogin>);

impl FailedLogins {
    /// A ban that has ended clears the count.
    pub fn is_banned(&mut self, client: IpAddr) -> bool {
        let Some(until) = self.0.get(&client).and_then(|failed| failed.banned_until) else {
            return false;
        };
        let is_banned = Instant::now() < until;
        if !is_banned {
            self.0.remove(&client);
        }
        is_banned
    }

    pub fn forget(&mut self, client: IpAddr) {
        self.0.remove(&client);
    }

    pub fn count(&self, client: IpAddr) -> u32 {
        self.0.get(&client).map_or(0, |failed| failed.count)
    }

    pub fn add(&mut self, client: IpAddr, limit: u32, ban: Option<Duration>) {
        let failed = self.0.entry(client).or_default();
        failed.count += 1;
        if failed.count >= limit {
            failed.banned_until = ban.map(|ban| Instant::now() + ban);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ended_session_leaves_nothing_behind() {
        let limits = SessionLimits { timeout: None, count: Some(2) };
        let mut sessions = Sessions::default();
        let start = |sessions: &mut Sessions, limits| {
            let CurrentSession { id, state } = sessions.start(limits);
            (id, Arc::downgrade(&state))
        };
        let (first, first_state) = start(&mut sessions, limits);
        let (_, second_state) = start(&mut sessions, limits);
        assert!(first_state.upgrade().is_some() && second_state.upgrade().is_some());
        sessions.end(&first);
        assert!(first_state.upgrade().is_none(), "after a logout");

        start(&mut sessions, limits);
        std::thread::sleep(Duration::from_millis(5));
        let (last, last_state) = start(&mut sessions, limits);
        assert!(second_state.upgrade().is_none(), "after others took its place");

        let limits = SessionLimits { timeout: Some(Duration::ZERO), count: None };
        std::thread::sleep(Duration::from_millis(5));
        assert!(sessions.find(&last, SessionKind::Cookie, limits).is_none());
        assert!(last_state.upgrade().is_none(), "after its time");
    }
}
