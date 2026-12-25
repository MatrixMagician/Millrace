//! The network services of the running program. Every server is on the loopback interface.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::thread::{sleep, spawn};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use flate2::Compression;
use flate2::write::GzEncoder;
use mr_swarm::{Seed, free_port};
use serde_json::{Value, json};
use tempfile::TempDir;

const PATIENCE: Duration = Duration::from_secs(30);

/// A program that only talks to this machine and lets it in without a login.
struct Rig {
    root: TempDir,
    web_port: u16,
    program: Option<Child>,
    /// Stands in for the servers on the internet.
    site: Site,
}

impl Drop for Rig {
    fn drop(&mut self) {
        if let Some(program) = &mut self.program {
            let _ = program.kill();
            let _ = program.wait();
        }
    }
}

impl Rig {
    fn new() -> Result<Self> {
        let rig = Self { root: tempfile::tempdir()?, web_port: free_port()?, program: None, site: Site::start()? };
        fs::create_dir_all(rig.path("millrace/config"))?;
        Ok(rig)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    /// `settings` are further sections of the settings file.
    fn start(&mut self, settings: &str) -> Result<()> {
        let text = format!(
            "[BitTorrent]\nSession\\InterfaceAddress=127.0.0.1\nSession\\Port=0\nSession\\DHTEnabled=false\n\
             Session\\LSDEnabled=false\nSession\\MultiConnectionsPerIp=true\nSession\\RefreshInterval=100\n\
             [Meta]\nMigrationVersion=12\n[WebUI]\nLocalHostAuth=false\n{settings}\n"
        );
        fs::write(self.path("millrace/config/millrace.conf"), text)?;
        let program = Command::new(env!("CARGO_BIN_EXE_millrace-nox"))
            .arg(format!("--profile={}", self.root.path().display()))
            .arg(format!("--webui-port={}", self.web_port))
            .env("MILLRACE_TEST_SITE", format!("http://127.0.0.1:{}", self.site.port))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()?;
        self.program = Some(program);
        self.wait_for_log("WebUI: Now listening")
    }

    fn log(&self) -> String {
        fs::read_to_string(self.path("millrace/data/logs/millrace.log")).unwrap_or_default()
    }

    /// How often the threads of the program have gone to sleep so far.
    fn sleeps(&self) -> Result<u64> {
        let id = self.program.as_ref().context("the program runs")?.id();
        let mut sleeps = 0;
        for thread in fs::read_dir(format!("/proc/{id}/task"))? {
            // A thread may end meanwhile.
            let status = fs::read_to_string(thread?.path().join("status")).unwrap_or_default();
            let count = status.lines().find_map(|line| line.strip_prefix("voluntary_ctxt_switches:"));
            sleeps += count.map_or(Ok(0), |count| count.trim().parse::<u64>())?;
        }
        Ok(sleeps)
    }

    fn wait_for_log(&self, text: &str) -> Result<()> {
        let deadline = Instant::now() + PATIENCE;
        while !self.log().contains(text) {
            ensure!(Instant::now() < deadline, "no {text:?} in the log:\n{}", self.log());
            sleep(Duration::from_millis(10));
        }
        Ok(())
    }

    fn request(&self, head: &str, body: &str) -> Result<String> {
        let mut stream = TcpStream::connect(("127.0.0.1", self.web_port))?;
        write!(
            stream,
            "{head} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\
             Content-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{body}",
            self.web_port,
            body.len()
        )?;
        let mut answer = String::new();
        stream.read_to_string(&mut answer)?;
        ensure!(answer.starts_with("HTTP/1.1 2"), "{answer}");
        Ok(answer.split_once("\r\n\r\n").context("an answer has a body")?.1.to_owned())
    }

    fn post(&self, action: &str, form: &str) -> Result<()> {
        self.request(&format!("POST /api/v2/{action}"), form).map(drop)
    }

    /// The texts must not need an escape in a form.
    fn set(&self, preferences: &Value) -> Result<()> {
        self.post("app/setPreferences", &format!("json={preferences}"))
    }
}

/// Tells the requests that it gets.
struct Site {
    port: u16,
    requests: Receiver<String>,
}

impl Site {
    fn start() -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let (sender, requests) = channel();
        let serve = move |stream: TcpStream| -> Result<String> {
            let mut lines = BufReader::new(&stream).lines();
            let line = lines.next().context("a request has a line")??;
            while !lines.next().context("a request has an end")??.is_empty() {}
            let target = line.split(' ').nth(1).context("a request has a target")?.to_owned();
            let mut countries = GzEncoder::new(Vec::new(), Compression::default());
            countries.write_all(include_bytes!("../../mr-net/testdata/countries.mmdb"))?;
            let countries = countries.finish()?;
            let feed = format!(
                "<rss version='2.0'><channel><title>Shows</title><item><title>Film</title><guid>1</guid>\
                 <enclosure url='http://127.0.0.1:{port}/torrent/film' type='application/x-bittorrent'/>\
                 </item></channel></rss>"
            );
            let body: &[u8] = match target.split('/').nth(1) {
                Some("address_check") => b"<body>Current IP Address: 203.0.113.7</body>",
                Some("geoip") => &countries,
                Some("dyndns") => b"good 203.0.113.7",
                Some("feed") => feed.as_bytes(),
                Some("torrent") => include_bytes!("../../../tests/parity/fixtures/torrents/v1.torrent"),
                _ => b"",
            };
            write!(&stream, "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n", body.len())?;
            (&stream).write_all(body)?;
            Ok(target)
        };
        spawn(move || {
            for stream in listener.incoming().flatten() {
                if let Ok(target) = serve(stream) {
                    let _ = sender.send(target);
                }
            }
        });
        Ok(Self { port, requests })
    }

