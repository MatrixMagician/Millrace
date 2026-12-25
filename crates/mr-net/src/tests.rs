//! Downloads against a server on the loopback interface. The expected values are upstream's, recorded
//! from the running qBittorrent 5.3.1.

use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use flate2::Compression;
use flate2::write::GzEncoder;
use mr_config::{SettingsStore, Utf8PathBuf};
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

use crate::{Cookie, Downloaded, Downloader};

/// What a server does with a request.
pub(crate) enum Answer {
    Send(Vec<u8>),
    /// Says nothing and keeps the connection open.
    Stall,
}

pub(crate) struct Server {
    pub(crate) port: u16,
    seen: Arc<Mutex<Vec<String>>>,
}

impl Server {
    pub(crate) async fn start(answer: impl Fn(&str) -> Answer + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (log, answer) = (Arc::clone(&seen), Arc::new(answer));
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let (log, answer) = (Arc::clone(&log), Arc::clone(&answer));
                tokio::spawn(async move {
                    let Some(head) = read_head(&mut stream).await else { return };
                    log.lock().unwrap().push(head.clone());
                    match answer(&head) {
                        Answer::Send(bytes) => {
                            // The client may hang up first, as with an answer that is too large.
                            let _ = stream.write_all(&bytes).await;
                            let _ = stream.shutdown().await;
                        }
                        Answer::Stall => tokio::time::sleep(Duration::from_secs(60)).await,
                    }
                });
            }
        });
        Self { port, seen }
    }

    pub(crate) fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    pub(crate) fn requests(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }
}

/// Gives up after a while, so that the test can say what is missing.
pub(crate) async fn wait_until(is_done: impl Fn() -> bool) {
    let start = Instant::now();
    while !is_done() && start.elapsed() < Duration::from_secs(20) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn read_head(stream: &mut (impl AsyncReadExt + Unpin)) -> Option<String> {
    let mut data = Vec::new();
    let mut buffer = [0; 1024];
    while !data.windows(4).any(|window| window == b"\r\n\r\n") {
        let read = stream.read(&mut buffer).await.ok().filter(|&read| read > 0)?;
        data.extend_from_slice(&buffer[..read]);
    }
    Some(String::from_utf8_lossy(&data).into_owned())
}

pub(crate) fn path(head: &str) -> &str {
    head.split(' ').nth(1).unwrap_or_default()
}

pub(crate) fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    let lines = head.lines().filter_map(|line| line.split_once(": "));
    lines.filter(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value).next()
}

pub(crate) fn reply(status: &str, headers: &[&str], body: &[u8]) -> Answer {
    let mut out = format!("HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n", body.len());
    for header in headers {
        out += &format!("{header}\r\n");
    }
    out += "\r\n";
    Answer::Send([out.as_bytes(), body].concat())
}

pub(crate) fn ok(body: &[u8]) -> Answer {
    reply("200 OK", &[], body)
}

fn redirect(to: &str) -> Answer {
    reply("302 Found", &[&format!("Location: {to}")], b"")
}

pub(crate) struct Profile {
    directory: tempfile::TempDir,
    pub(crate) settings: Arc<SettingsStore>,
}

impl Profile {
    pub(crate) fn new() -> Self {
        Self::with("")
    }

    /// `file` is the content of the settings file.
    pub(crate) fn with(file: &str) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let path = Utf8PathBuf::try_from(directory.path().join("millrace.conf")).unwrap();
        std::fs::write(&path, file).unwrap();
        Self { directory, settings: Arc::new(SettingsStore::open(path).unwrap()) }
    }

    pub(crate) fn set(&self, key: &str, value: &str) {
        self.settings.set(key, &value.to_owned());
    }

    pub(crate) fn downloader(&self) -> Downloader {
        Downloader::new(Arc::clone(&self.settings))
    }

    pub(crate) fn file(&self) -> String {
        self.settings.save().unwrap();
        std::fs::read_to_string(self.directory.path().join("millrace.conf")).unwrap()
    }

    fn proxy(&self, kind: &str, port: u16) {
        self.set("Network/Proxy/Profiles/Misc", "true");
        self.set("Network/Proxy/Type", kind);
        self.set("Network/Proxy/IP", "127.0.0.1");
        self.set("Network/Proxy/Port", &port.to_string());
    }
}

