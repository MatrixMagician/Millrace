//! Updates of a dynamic DNS service on the loopback interface. The requests and the messages are those
//! recorded from the running qBittorrent 5.3.1.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use jiff::Timestamp;

use crate::tests::{Answer, Profile, Server, header, ok, path, reply, wait_until};
use crate::{DynamicDns, Reporter, Severity, Sites};

const PAGE: &str = "<html><body>Current IP Address: 203.0.113.7</body></html>";
const CHECK: &str = "/address_check";
const UPDATE: &str = "/no_ip/nic/update?hostname=my.example.org&myip=203.0.113.7";
const UPDATED: &str = "Your dynamic DNS was successfully updated.";

/// The paths that were asked for, and the messages.
type Outcome = (Vec<String>, Vec<(Severity, String)>);

struct Rig {
    server: Server,
    profile: Profile,
    service: DynamicDns,
    log: Arc<Mutex<Vec<(Severity, String)>>>,
    page: Arc<Mutex<&'static str>>,
}

impl Rig {
    /// `answer` is that to an update.
    async fn new(answer: impl Fn(&str) -> Answer + Send + Sync + 'static) -> Self {
        let page = Arc::new(Mutex::new(PAGE));
        let shown = Arc::clone(&page);
        let server = Server::start(move |head| match path(head) {
            CHECK => ok(shown.lock().unwrap().as_bytes()),
            _ => answer(head),
        });
        let server = server.await;
        let profile = Profile::new();
        let log = Arc::new(Mutex::new(Vec::new()));
        let lines = Arc::clone(&log);
        let reporter = Reporter::new(move |severity, text| lines.lock().unwrap().push((severity, text)));
        let sites = Sites::at(&server.url(""));
        let service = DynamicDns::new(Arc::clone(&profile.settings), profile.downloader(), reporter, sites);
        let rig = Self { server, profile, service, log, page };
        for (name, value) in [
            ("Enabled", "true"),
            ("Service", "NoIP"),
            ("DomainName", "my.example.org"),
            ("Username", "usér"),
            ("Password", "p@ss w:d"),
        ] {
            rig.set(name, value);
        }
        rig
    }

    fn set(&self, name: &str, value: &str) {
        self.profile.set(&format!("Preferences/DynDNS/{name}"), value);
    }

    /// Follows the settings, and returns the paths that this led to and the messages. Waits until there are as many as
    /// expected, and then a little for more.
    async fn configure(&self, requests: usize, messages: usize) -> Outcome {
        let known = self.server.requests().len();
        self.log.lock().unwrap().clear();
        self.service.configure(true);
        wait_until(|| self.server.requests().len() >= known + requests && self.log.lock().unwrap().len() >= messages)
            .await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let requests = self.server.requests()[known..].iter().map(|head| path(head).to_owned()).collect();
        (requests, self.log.lock().unwrap().clone())
    }

    async fn assert_configures(&self, expected: Outcome, case: &str) {
        assert_eq!(self.configure(expected.0.len(), expected.1.len()).await, expected, "{case}");
    }

    fn stored_ip(&self) -> String {
        self.profile.settings.get("DNSUpdater/lastIP", String::new())
    }
}

fn info(text: &str) -> Vec<(Severity, String)> {
    vec![(Severity::Info, text.to_owned())]
}

fn critical(text: &str) -> Vec<(Severity, String)> {
    vec![(Severity::Critical, format!("Dynamic DNS error: {text}"))]
}

fn nothing() -> Outcome {
    (vec![], vec![])
}

#[tokio::test]
async fn a_new_address_is_passed_on_once() {
    let rig = Rig::new(|_| ok(b"good 203.0.113.7")).await;
    rig.assert_configures((vec![CHECK.to_owned(), UPDATE.to_owned()], info(UPDATED)), "").await;
    for head in rig.server.requests() {
        assert_eq!(header(&head, "user-agent"), Some(concat!("Millrace/", env!("CARGO_PKG_VERSION"))));
        assert_eq!(header(&head, "authorization"), None);
        assert!(!header(&head, "referer").unwrap().contains('@'), "{head}");
    }
    rig.assert_configures(nothing(), "").await;
    rig.set("Username", "another");
    rig.assert_configures(nothing(), "").await;

    rig.set("Enabled", "false");
    rig.assert_configures(nothing(), "").await;
    assert_eq!(rig.stored_ip(), "203.0.113.7");
    assert!(
        rig.profile.file().contains("lastUpdateTime=\"@DateTime(")
            || rig.profile.file().contains("lastUpdateTime=@DateTime(")
    );
    rig.set("Enabled", "true");
    rig.assert_configures(nothing(), "").await;
}

#[tokio::test]
async fn an_old_check_is_repeated_but_a_known_address_is_not_passed_on() {
    let rig = Rig::new(|_| ok(b"good")).await;
    rig.profile.set("DNSUpdater/lastIP", "203.0.113.7");
    let day = 2_440_588 + Timestamp::now().as_second() / 86_400;
    let yesterday = mr_config::DateTime { julian_day: day - 1, milliseconds: 0, is_utc: true };
    rig.profile.settings.set("DNSUpdater/lastUpdateTime", &yesterday);
    rig.assert_configures((vec![CHECK.to_owned()], vec![]), "").await;
}