    fn next(&self) -> Result<String> {
        self.requests.recv_timeout(PATIENCE).context("no request")
    }
}

/// Takes every mail and gives its commands back, with the message as one of them.
fn mail_server() -> Result<(u16, Receiver<Vec<String>>)> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let (sender, mails) = channel();
    let serve = move |stream: TcpStream| -> Result<Vec<String>> {
        let mut input = BufReader::new(stream.try_clone()?);
        let mut output = stream;
        output.write_all(b"220 hello\r\n")?;
        let mut commands = Vec::new();
        loop {
            let mut line = String::new();
            if input.read_line(&mut line)? == 0 {
                return Ok(commands);
            }
            if line == "data\r\n" {
                output.write_all(b"354 go\r\n")?;
                line.clear();
                while !line.ends_with("\r\n.\r\n") {
                    ensure!(input.read_line(&mut line)? > 0, "half a message");
                }
            }
            commands.push(line);
            output.write_all(b"250 ok\r\n")?;
        }
    };
    spawn(move || {
        for stream in listener.incoming().flatten() {
            if let Ok(commands) = serve(stream) {
                let _ = sender.send(commands);
            }
        }
    });
    Ok((port, mails))
}

/// The recipient, the subject and the text of a mail.
fn read_mail(mails: &Receiver<Vec<String>>) -> Result<(String, String, String)> {
    let commands = mails.recv_timeout(PATIENCE).context("no mail")?;
    let recipient = commands.iter().find_map(|command| command.strip_prefix("rcpt to:")).context("no recipient")?;
    let message = commands.iter().find(|command| command.starts_with("Date: ")).context("no message")?;
    let (head, body) = message.split_once("\r\n\r\n").context("no body")?;
    let subject = head.lines().find_map(|line| line.strip_prefix("Subject: ")).context("no subject")?;
    let mut decoder = Command::new("base64").arg("-di").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
    decoder.stdin.take().context("piped")?.write_all(body.trim_end_matches("\r\n.\r\n").as_bytes())?;
    let text = String::from_utf8(decoder.wait_with_output()?.stdout)?;
    Ok((recipient.trim().to_owned(), subject.to_owned(), text.replace("\r\n", "\n")))
}