async fn get(downloader: &Downloader, url: &str) -> Result<Downloaded, String> {
    downloader.download(url, 0).await.map_err(|error| error.to_string())
}

fn data(body: &[u8]) -> Result<Downloaded, String> {
    Ok(Downloaded::Data(body.to_vec()))
}

fn failed(text: &str) -> Result<Downloaded, String> {
    Err(text.to_owned())
}

#[test]
fn only_web_urls_are_downloaded() {
    for url in ["http://host/a", "HTTPS://host", "http:x"] {
        assert!(Downloader::supports(url), "{url}");
    }
    for url in ["magnet:?xt=urn:btih:0", "bc://bt/abc", "ftp://host/x", "/data/a.torrent", "http:", "httpx://host"] {
        assert!(!Downloader::supports(url), "{url}");
    }
}

#[tokio::test]
async fn sends_upstreams_headers() {
    let server = Server::start(|_| ok(b"body")).await;
    let url = server.url("/a%20b?q=1");

    assert_eq!(get(&Profile::new().downloader(), &url).await, data(b"body"));

    let head = &server.requests()[0];
    assert!(head.starts_with("GET /a%20b?q=1 HTTP/1.1\r\n"), "{head}");
    let agent = header(head, "user-agent").unwrap();
    assert!(agent.starts_with("Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:"), "{agent}");
    assert!(agent.contains(".0) Gecko/20100101 Firefox/"), "{agent}");
    assert_eq!(header(head, "referer"), Some(url.as_str()));
    assert_eq!(header(head, "connection"), Some("Keep-Alive"));
    assert_eq!(header(head, "accept-encoding"), Some("gzip, deflate"));
    assert_eq!(header(head, "accept-language"), Some("en,*"));
    assert_eq!(header(head, "cookie"), None);
}

#[tokio::test]
async fn follows_redirects_and_names_the_new_url_as_referer() {
    let server = Server::start(|head| match path(head) {
        "/start" => redirect("next"),
        _ => ok(b"end"),
    })
    .await;

    assert_eq!(get(&Profile::new().downloader(), &server.url("/start")).await, data(b"end"));
    assert_eq!(header(&server.requests()[1], "referer"), Some(server.url("/next").as_str()));
}

#[tokio::test]
async fn gives_up_after_twenty_redirects() {
    // A redirect without a `Location` leads to the same URL again.
    for answer in ["Location: /loop", "X-Nothing: here"] {
        let server = Server::start(move |_| reply("301 Moved", &[answer], b"")).await;

        let result = get(&Profile::new().downloader(), &server.url("/loop")).await;

        assert_eq!(result, failed("Exceeded max redirections (20)"));
        assert_eq!(server.requests().len(), 21);
    }
}

#[tokio::test]
async fn hands_back_a_magnet_link_and_refuses_other_schemes() {
    let magnet = "magnet:?xt=urn:btih:0123456789012345678901234567890123456789&dn=x";
    let server = Server::start(move |head| match path(head) {
        "/magnet" => redirect(magnet),
        _ => redirect("ftp://127.0.0.1/x"),
    })
    .await;
    let downloader = Profile::new().downloader();

    assert_eq!(get(&downloader, &server.url("/magnet")).await, Ok(Downloaded::Magnet(magnet.to_owned())));
    let refused = failed("Redirect to unsupported or dangerous protocol: 'ftp'.");
    assert_eq!(get(&downloader, &server.url("/ftp")).await, refused);
}