#[tokio::test]
async fn the_password_goes_only_to_a_server_that_asks_for_it() {
    for refuses in [false, true] {
        let rig = Rig::new(move |head| {
            if refuses || header(head, "authorization").is_none() {
                reply("401 Unauthorized", &["WWW-Authenticate: Basic realm=\"x\""], b"badauth")
            } else {
                ok(b"nochg 203.0.113.7")
            }
        });
        let rig = rig.await;
        let (requests, log) = rig.configure(3, usize::from(!refuses)).await;
        assert_eq!(requests, [CHECK, UPDATE, UPDATE]);
        // Latin-1, as upstream sends it.
        let sent = rig.server.requests().into_iter().map(|head| header(&head, "authorization").map(str::to_owned));
        assert_eq!(sent.collect::<Vec<_>>(), [None, None, Some("Basic dXPpcjpwQHNzIHc6ZA==".to_owned())]);
        assert_eq!(log, if refuses { vec![] } else { info(UPDATED) });
    }
}

#[tokio::test]
async fn a_redirect_does_not_carry_the_password_to_another_server() {
    let ask = |_: &str| reply("401 Unauthorized", &["WWW-Authenticate: Basic"], b"");
    let other = Server::start(ask).await;
    let target = format!("Location: {}", other.url("/x"));
    let rig = Rig::new(move |_| reply("302 Found", &[&target], b"")).await;
    rig.configure(2, 0).await;
    wait_until(|| !other.requests().is_empty()).await;
    let requests = other.requests();
    assert_eq!((requests.len(), header(&requests[0], "authorization")), (1, None));
}

#[tokio::test]
async fn the_answer_decides_what_comes_next() {
    let both = || vec![CHECK.to_owned(), UPDATE.to_owned()];
    let bugs = "please submit a bug report at https://github.com/MatrixMagician/Millrace/issues.";
    let unavailable = "The service is temporarily unavailable, it will be retried in 30 minutes.";
    let no_host = "hostname supplied does not exist under specified account.";
    let cases = [
        ("nohost", critical(no_host), both()),
        ("badauth x", critical("Invalid username/password."), both()),
        ("badagent", critical(&format!("Millrace was blacklisted by the service, {bugs}")), vec![]),
        ("!donator", critical(&format!("!donator was returned by the service, {bugs}")), vec![]),
        ("abuse", critical("Your username was blocked due to abuse."), vec![]),
        ("911", critical(unavailable), vec![]),
        ("dnserr", critical(unavailable), vec![]),
        ("what", vec![], vec![]),
    ];
    for (answer, log, next) in cases {
        let rig = Rig::new(move |_| ok(answer.as_bytes())).await;
        rig.assert_configures((both(), log.clone()), answer).await;
        rig.set("Password", "other");
        let expected = if next.is_empty() { vec![] } else { log };
        rig.assert_configures((next, expected), answer).await;
        rig.service.stop();
        assert_eq!(rig.stored_ip(), "", "{answer}");
    }
}

#[tokio::test]
async fn settings_that_cannot_be_right_are_named() {
    let cases = [
        ("DomainName", "bad", "supplied domain name is invalid.", "/no_ip/nic/update?hostname=bad&myip=203.0.113.7"),
        ("Username", "abc", "supplied username is too short.", UPDATE),
        ("Password", "abc", "supplied password is too short.", UPDATE),
    ];
    for (name, value, text, update) in cases {
        let rig = Rig::new(|_| ok(b"good")).await;
        rig.set(name, value);
        // As upstream, which goes on to check the address at the start all the same.
        let expected = [critical(text), info(UPDATED)].concat();
        rig.assert_configures((vec![CHECK.to_owned(), update.to_owned()], expected), name).await;
        rig.set(name, "fixed.example.org");
        rig.assert_configures((vec![CHECK.to_owned()], vec![]), name).await;
        // While it runs, a bad value only stops it.
        rig.set(name, value);
        rig.assert_configures((vec![], critical(text)), name).await;
    }
}

#[tokio::test]
async fn a_page_without_an_address_changes_nothing() {
    let rig = Rig::new(|_| ok(b"good")).await;
    *rig.page.lock().unwrap() = "<body>try again</body>";
    rig.assert_configures((vec![CHECK.to_owned()], vec![]), "").await;
}

#[tokio::test]
async fn it_runs_only_beside_the_web_ui_and_only_if_switched_on() {
    let rig = Rig::new(|_| ok(b"good")).await;
    rig.service.configure(false);
    rig.set("Enabled", "false");
    rig.assert_configures(nothing(), "").await;
    assert!(!rig.profile.settings.contains("DNSUpdater/lastUpdateTime"));
}