/// The example plugins of upstream and one that writes down each call, in a program that is driven through the
/// Web API. Three handlers need failures that a script cannot cause, and `mr-plugins` tests those.
#[test]
fn plugins_hear_of_everything_that_happens() -> Result<()> {
    const PROBE: &str = "NAME = 'Probe'\nVERSION = '0.1'\n\
        for _, name in ipairs{'onDuplicateTorrentDetected', 'onTorrentsUpdated', 'onTorrentAdded', \
        'onTorrentMetadataReady', 'onTorrentFinished', 'onTorrentStarted', 'onTorrentStopped', \
        'onTorrentSavePathChanged', 'onTorrentSavingModeChanged', 'onTorrentCategoryChanged', 'onTorrentTagAdded', \
        'onTorrentTagRemoved', 'onTorrentContentFileRenamed', 'onTorrentContentFolderRenamed', \
        'onTorrentAboutToBeRemoved', 'onTorrentAnnounceSuccess', 'onTorrentAnnounceError', \
        'onTorrentTrackersAdded', 'onTorrentTrackersRemoved', 'onTorrentTrackerStatusesUpdated'} do\n\
        _G[name] = function() qBittorrent.log('called ' .. name .. '.') end end\n\
        local setter = onTorrentTagAdded\n\
        onTorrentTagAdded = function(torrent, tag) setter() torrent.comment = 'tagged ' .. tag end";
    let seed = Seed::start("v1-multi", 0)?;
    let mut rig = Rig::new()?;
    fs::create_dir_all(rig.path("millrace/data/plugins"))?;
    let example = include_str!("../../mr-plugins/testdata/EventHandler.lua");
    for (id, source) in [("probe", PROBE), ("EventHandler", example), ("broken", "NAME = 'Broken'")] {
        fs::write(rig.path(&format!("millrace/data/plugins/{id}.lua")), source)?;
    }
    let enabled = json!({"probe": {"enabled": true}, "EventHandler": {"enabled": true}});
    fs::write(rig.path("millrace/config/plugins.json"), enabled.to_string())?;
    rig.start("[Network]\nPortForwardingEnabled=false\n")?;
    rig.wait_for_log("Couldn't load plugin. File: broken.lua. Reason: Plugin version is missing or invalid.")?;
    rig.wait_for_log("Loaded plugin. ID: probe.")?;

    let heard = |rig: &Rig, name: &str| rig.wait_for_log(&format!("called {name}."));
    let magnet = format!("urls={}%26tr={}", seed.magnet()?.replace('&', "%26"), seed.tracker);
    rig.post("torrents/add", &magnet)?;
    for name in ["onTorrentAdded", "onTorrentMetadataReady", "onTorrentAnnounceSuccess", "onTorrentFinished"] {
        heard(&rig, name)?;
    }
    let torrents: Value = serde_json::from_str(&rig.request("GET /api/v2/torrents/info", "")?)?;
    let hash = torrents[0]["hash"].as_str().context("a torrent")?;
    let refused = rig.post("torrents/add", &magnet).unwrap_err().to_string();
    assert!(refused.starts_with("HTTP/1.1 409"), "{refused}");
    rig.post("torrents/createCategory", "category=c")?;
    let tracker = "http://127.0.0.1:9/announce";
    for (action, form, name) in [
        ("addTrackers", format!("hash={hash}&urls={tracker}"), "onTorrentTrackersAdded"),
        ("reannounce", format!("hashes={hash}&urls={tracker}"), "onTorrentAnnounceError"),
        ("removeTrackers", format!("hash={hash}&urls={tracker}"), "onTorrentTrackersRemoved"),
        ("stop", format!("hashes={hash}"), "onTorrentStopped"),
        ("start", format!("hashes={hash}"), "onTorrentStarted"),
        ("addTags", format!("hashes={hash}&tags=t"), "onTorrentTagAdded"),
        ("removeTags", format!("hashes={hash}&tags=t"), "onTorrentTagRemoved"),
        ("setCategory", format!("hashes={hash}&category=c"), "onTorrentCategoryChanged"),
        ("setAutoManagement", format!("hashes={hash}&enable=true"), "onTorrentSavingModeChanged"),
        ("renameFile", format!("hash={hash}&oldPath=multi/one&newPath=multi/uno"), "onTorrentContentFileRenamed"),
        ("renameFolder", format!("hash={hash}&oldPath=multi&newPath=new"), "onTorrentContentFolderRenamed"),
    ] {
        rig.post(&format!("torrents/{action}"), &form)?;
        heard(&rig, name)?;
    }
    for name in [
        "onDuplicateTorrentDetected",
        "onTorrentsUpdated",
        "onTorrentSavePathChanged",
        "onTorrentTrackerStatusesUpdated",
    ] {
        heard(&rig, name)?;
    }
    let torrents: Value = serde_json::from_str(&rig.request("GET /api/v2/torrents/info", "")?)?;
    assert_eq!(torrents[0]["comment"], "tagged t");
    rig.post("torrents/delete", &format!("hashes={hash}&deleteFiles=false"))?;
    heard(&rig, "onTorrentAboutToBeRemoved")?;
    rig.wait_for_log("Event Handler Example: Torrent 'multi' is about to be removed.")?;
    assert!(!rig.log().contains("Failed to call the plugin"), "{}", rig.log());
    rig.post("app/shutdown", "")?;
    rig.wait_for_log("Millrace is now ready to exit")
}