#[tokio::test]
async fn names_the_failures_as_upstream_does() {
    let server = Server::start(|head| match path(head) {
        "/empty" => Answer::Send(Vec::new()),
        "/short" => Answer::Send(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nabc".to_vec()),
        "/chunk" => Answer::Send(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n".to_vec()),
        "/garbage" => Answer::Send(b"hello there\r\n\r\n".to_vec()),
        "/badgzip" => reply("200 OK", &["Content-Encoding: gzip"], b"not gzip at all"),
        "/brotli" => reply("200 OK", &["Content-Encoding: br"], b"not asked for"),
        status => reply(&format!("{} X", &status[1..]), &[], b"no"),
    })
    .await;
    let downloader = Profile::new().downloader();
    let closed =
        "The remote server closed the connection prematurely, before the entire reply was received and processed";
    let content = "An unknown error related to the remote content was detected";
    let invalid = "The requested operation is invalid for this protocol";
    let cases = [
        ("/400", invalid),
        (
            "/401",
            "The remote server requires authentication to serve the content but the credentials provided were not accepted (401)",
        ),
        ("/402", content),
        ("/403", "The access to the remote content was denied (403)"),
        ("/404", "The remote content was not found at the server (404)"),
        ("/405", "The operation requested on the remote content is not permitted"),
        ("/409", "Unknown error"),
        ("/410", "Unknown error"),
        ("/418", invalid),
        ("/429", content),
        ("/500", "Unknown error"),
        ("/503", "Unknown error"),
        ("/empty", closed),
        ("/short", closed),
        ("/chunk", closed),
        ("/garbage", closed),
        ("/badgzip", content),
        ("/brotli", content),
    ];

    for (path, text) in cases {
        assert_eq!(get(&downloader, &server.url(path)).await, failed(text), "{path}");
    }
}

#[tokio::test]
async fn refused_and_unknown_hosts() {
    // The system never hands out port 1, so no test that runs at the same time listens there.
    let downloader = Profile::new().downloader();

    let refused = failed("The remote server refused the connection");
    assert_eq!(get(&downloader, "http://127.0.0.1:1/").await, refused);
    let unknown = failed("The remote host name was not found (invalid hostname)");
    for url in ["http://nosuchhost.invalid/x", "http:x", "https:", "http://"] {
        assert_eq!(get(&downloader, url).await, unknown, "{url}");
    }
}

#[tokio::test]
async fn a_transfer_that_stands_still_is_canceled() {
    let server = Server::start(|_| Answer::Stall).await;
    let mut downloader = Profile::new().downloader();
    downloader.timeout = Duration::from_millis(100);

    assert_eq!(get(&downloader, &server.url("/")).await, failed("The operation was canceled"));
}

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

#[tokio::test]
async fn unpacks_gzip() {
    let server = Server::start(|_| reply("200 OK", &["Content-Encoding: gzip"], &gzip(b"a torrent"))).await;

    assert_eq!(get(&Profile::new().downloader(), &server.url("/")).await, data(b"a torrent"));
}

#[tokio::test]
async fn refuses_what_is_larger_than_the_limit() {
    let server = Server::start(|head| match path(head) {
        "/announced" => ok(&vec![0; 3_000_000]),
        "/unannounced" => Answer::Send([&b"HTTP/1.1 200 OK\r\n\r\n"[..], &vec![0; 3_000_000]].concat()),
        "/packed" => reply("200 OK", &["Content-Encoding: gzip"], &gzip(&vec![0; 3_000_000])),
        _ => ok(&vec![0; 1_000_000]),
    })
    .await;
    let downloader = Profile::new().downloader();
    let download = async |path: &str| downloader.download(&server.url(path), 1_000_000).await;
    let too_large = |size: &str| format!("The file size ({size}) exceeds the download limit (976.5\u{a0}KiB)");

    assert_eq!(download("/announced").await.unwrap_err().to_string(), too_large("2.8\u{a0}MiB"));
    assert_eq!(download("/unannounced").await.unwrap_err().to_string(), too_large("Unknown"));
    assert_eq!(download("/packed").await.unwrap_err().to_string(), too_large("Unknown"));
    assert!(download("/at-the-limit").await.is_ok());
}

#[tokio::test]
async fn takes_at_most_six_connections_to_a_host() {
    let server = Server::start(|_| Answer::Stall).await;
    let downloader = Profile::new().downloader();

    for _ in 0..8 {
        let (downloader, url) = (downloader.clone(), server.url("/"));
        tokio::spawn(async move { downloader.download(&url, 0).await });
    }
    tokio::time::sleep(Duration::from_millis(500)).await;

    assert_eq!(server.requests().len(), 6);
}

fn cookie(name: &str, value: &str, domain: &str, expires: Option<i64>) -> Cookie {
    Cookie { name: name.into(), value: value.into(), domain: domain.into(), path: "/".into(), expires }
}

/// 2096-10-02 07:06:40 UTC.
const LATER: i64 = 4_000_000_000;

#[tokio::test]
async fn keeps_the_cookies_of_servers_and_sends_them_back() {
    let server = Server::start(|head| match path(head) {
        "/a/b/set" => reply(
            "302 Found",
            &[
                "Location: /a/b/next",
                "Set-Cookie: session=1",
                "Set-Cookie:   spaced  =  v  ; Max-Age=999 ; path=/a",
                "Set-Cookie: kept=\"a b\"; Expires=Wed, 09 Jun 2100 10:18:14 GMT; Secure; HttpOnly; SameSite=lax",
                "Set-Cookie: last=4; Max-Age=3600; Expires=Wed, 09 Jun 2100 10:18:14 GMT",
                "Set-Cookie: old=5; Expires=Wed, 09 Jun 2010 10:18:14 GMT",
                "Set-Cookie: zero=1; Max-Age=0",
                "Set-Cookie: other=8; Domain=example.org",
                "Set-Cookie: noequals",
                "Set-Cookie: =noname",
            ],
            b"",
        ),
        "/a/b/error" => reply("404 Not Found", &["Set-Cookie: onerror=1"], b""),
        _ => ok(b""),
    })
    .await;
    let profile = Profile::new();
    let downloader = profile.downloader();

    get(&downloader, &server.url("/a/b/set")).await.unwrap();
    get(&downloader, &server.url("/a/b/error")).await.unwrap_err();
    get(&downloader, &server.url("/a/b/again")).await.unwrap();

    let requests = server.requests();
    // The `Secure` cookie stays away from plain HTTP, and the longest path comes first.
    assert_eq!(header(&requests[1], "cookie"), Some("session=1; last=4; spaced=v"));
    assert_eq!(header(&requests[3], "cookie"), Some("session=1; last=4; onerror=1; spaced=v"));
    let listed = downloader.cookies();
    let names: Vec<_> = listed.iter().map(|cookie| (&*cookie.name, &*cookie.path, cookie.expires.is_some())).collect();
    assert_eq!(
        names,
        [
            ("session", "/a/b/", false),
            ("spaced", "/a", true),
            ("kept", "/a/b/", true),
            ("last", "/a/b/", true),
            ("onerror", "/a/b/", false)
        ]
    );
    assert_eq!(listed[2].value, "\"a b\"");
    assert_eq!(listed[3], Cookie { path: "/a/b/".into(), ..cookie("last", "4", "127.0.0.1", Some(4_116_219_494)) });
    // Session cookies are not stored.
    let file = profile.file();
    let stored = "kept=\\\"a b\\\"; secure; HttpOnly; SameSite=Lax; expires=Wed, 09-Jun-2100 10:18:14 GMT; \
                  domain=127.0.0.1; path=/a/b/";
    assert!(file.contains(stored), "{file}");
    assert!(!file.contains("session") && !file.contains("onerror"), "{file}");
}

#[test]
fn reads_and_writes_the_cookies_of_an_imported_profile() {
    // Lines of the file that upstream wrote.
    let file = "[Network]\nCookies=\"plain=v; expires=Tue, 02-Oct-2096 07:06:40 GMT; domain=host.test; path=/\", \
                \"nodomain=v; expires=Tue, 02-Oct-2096 07:06:40 GMT\", , \
                \"ip6=v; expires=Tue, 02-Oct-2096 07:06:40 GMT; domain=[::1]; path=/\", \
                \"old=v; expires=Wed, 09-Jun-2010 10:18:14 GMT; domain=host.test; path=/\"\n";
    let downloader = Profile::with(file).downloader();

    assert_eq!(
        downloader.cookies(),
        [
            cookie("plain", "v", "host.test", Some(LATER)),
            // An address in brackets does not survive upstream's reading either.
            Cookie { path: String::new(), ..cookie("nodomain", "v", "", Some(LATER)) },
        ]
    );
}

#[test]
fn set_cookies_replaces_the_jar_and_stores_as_upstream_does() {
    let profile = Profile::new();
    let downloader = profile.downloader();
    let cookies = [
        cookie("dotted", "v", ".host.test", Some(LATER)),
        Cookie { path: "/é x".into(), ..cookie("uni", "é", ".höst.test", Some(LATER)) },
        cookie("session", "v", "host.test", None),
        cookie("expired", "v", "host.test", Some(1)),
    ];

    downloader.set_cookies(cookies.to_vec());

    // The value goes in as UTF-8 and `app/cookies` reads it as Latin-1.
    let mut listed = cookies.to_vec();
    listed[1].value = "Ã©".into();
    assert_eq!(downloader.cookies(), listed);
    let reloaded = profile.downloader().cookies();
    assert_eq!(
        reloaded,
        [
            cookie("dotted", "v", ".host.test", Some(LATER)),
            Cookie { path: "/Ã© x".into(), ..cookie("uni", "Ã\u{83}Â©", ".xn--hst-sna.test", Some(LATER)) },
        ]
    );
    let file = profile.file();
    assert!(file.contains("dotted=v; expires=Tue, 02-Oct-2096 07:06:40 GMT; domain=.host.test; path=/"), "{file}");

    downloader.set_cookies(Vec::new());
    assert!(profile.downloader().cookies().is_empty());
}

#[tokio::test]
async fn an_http_proxy_gets_general_downloads_only_when_the_settings_say_so() {
    let target = Server::start(|_| ok(b"direct")).await;
    let proxy = Server::start(|_| ok(b"proxied")).await;
    let profile = Profile::new();
    let downloader = profile.downloader();
    profile.proxy("HTTP", proxy.port);
    profile.set("Network/Proxy/AuthEnabled", "true");
    profile.set("Network/Proxy/Username", "u");
    profile.set("Network/Proxy/Password", "p");

    assert_eq!(get(&downloader, "http://nosuch.invalid/x").await, data(b"proxied"));
    let head = &proxy.requests()[0];
    assert!(head.starts_with("GET http://nosuch.invalid/x HTTP/1.1\r\n"), "{head}");
    assert_eq!(header(head, "proxy-authorization"), Some("Basic dTpw"));

    for (key, value) in [("Network/Proxy/Profiles/Misc", "false"), ("Network/Proxy/Type", "SOCKS4")] {
        profile.proxy("HTTP", proxy.port);
        profile.set(key, value);
        assert_eq!(get(&downloader, &target.url("/")).await, data(b"direct"), "{key}");
    }
    assert_eq!(proxy.requests().len(), 1);
}

#[tokio::test]
async fn feeds_have_their_own_switch_for_the_proxy() {
    let proxy = Server::start(|_| ok(b"proxied")).await;
    let target = Server::start(|_| ok(b"direct")).await;
    let profile = Profile::new();
    let downloader = profile.downloader();
    profile.proxy("HTTP", proxy.port);
    let url = target.url("/");
    for (misc, rss) in [("true", "false"), ("false", "true")] {
        profile.set("Network/Proxy/Profiles/Misc", misc);
        profile.set("Network/Proxy/Profiles/RSS", rss);
        let expected = |is_on: &str| data(if is_on == "true" { &b"proxied"[..] } else { &b"direct"[..] });
        assert_eq!(get(&downloader, &url).await, expected(misc));
        let feed = downloader.download_for_rss(&url).await.map_err(|error| error.to_string());
        assert_eq!(feed, expected(rss));
    }
}

#[tokio::test]
async fn reads_the_proxy_port_that_upstream_wrote() {
    let proxy = Server::start(|_| ok(b"proxied")).await;
    let bytes: String = proxy.port.to_be_bytes().iter().map(|byte| format!("\\x{byte:x}")).collect();
    let profile = Profile::with(&format!(
        "[Network]\nProxy\\IP=127.0.0.1\nProxy\\Port=@Variant(\\0\\0\\0\\x85{bytes})\nProxy\\Profiles\\Misc=true\n\
         Proxy\\Type=HTTP\n"
    ));

    assert_eq!(get(&profile.downloader(), "http://nosuch.invalid/").await, data(b"proxied"));
}

#[tokio::test]
async fn an_https_download_asks_the_proxy_for_a_tunnel() {
    let unknown = "An unknown network-related error was detected";
    let authentication =
        "The proxy requires authentication in order to honor the request but did not accept any credentials offered";
    for (status, text) in [("407 X", authentication), ("403 X", unknown), ("502 X", unknown)] {
        let proxy = Server::start(move |_| reply(status, &[], b"")).await;
        let profile = Profile::new();
        profile.proxy("HTTP", proxy.port);

        assert_eq!(get(&profile.downloader(), "https://nosuch.invalid/x").await, failed(text), "{status}");
        let head = &proxy.requests()[0];
        assert!(head.starts_with("CONNECT nosuch.invalid:443 HTTP/1.1\r\n"), "{head}");
        assert!(header(head, "user-agent").unwrap().starts_with("Mozilla/5.0"));
    }
}

#[tokio::test]
async fn names_the_failures_of_a_proxy() {
    let port = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
    for kind in ["HTTP", "SOCKS5"] {
        let profile = Profile::new();
        profile.proxy(kind, port);
        let downloader = profile.downloader();

        for url in ["http://nosuch.invalid/", "https://nosuch.invalid/"] {
            let refused = failed("The connection to the proxy server was refused");
            assert_eq!(get(&downloader, url).await, refused, "{kind} {url}");
        }
        profile.set("Network/Proxy/IP", "noproxy.invalid");
        let unknown = failed("The proxy host name was not found");
        assert_eq!(get(&downloader, "http://nosuch.invalid/").await, unknown, "{kind}");
    }
}

/// A SOCKS5 proxy that answers the connect request with `code` and records the request.
async fn socks(accept_password: bool, code: u8) -> (u16, Arc<Mutex<Vec<Vec<u8>>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut buffer = [0; 512];
            let read = stream.read(&mut buffer).await.unwrap();
            let password = buffer[..read][2..].contains(&2);
            stream.write_all(&[5, if password { 2 } else { 0 }]).await.unwrap();
            if password {
                let read = stream.read(&mut buffer).await.unwrap();
                log.lock().unwrap().push(buffer[..read].to_vec());
                stream.write_all(&[1, u8::from(!accept_password)]).await.unwrap();
                if !accept_password {
                    continue;
                }
            }
            let read = stream.read(&mut buffer).await.unwrap();
            log.lock().unwrap().push(buffer[..read].to_vec());
            stream.write_all(&[5, code, 0, 1, 0, 0, 0, 0, 0, 0]).await.unwrap();
            if code == 0 && read_head(&mut stream).await.is_some() {
                let Answer::Send(bytes) = ok(b"through socks") else { return };
                stream.write_all(&bytes).await.unwrap();
            }
        }
    });
    (port, seen)
}

