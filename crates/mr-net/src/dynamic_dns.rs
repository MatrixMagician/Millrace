//! Tells a dynamic DNS service about the address of this computer. Ported from upstream's
//! `src/base/net/dnsupdater.cpp`, with the keys of `src/base/preferences.cpp`.

use std::net::{IpAddr, Ipv6Addr};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use jiff::civil::{Date, Time};
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan, ZonedDateTime};
use mr_config::{DateTime, Setting, SettingsStore, Value};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use tokio::task::AbortHandle;

use crate::{Downloaded, Downloader, Reporter, Request, Severity, Sites, parse_ipv4};

const CHECK_INTERVAL: Duration = Duration::from_secs(30 * 60);
const LAST_IP: &str = "DNSUpdater/lastIP";
const LAST_CHECK: &str = "DNSUpdater/lastUpdateTime";
/// The services refuse clients that do not name themselves.
const USER_AGENT: &str = concat!("Millrace/", env!("CARGO_PKG_VERSION"));

/// Follows the settings each time it is told to.
pub(crate) struct DynamicDns {
    tools: Tools,
    updater: Mutex<Option<Arc<Updater>>>,
}

#[derive(Clone)]
struct Tools {
    settings: Arc<SettingsStore>,
    downloader: Downloader,
    reporter: Reporter,
    sites: Sites,
}