#[test]
fn a_plugin_sends_mail_and_runs_programs() -> Result<()> {
    let seed = Seed::start("v1-multi", 0)?;
    let (port, mails) = mail_server()?;
    let mut rig = Rig::new()?;
    let made = rig.path("made by a plugin");
    let plugin = format!(
        "NAME = 'Tools'\nVERSION = '0.1'\nfunction onTorrentAdded(torrent)\n\
         qBittorrent.sendMail('From ' .. torrent.name, 'a plugin')\n\
         qBittorrent.log('started ' .. tostring(qBittorrent.exec('mkdir \"{}\"')))\n\
         qBittorrent.log('started ' .. tostring(qBittorrent.exec('/nowhere/program'))) end",
        made.display()
    );
    fs::create_dir_all(rig.path("millrace/data/plugins"))?;
    fs::write(rig.path("millrace/data/plugins/tools.lua"), plugin)?;
    fs::write(rig.path("millrace/config/plugins.json"), json!({"tools": {"enabled": true}}).to_string())?;
    rig.start("[Network]\nPortForwardingEnabled=false\n")?;
    rig.set(&json!({
        "mail_notification_enabled": true,
        "mail_notification_sender": "me@example.org",
        "mail_notification_email": "you@example.org",
        "mail_notification_smtp": format!("127.0.0.1:{port}"),
        "mail_notification_encryption_type": "None",
    }))?;
    rig.post("torrents/add", &format!("urls={}", seed.magnet()?.replace('&', "%26")))?;
    let (recipient, subject, text) = read_mail(&mails)?;
    assert_eq!((recipient.as_str(), text.trim_end()), ("<you@example.org>", "a plugin"));
    assert!(subject.starts_with("From "), "{subject}");
    rig.wait_for_log("started true")?;
    rig.wait_for_log("started false")?;
    let deadline = Instant::now() + PATIENCE;
    while !made.is_dir() {
        ensure!(Instant::now() < deadline, "the program did not run");
        sleep(Duration::from_millis(10));
    }
    Ok(())
}

#[test]
fn a_mail_tells_that_a_torrent_has_finished() -> Result<()> {
    let seed = Seed::start("v1-multi", 0)?;
    let (port, mails) = mail_server()?;
    let mut rig = Rig::new()?;
    rig.start("[Network]\nPortForwardingEnabled=false\n")?;
    // Off by default, and then on without a restart.
    rig.post("app/sendTestEmail", "")?;
    rig.set(&json!({
        "mail_notification_enabled": true,
        "mail_notification_sender": "me@example.org",
        "mail_notification_email": "you@example.org",
        "mail_notification_smtp": format!("127.0.0.1:{port}"),
        "mail_notification_encryption_type": "None",
    }))?;
    rig.post("app/sendTestEmail", "")?;
    let test = "This is a test email.\nThank you for using Millrace.\n";
    assert_eq!(read_mail(&mails)?, ("<you@example.org>".to_owned(), "Test email".to_owned(), test.to_owned()));

    rig.post("torrents/add", &format!("urls={}", seed.magnet()?.replace('&', "%26")))?;
    let (_, subject, text) = read_mail(&mails)?;
    assert_eq!(subject, "Torrent \"multi\" has finished downloading");
    let size = seed.fixture.files().map(|(_, bytes)| bytes.len()).sum::<usize>();
    assert_eq!(size, 1_040_002);
    let size = "1,015.6\u{a0}KiB";
    let folder = rig.path("millrace/downloads");
    let start = format!(
        "Torrent name: multi\nTorrent size: {size}\nSave path: {}\n\nThe torrent was downloaded in ",
        folder.display()
    );
    assert!(text.starts_with(&start) && text.ends_with(".\n\n\nThank you for using Millrace.\n"), "{text}");
    rig.wait_for_log("Torrent: multi, sending mail notification")?;
    assert!(mails.try_recv().is_err());
    assert!(!rig.log().contains("Email Notification Error"), "{}", rig.log());
    Ok(())
}