#[tokio::test]
async fn a_socks5_proxy_gets_the_host_name() {
    let (port, seen) = socks(true, 0).await;
    let profile = Profile::new();
    profile.proxy("SOCKS5", port);
    profile.set("Network/Proxy/HostnameLookupEnabled", "false");
    profile.set("Network/Proxy/AuthEnabled", "true");
    profile.set("Network/Proxy/Username", "u");
    profile.set("Network/Proxy/Password", "p");

    assert_eq!(get(&profile.downloader(), "http://nosuch.invalid/").await, data(b"through socks"));
    assert_eq!(*seen.lock().unwrap(), [&b"\x01\x01u\x01p"[..], b"\x05\x01\x00\x03\x0enosuch.invalid\x00\x50"]);
}

#[tokio::test]
async fn names_the_failures_a_socks5_proxy_reports() {
    let authentication =
        "The proxy requires authentication in order to honor the request but did not accept any credentials offered";
    let cases = [
        (true, 5, "The remote server refused the connection"),
        (true, 4, "The remote host name was not found (invalid hostname)"),
        (false, 0, authentication),
    ];
    for (accept_password, code, text) in cases {
        let (port, _) = socks(accept_password, code).await;
        let profile = Profile::new();
        profile.proxy("SOCKS5", port);
        profile.set("Network/Proxy/AuthEnabled", "true");
        profile.set("Network/Proxy/Username", "u");

        assert_eq!(get(&profile.downloader(), "http://nosuch.invalid/").await, failed(text), "{code}");
    }
}