// Every change is complete before the lock is released.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl DynamicDns {
    pub(crate) fn new(settings: Arc<SettingsStore>, downloader: Downloader, reporter: Reporter, sites: Sites) -> Self {
        Self { tools: Tools { settings, downloader, reporter, sites }, updater: Mutex::default() }
    }

    /// Starts, tells about new credentials or stops, as the settings say. Upstream runs this service only
    /// while it serves the WebUI. It needs a `tokio` runtime.
    pub fn configure(&self, serves_web_ui: bool) {
        if !serves_web_ui || !self.tools.settings.get("Preferences/DynDNS/Enabled", false) {
            return self.stop();
        }
        let mut updater = lock(&self.updater);
        match &*updater {
            Some(updater) => updater.update_credentials(),
            None => *updater = Some(Updater::start(self.tools.clone())),
        }
    }

    /// Keeps the last address and the time of the last check for the next start.
    pub fn stop(&self) {
        // Answers that are still to come find nobody.
        let Some(updater) = lock(&self.updater).take() else { return };
        let mut state = lock(&updater.state);
        state.stop_timer();
        let settings = &updater.tools.settings;
        if let Some(time) = state.last_check.and_then(to_stored) {
            settings.set(LAST_CHECK, &time);
        }
        let address = state.last_ip.map(|address| address.to_string()).unwrap_or_default();
        if address != settings.get(LAST_IP, String::new()) {
            settings.set(LAST_IP, &address);
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Condition {
    #[default]
    Good,
    /// Until the user changes something.
    InvalidCredentials,
    /// Until the service is switched off and on.
    Fatal,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Service {
    #[default]
    None,
    DynDns,
    NoIp,
}

#[derive(Default)]
struct State {
    last_ip: Option<IpAddr>,
    last_check: Option<Timestamp>,
    timer: Option<AbortHandle>,
    condition: Condition,
    service: Service,
    domain: String,
    user: String,
    password: String,
}

impl State {
    fn stop_timer(&mut self) {
        if let Some(timer) = self.timer.take() {
            timer.abort();
        }
    }

    /// Nothing more happens by itself.
    fn give_up(&mut self, condition: Condition) {
        self.stop_timer();
        self.last_ip = None;
        self.condition = condition;
    }
}

struct Updater {
    tools: Tools,
    state: Mutex<State>,
}

impl Updater {
    fn start(tools: Tools) -> Arc<Self> {
        let updater = Arc::new(Self { tools, state: Mutex::default() });
        updater.update_credentials();
        let settings = &updater.tools.settings;
        let last_check = DateTime::from_value(&settings.get(LAST_CHECK, Value::Invalid)).and_then(from_stored);
        {
            let mut state = lock(&updater.state);
            state.last_check = last_check;
            state.last_ip = parse_address(&settings.get(LAST_IP, String::new()));
        }
        // As upstream, this also runs with credentials that were just refused.
        updater.start_timer();
        let interval = CHECK_INTERVAL.as_secs() as i64;
        if last_check.is_none_or(|last| Timestamp::now().as_second() - last.as_second() > interval) {
            updater.check();
        }
        updater
    }

    fn start_timer(self: &Arc<Self>) {
        let updater = Arc::downgrade(self);
        let timer = tokio::spawn(async move {
            loop {
                tokio::time::sleep(CHECK_INTERVAL).await;
                let Some(updater) = updater.upgrade() else { return };
                updater.check();
            }
        });
        let mut state = lock(&self.state);
        state.stop_timer();
        state.timer = Some(timer.abort_handle());
    }

    fn log(&self, severity: Severity, text: &str) {
        self.tools.reporter.add(severity, text);
    }

    /// Asks which address this computer has, and passes on a new one.
    fn check(self: &Arc<Self>) {
        lock(&self.state).last_check = Some(Timestamp::now());
        let (updater, tools) = (Arc::downgrade(self), self.tools.clone());
        tokio::spawn(async move {
            let request =
                Request { url: &tools.sites.address_check, user_agent: Some(USER_AGENT), ..Request::default() };
            let Ok(Downloaded::Data(answer)) = tools.downloader.fetch(request).await else { return };
            let address = find_address(&String::from_utf8_lossy(&answer));
            if let Some(address) = address {
                Self::pass_on(updater, &tools, address).await;
            }
        });
    }

    async fn pass_on(updater: Weak<Self>, tools: &Tools, address: IpAddr) {
        let (url, user, password) = {
            let Some(updater) = updater.upgrade() else { return };
            let mut state = lock(&updater.state);
            if state.last_ip == Some(address) {
                return;
            }
            state.last_ip = Some(address);
            state.last_check = Some(Timestamp::now());
            let site = match state.service {
                Service::DynDns => &tools.sites.dyndns,
                Service::NoIp => &tools.sites.no_ip,
                Service::None => return,
            };
            (update_url(site, &state.domain, address), state.user.clone(), state.password.clone())
        };
        let request = Request {
            url: &url,
            user_agent: Some(USER_AGENT),
            credentials: (!user.is_empty() || !password.is_empty()).then_some((&user, &password)),
            ..Request::default()
        };
        // As upstream, a failure says nothing, and the next try comes with the next address.
        let Ok(Downloaded::Data(answer)) = tools.downloader.fetch(request).await else { return };
        if let Some(updater) = updater.upgrade() {
            updater.read_answer(&String::from_utf8_lossy(&answer));
        }
    }

    /// Ported from `processIPUpdateReply`.
    fn read_answer(&self, answer: &str) {
        let code = answer.split(' ').next().unwrap_or_default();
        let mut state = lock(&self.state);
        let (condition, text) = match code {
            "good" | "nochg" => {
                drop(state);
                return self.log(Severity::Info, "Your dynamic DNS was successfully updated.");
            }
            "911" | "dnserr" => {
                // The timer goes on, and any address is a new one then.
                state.last_ip = None;
                drop(state);
                let text =
                    "Dynamic DNS error: The service is temporarily unavailable, it will be retried in 30 minutes.";
                return self.log(Severity::Critical, text);
            }
            "nohost" => (
                Condition::InvalidCredentials,
                "Dynamic DNS error: hostname supplied does not exist under specified account.",
            ),
            "badauth" => (Condition::InvalidCredentials, "Dynamic DNS error: Invalid username/password."),
            "badagent" => (
                Condition::Fatal,
                "Dynamic DNS error: Millrace was blacklisted by the service, please submit a bug report at https://github.com/MatrixMagician/Millrace/issues.",
            ),
            "!donator" => (
                Condition::Fatal,
                "Dynamic DNS error: !donator was returned by the service, please submit a bug report at https://github.com/MatrixMagician/Millrace/issues.",
            ),
            "abuse" => (Condition::Fatal, "Dynamic DNS error: Your username was blocked due to abuse."),
            _ => {
                let condition = state.condition;
                return state.give_up(condition);
            }
        };
        state.give_up(condition);
        drop(state);
        self.log(Severity::Critical, text);
    }

    /// Ported from `updateCredentials`, which stops at the first setting that cannot be right and leaves
    /// those after it unread.
    fn update_credentials(self: &Arc<Self>) {
        let text = |name: &str, default: &str| {
            self.tools.settings.get(&format!("Preferences/DynDNS/{name}"), default.to_owned())
        };
        let refusal = {
            let mut state = lock(&self.state);
            if state.condition == Condition::Fatal {
                return;
            }
            let service = match text("Service", "DynDNS").as_str() {
                "None" => Service::None,
                "NoIP" => Service::NoIp,
                _ => Service::DynDns,
            };
            let mut has_change = std::mem::replace(&mut state.service, service) != service;
            let mut change = |slot: &mut String, new: String| {
                let is_new = *slot != new;
                *slot = new;
                has_change |= is_new;
                is_new
            };
            let is_short = |text: &str| text.encode_utf16().count() < 4;
            let refusal =
                if change(&mut state.domain, text("DomainName", "changeme.dyndns.org")) && !is_domain(&state.domain) {
                    Some("Dynamic DNS error: supplied domain name is invalid.")
                } else if change(&mut state.user, text("Username", "")) && is_short(&state.user) {
                    Some("Dynamic DNS error: supplied username is too short.")
                } else if change(&mut state.password, text("Password", "")) && is_short(&state.password) {
                    Some("Dynamic DNS error: supplied password is too short.")
                } else {
                    None
                };
            if refusal.is_some() {
                state.give_up(Condition::InvalidCredentials);
            } else if state.condition == Condition::InvalidCredentials && has_change {
                state.condition = Condition::Good;
            } else {
                return;
            }
            refusal
        };
        match refusal {
            Some(text) => self.log(Severity::Critical, text),
            None => {
                self.start_timer();
                self.check();
            }
        }
    }
}

/// Labels that start with a letter, and a last one of letters only.
fn is_domain(name: &str) -> bool {
    let Some((labels, last)) = name.rsplit_once('.') else { return false };
    let is_label = |label: &str| {
        label.len() <= 63
            && label.starts_with(|c: char| c.is_ascii_alphabetic())
            && label.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    };
    labels.split('.').all(is_label) && last.len() >= 2 && last.bytes().all(|byte| byte.is_ascii_alphabetic())
}

/// Reads a page such as `<body>Current IP Address: 203.0.113.7</body>`.
fn find_address(page: &str) -> Option<IpAddr> {
    const LABEL: &str = "Current IP Address:";
    let texts = page.match_indices(LABEL).map(|(index, _)| &page[index + LABEL.len()..]);
    let mut addresses = texts.filter(|text| text.starts_with(char::is_whitespace)).filter_map(|text| {
        let (address, rest) = text.split_at(text.find('<')?);
        rest.starts_with("</body>").then_some(address)
    });
    parse_address(addresses.next()?)
}

fn parse_address(text: &str) -> Option<IpAddr> {
    let text = text.trim();
    parse_ipv4(text).map(IpAddr::V4).or_else(|| text.parse::<Ipv6Addr>().ok().map(IpAddr::V6))
}

fn update_url(site: &str, domain: &str, address: IpAddr) -> String {
    const ENCODED: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'.').remove(b'_').remove(b'~');
    format!("{site}/nic/update?hostname={}&myip={address}", utf8_percent_encode(domain, ENCODED))
}

const EPOCH: Date = Date::constant(1970, 1, 1);
const EPOCH_JULIAN_DAY: i64 = 2_440_588;

fn from_stored(time: DateTime) -> Option<Timestamp> {
    let days = time.julian_day.checked_sub(EPOCH_JULIAN_DAY)?;
    let midnight = EPOCH.checked_add(jiff::Span::new().try_days(days).ok()?).ok()?.to_datetime(Time::midnight());
    let local = midnight.checked_add(i64::from(time.milliseconds).milliseconds()).ok()?;
    let zone = if time.is_utc { TimeZone::UTC } else { TimeZone::system() };
    Some(local.to_zoned_datetime(zone).ok()?.timestamp())
}

fn to_stored(time: Timestamp) -> Option<DateTime> {
    let local = ZonedDateTime::new(time, TimeZone::system()).datetime();
    let since_midnight = local.time().duration_since(Time::midnight()).as_millis();
    Some(DateTime {
        julian_day: EPOCH_JULIAN_DAY + local.date().duration_since(EPOCH).as_hours() / 24,
        milliseconds: u32::try_from(since_midnight).ok()?,
        is_utc: false,
    })
}

#[cfg(test)]
mod tests {
    use super::{find_address, from_stored, is_domain, to_stored, update_url};

    #[test]
    fn a_domain_has_labels_that_start_with_a_letter() {
        for name in ["my.example.org", "a-1.b.co", "x.dyndns.org"] {
            assert!(is_domain(name), "{name}");
        }
        for name in ["", "bad", "1a.org", "-a.org", "a..org", "a.b1", "a.b", "a b.org", ".org", "a_b.org", "é.org"] {
            assert!(!is_domain(name), "{name}");
        }
    }

    #[test]
    fn finds_the_address_in_the_page() {
        let find = |page: &str| find_address(page).map(|address| address.to_string());
        let page = "<html><body>Current IP Address: 203.0.113.7</body></html>";
        assert_eq!(find(page).as_deref(), Some("203.0.113.7"));
        assert_eq!(find("Current IP Address:\n 2001:db8::1</body>").as_deref(), Some("2001:db8::1"));
        for page in
            ["", "Current IP Address:1.2.3.4</body>", "Current IP Address: x</body>", "Current IP Address: 1.2.3.4<p>"]
        {
            assert_eq!(find(page), None, "{page}");
        }
    }

    #[test]
    fn a_domain_cannot_add_parameters() {
        let url = update_url("https://host", "a&myip=1#%", "2001:db8::1".parse().unwrap());
        assert_eq!(url, "https://host/nic/update?hostname=a%26myip%3D1%23%25&myip=2001:db8::1");
    }

    #[test]
    fn times_survive_the_settings_file() {
        let time = jiff::Timestamp::from_second(1_798_117_945).unwrap();
        assert_eq!(from_stored(to_stored(time).unwrap()), Some(time));
        let utc = mr_config::DateTime { julian_day: 2_461_399, milliseconds: 47_545_000, is_utc: true };
        assert_eq!(from_stored(utc), Some(time));
    }
}