#[test]
fn dynamic_dns_follows_the_settings_and_remembers_the_address() -> Result<()> {
    let mut rig = Rig::new()?;
    rig.start("[Network]\nPortForwardingEnabled=false\n")?;
    rig.set(&json!({"dyndns_service": 0, "dyndns_username": "user", "dyndns_password": "password"}))?;
    rig.set(&json!({"dyndns_domain": "my.example.org", "dyndns_enabled": true}))?;
    assert_eq!(rig.site.next()?, "/address_check");
    assert_eq!(rig.site.next()?, "/dyndns/nic/update?hostname=my.example.org&myip=203.0.113.7");
    rig.wait_for_log("Your dynamic DNS was successfully updated.")?;
    rig.post("app/shutdown", "")?;
    let program = rig.program.as_mut().context("runs")?;
    ensure!(program.wait()?.success(), "it ends with an error");
    let settings = fs::read_to_string(rig.path("millrace/config/millrace.conf"))?;
    assert!(settings.contains("[DNSUpdater]\nlastIP=203.0.113.7\nlastUpdateTime="), "{settings}");
    assert!(rig.site.requests.try_recv().is_err());
    Ok(())
}

#[test]
fn peers_show_their_country_and_host_name() -> Result<()> {
    let seed = Seed::start("v1", 16_000)?;
    let mut rig = Rig::new()?;
    rig.start("[Network]\nPortForwardingEnabled=false\n")?;
    let magnet = seed.magnet()?;
    let hash = &magnet["magnet:?xt=urn:btih:".len()..][..40];
    rig.post("torrents/add", &format!("urls={}", magnet.replace('&', "%26")))?;
    // `torrents/add` answers before the torrent is there.
    let deadline = Instant::now() + PATIENCE;
    while let Err(error) = rig.request(&format!("GET /api/v2/sync/torrentPeers?hash={hash}"), "") {
        ensure!(Instant::now() < deadline, "{error}\n{}", rig.log());
        sleep(Duration::from_millis(10));
    }
    // Waits until the only peer has these three fields.
    let expect = |expected: Value| -> Result<()> {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let answer = rig.request(&format!("GET /api/v2/sync/torrentPeers?hash={hash}"), "")?;
            let answer: Value = serde_json::from_str(&answer)?;
            let peers = answer["peers"].as_object().context("no peers")?;
            let shown =
                peers.values().next().map(|peer| json!([peer["country_code"], peer["country"], peer["host_name"]]));
            if shown.as_ref() == Some(&expected) {
                return Ok(());
            }
            ensure!(Instant::now() < deadline, "{shown:?} instead of {expected}\n{}", rig.log());
            sleep(Duration::from_millis(50));
        }
    };
    expect(json!([null, null, ""]))?;
    assert!(rig.site.requests.try_recv().is_err());

    rig.set(&json!({"resolve_peer_countries": true, "resolve_peer_host_names": true}))?;
    expect(json!(["de", "Germany", "localhost"]))?;
    let request = rig.site.next()?;
    assert!(request.starts_with("/geoip/dbip-country-lite-") && request.ends_with(".mmdb.gz"), "{request}");
    rig.wait_for_log("Successfully updated IP geolocation database.")?;
    assert!(rig.path("millrace/data/GeoDB/dbip-country-lite.mmdb").exists());

    rig.set(&json!({"resolve_peer_countries": false, "resolve_peer_host_names": false}))?;
    expect(json!([null, null, ""]))
}

#[test]
fn the_log_file_follows_the_settings_at_once() -> Result<()> {
    let mut rig = Rig::new()?;
    rig.start("")?;
    let started = "WebUI: Now listening";
    let count = |text: &str, part: &str| text.matches(part).count();

    // Another folder gets only what comes from now on.
    let moved = rig.path("moved");
    rig.set(&json!({"file_log_path": moved}))?;
    let old = rig.log();
    rig.post("rss/addFeed", "url=http://127.0.0.1:1/&path=feed")?;
    rig.post("rss/refreshItem", "itemPath=feed")?;
    let read_moved = || fs::read_to_string(moved.join("millrace.log")).unwrap_or_default();
    let failed = "Failed to download RSS feed";
    let deadline = Instant::now() + PATIENCE;
    while !read_moved().contains(failed) {
        ensure!(Instant::now() < deadline, "nothing in the new folder: {}", read_moved());
        sleep(Duration::from_millis(10));
    }
    assert_eq!(count(&read_moved(), started), 0);
    assert_eq!(rig.log(), old);

    // Switched on again, the file gets every message since the start.
    rig.set(&json!({"file_log_enabled": false}))?;
    let before = read_moved();
    rig.set(&json!({"file_log_enabled": true, "file_log_backup_enabled": false}))?;
    let after = read_moved();
    let added = after.strip_prefix(before.as_str()).context("the file only grows")?;
    assert_eq!((count(added, started), count(added, failed)), (1, 1), "{added}");

    // Every message is longer than the smallest size allows.
    rig.set(&json!({"file_log_max_size": 1, "file_log_backup_enabled": true}))?;
    rig.post("rss/refreshItem", "itemPath=feed")?;
    let deadline = Instant::now() + PATIENCE;
    while !moved.join("millrace.log.bak").exists() {
        ensure!(Instant::now() < deadline, "the full file is still in use");
        sleep(Duration::from_millis(10));
    }
    Ok(())
}