/// With a self-signed certificate for `127.0.0.1`.
#[expect(deprecated, reason = "as in `tls.rs`")]
pub(crate) fn tls_acceptor() -> TlsAcceptor {
    let certificate = CertificateDer::from(&include_bytes!("../testdata/self-signed.crt.der")[..]);
    let key = PrivatePkcs8KeyDer::from(&include_bytes!("../testdata/self-signed.key.der")[..]);
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certificate], key.into())
        .unwrap();
    TlsAcceptor::from(Arc::new(config))
}

/// An HTTPS server, which redirects `/down` to plain HTTP.
async fn https_server() -> u16 {
    let acceptor = tls_acceptor();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            // The handshake fails when the client refuses the certificate.
            let Ok(mut stream) = acceptor.accept(stream).await else { continue };
            let Some(head) = read_head(&mut stream).await else { continue };
            let answer = if path(&head) == "/down" { redirect("http://127.0.0.1:1/") } else { ok(b"secret") };
            if let Answer::Send(bytes) = answer {
                stream.write_all(&bytes).await.unwrap();
                stream.shutdown().await.unwrap();
            }
        }
    });
    port
}

#[tokio::test]
async fn refuses_a_self_signed_certificate_unless_told_to_ignore_it() {
    let url = format!("https://127.0.0.1:{}", https_server().await);
    let profile = Profile::new();
    let downloader = profile.downloader();

    assert_eq!(get(&downloader, &url).await, failed("SSL/TLS handshake failed"));

    profile.set("Preferences/Advanced/IgnoreSSLErrors", "true");
    assert_eq!(get(&downloader, &url).await, data(b"secret"));
    let insecure = failed("Redirect from a secure to an insecure protocol: 'http'.");
    assert_eq!(get(&downloader, &format!("{url}/down")).await, insecure);
}