#[test]
fn feeds_are_read_at_their_own_intervals() -> Result<()> {
    let mut rig = Rig::new()?;
    rig.start("[RSS]\nSession\\EnableProcessing=true\nSession\\FetchDelay=0")?;
    let site = format!("http://127.0.0.1:{}/feed", rig.site.port);
    rig.post("rss/addFeed", &format!("url={site}/slow&path=slow"))?;
    rig.post("rss/addFeed", &format!("url={site}/own&path=own&refreshInterval=1"))?;
    let (mut own, mut slow) = (Vec::new(), 0);
    while own.len() < 4 {
        match rig.site.next()?.as_str() {
            "/feed/own" => own.push(Instant::now()),
            "/feed/slow" => slow += 1,
            _ => {}
        }
    }
    let time = own[3] - own[0];
    ensure!(time > Duration::from_millis(2500), "three intervals took {time:?}");
    ensure!(slow == 1, "the other feed was read {slow} times");
    Ok(())
}

#[test]
fn feeds_of_one_host_wait_for_each_other() -> Result<()> {
    let mut rig = Rig::new()?;
    rig.start("[RSS]\nSession\\EnableProcessing=true\nSession\\FetchDelay=2")?;
    let site = format!("http://127.0.0.1:{}/feed", rig.site.port);
    for name in ["a", "b"] {
        rig.post("rss/addFeed", &format!("url={site}/{name}&path={name}"))?;
    }
    let mut times = Vec::new();
    while times.len() < 2 {
        if rig.site.next()?.starts_with("/feed/") {
            times.push(Instant::now());
        }
    }
    let pause = times[1] - times[0];
    ensure!(pause > Duration::from_millis(1800), "only {pause:?}");
    Ok(())
}

#[test]
fn without_feeds_there_is_nothing_to_do() -> Result<()> {
    let mut rig = Rig::new()?;
    rig.start("[RSS]\nSession\\EnableProcessing=true")?;
    sleep(Duration::from_millis(500));
    let before = rig.sleeps()?;
    sleep(Duration::from_secs(2));
    // A timer that is always due would wake a thread every millisecond.
    let sleeps = rig.sleeps()? - before;
    println!("{sleeps} sleeps");
    ensure!(sleeps < 1000, "the threads woke up {sleeps} times in two seconds");
    Ok(())
}

#[test]
fn an_article_with_a_known_torrent_counts_as_read() -> Result<()> {
    let mut rig = Rig::new()?;
    rig.start("[RSS]\nSession\\EnableProcessing=true\nSession\\FetchDelay=0\nAutoDownloader\\EnableProcessing=true")?;
    let get = |action: &str| -> Result<Value> {
        Ok(serde_json::from_str(&rig.request(&format!("GET /api/v2/{action}"), "")?)?)
    };
    let wait = |what: &str, is_done: &dyn Fn() -> Result<bool>| -> Result<()> {
        let deadline = Instant::now() + PATIENCE;
        while !is_done()? {
            ensure!(Instant::now() < deadline, "no {what}:\n{}", rig.log());
            sleep(Duration::from_millis(20));
        }
        Ok(())
    };
    let site = format!("http://127.0.0.1:{}", rig.site.port);
    let count = || -> Result<usize> { Ok(get("torrents/info")?.as_array().map_or(0, Vec::len)) };
    rig.post("torrents/add", &format!("urls={site}/torrent/first&stopped=true"))?;
    wait("torrent", &|| Ok(count()? == 1))?;

    let rule = json!({ "affectedFeeds": [format!("{site}/feed/shows")] });
    rig.post("rss/setRule", &format!("ruleName=all&ruleDef={rule}"))?;
    rig.post("rss/addFeed", &format!("url={site}/feed/shows&path=shows"))?;
    let is_read = || Ok(get("rss/items?withData=true")?["shows"]["articles"][0]["isRead"] == true);
    wait("read article", &is_read)?;
    ensure!(count()? == 1, "the torrent is there twice");
    Ok(())
}