#[tokio::test]
async fn a_host_of_feeds_gets_one_download_at_a_time() {
    const PAUSE: Duration = Duration::from_millis(300);
    let feeds = Server::start(|_| ok(b"feed")).await;
    let other = Server::start(|_| ok(b"other")).await;
    let downloader = Profile::new().downloader();
    downloader.take_turns(&feeds.url("/"), PAUSE);
    let start = Instant::now();
    let timed = async |url: String| {
        let answer = downloader.download_for_rss(&url).await;
        assert!(matches!(answer, Ok(Downloaded::Data(_))), "{answer:?}");
        start.elapsed()
    };

    let (one, two, three, elsewhere) =
        tokio::join!(timed(feeds.url("/1")), timed(feeds.url("/2")), timed(feeds.url("/3")), timed(other.url("/")));
    let mut times = [one, two, three];
    times.sort();
    assert!(times[1] >= PAUSE && times[2] >= 2 * PAUSE, "{times:?}");
    assert!(elsewhere < PAUSE, "{elsewhere:?}");

    // Whoever gives up does not hold up the next one for longer than a pause.
    let stalled = Server::start(|head| if path(head) == "/stall" { Answer::Stall } else { ok(b"") }).await;
    downloader.take_turns(&stalled.url("/"), PAUSE);
    let (stall, after) = (stalled.url("/stall"), stalled.url("/"));
    let given_up = tokio::time::timeout(Duration::from_millis(100), downloader.download_for_rss(&stall)).await;
    assert!(given_up.is_err());
    let next = tokio::time::timeout(Duration::from_secs(10), downloader.download_for_rss(&after)).await;
    assert!(matches!(next, Ok(Ok(_))), "{next:?}");
}
