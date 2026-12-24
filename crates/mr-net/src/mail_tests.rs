//! Mail to a server on the loopback interface. The commands and the messages are those recorded from the
//! running qBittorrent 5.3.1, apart from the name of the program.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use jiff::ZonedDateTime;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio::time::timeout;

use crate::mail::compose;
use crate::tests::{Profile, tls_acceptor};
use crate::{Mailer, Reporter, Severity};

const HELLO: &str = "250-hi\r\n250 AUTH CRAM-MD5 PLAIN LOGIN";
/// From RFC 2195.
const CHALLENGE: &str = "334 PDE4OTYuNjk3MTcwOTUyQHBvc3RvZmZpY2UucmVzdG9uLm1jaS5uZXQ+";

/// Answers to commands by their start. The first match counts, and the greeting answers `""`.
type Script = &'static [(&'static str, &'static str)];

fn answer(script: Script, command: &str) -> String {
    let own =
        script.iter().find(|(start, _)| if start.is_empty() { command.is_empty() } else { command.starts_with(start) });
    let default = match command.split(' ').next().unwrap_or_default() {
        "ehlo" => HELLO,
        "auth" if command == "auth cram-md5" => CHALLENGE,
        "data" => "354 go",
        _ => "250 ok",
    };
    own.map_or(default, |(_, answer)| answer).to_owned()
}

struct Rig {
    profile: Profile,
    mailer: Mailer,
    /// The commands of each connection, once it has ended. A message is one of them.
    conversations: mpsc::UnboundedReceiver<Vec<String>>,
    log: Arc<Mutex<Vec<(Severity, String)>>>,
}

impl Rig {
    async fn new(script: Script, encryption: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (sender, conversations) = mpsc::unbounded_channel();
        let is_smtps = encryption == "SMTPS";
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let sender = sender.clone();
                tokio::spawn(async move {
                    let mut seen = Vec::new();
                    if is_smtps {
                        if let Ok(stream) = tls_acceptor().accept(stream).await {
                            talk(stream, script, &mut seen, false).await;
                        }
                    } else if let Some(stream) = talk(stream, script, &mut seen, false).await
                        && let Ok(stream) = tls_acceptor().accept(stream).await
                    {
                        talk(stream, script, &mut seen, true).await;
                    }
                    let _ = sender.send(seen);
                });
            }
        });
        let profile = Profile::new();
        let log = Arc::new(Mutex::new(Vec::new()));
        let lines = Arc::clone(&log);
        let reporter = Reporter::new(move |severity, text| lines.lock().unwrap().push((severity, text)));
        let mailer = Mailer::new(Arc::clone(&profile.settings), reporter);
        let rig = Self { profile, mailer, conversations, log };
        rig.set("enabled", "true");
        rig.set("sender", "me@example.org");
        rig.set("email", "you@example.org");
        rig.set("smtp_server", &format!("127.0.0.1:{port}"));
        rig.set("SMTPEncryptionType", encryption);
        rig.set("username", "user");
        rig.set("password", "pass");
        rig
    }

    fn set(&self, name: &str, value: &str) {
        self.profile.set(&format!("Preferences/MailNotification/{name}"), value);
    }

    /// The commands without the first one, which names this computer.
    async fn conversation(&mut self) -> Vec<String> {
        let seen = timeout(Duration::from_secs(10), self.conversations.recv()).await.expect("no mail").unwrap();
        let host = nix::unistd::gethostname().unwrap().into_string().unwrap();
        assert!(seen.is_empty() || seen[0] == format!("ehlo {host}"), "{seen:?}");
        seen.into_iter().skip(1).collect()
    }

    /// Waits for as many lines, all of them warnings.
    async fn log(&self, count: usize) -> Vec<String> {
        for _ in 0..1000 {
            if self.log.lock().unwrap().len() >= count {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let lines = self.log.lock().unwrap().clone();
        assert!(lines.iter().all(|(severity, _)| *severity == Severity::Warning));
        let strip = |text: String| text.strip_prefix("Email Notification Error: ").unwrap().to_owned();
        lines.into_iter().map(|(_, text)| strip(text)).collect()
    }
}

/// Returns the stream when the client may encrypt it.
async fn talk<S: AsyncRead + AsyncWrite + Unpin>(
    stream: S,
    script: Script,
    seen: &mut Vec<String>,
    is_encrypted: bool,
) -> Option<S> {
    let mut stream = BufReader::new(stream);
    if !is_encrypted {
        stream.write_all(format!("{}\r\n", answer(script, "")).as_bytes()).await.ok()?;
    }
    let mut command = Vec::new();
    let mut in_message = false;
    while stream.read_until(b'\n', &mut command).await.is_ok_and(|read| read > 0) {
        if in_message && !command.ends_with(b"\r\n.\r\n") {
            continue;
        }
        // The program sends Latin-1.
        let text: String = command.drain(..).map(char::from).collect();
        let text =
            if in_message { text.strip_suffix("\r\n.\r\n") } else { text.strip_suffix("\r\n") }.unwrap().to_owned();
        let reply = answer(script, if in_message { "." } else { &text });
        in_message = !in_message && text == "data" && reply.starts_with('3');
        let encrypts = text == "starttls" && reply.starts_with("220");
        seen.push(text);
        stream.write_all(format!("{reply}\r\n").as_bytes()).await.ok()?;
        stream.flush().await.ok()?;
        if encrypts {
            return Some(stream.into_inner());
        }
    }
    None
}

fn after_login(login: &[&str]) -> Vec<String> {
    let mail = ["mail from:<me@example.org>", "rcpt to:<you@example.org>", "data", "<message>", "QUIT"];
    login.iter().chain(&mail).map(|&command| command.to_owned()).collect()
}

/// Puts a mark in the place of the message.
fn without_message(mut seen: Vec<String>) -> Vec<String> {
    for command in &mut seen {
        if command.starts_with("Date: ") {
            *command = "<message>".to_owned();
        }
    }
    seen
}

#[tokio::test]
async fn a_test_mail_arrives() {
    let mut rig = Rig::new(&[], "None").await;
    rig.mailer.send_test();
    let seen = rig.conversation().await;
    let (date, rest) = seen[3].split_once("\r\n").unwrap();
    assert!(jiff::fmt::rfc2822::parse(date.strip_prefix("Date: ").unwrap()).is_ok(), "{date}");
    let body = BASE64_STANDARD.encode("This is a test email.\r\nThank you for using Millrace.\r\n");
    let expected = format!(
        "From: Millrace <me@example.org>\r\nSubject: Test email\r\nTo: you@example.org\r\nMIME-Version: 1.0\r\n\
         Content-Type: text/plain; charset=UTF-8\r\nContent-Transfer-Encoding: base64\r\n\r\n{body}"
    );
    assert_eq!(rest, expected);
    assert_eq!(without_message(seen), after_login(&[]));
    assert!(rig.log.lock().unwrap().is_empty());
}

#[tokio::test]
async fn logs_in_with_the_best_method_that_the_server_offers() {
    // The digests are upstream's for this challenge.
    let cram: &[&str] = &["auth cram-md5", "dXNlciAyMjRmOGFmMWJmOWJjZjI2ZjRlZjAzMjllMDYxNDA1Yw=="];
    let cases: [(Script, &[&str]); 5] = [
        (&[], cram),
        (&[("ehlo", "250-hi\r\n250 auth LOGIN plain")], &["auth plain AHVzZXIAcGFzcw=="]),
        (
            &[
                ("ehlo", "250-hi\r\n250-AUTH LOGIN\r\n250 STARTTLS"),
                ("auth login", "334 VXNlcm5hbWU6"),
                ("dXNlcg==", "334 UGFzc3dvcmQ6"),
            ],
            &["auth login", "dXNlcg==", "cGFzcw=="],
        ),
        // The first line of the answer only greets.
        (&[("ehlo", "250 AUTH PLAIN")], &[]),
        (&[("ehlo", "250-hi\r\n250 AUTH XOAUTH2 GSSAPI")], &[]),
    ];
    for (index, (script, login)) in cases.into_iter().enumerate() {
        let mut rig = Rig::new(script, "None").await;
        rig.set("req_auth", "true");
        rig.mailer.send_test();
        assert_eq!(without_message(rig.conversation().await), after_login(login), "{index}");
        let unknown = "The SMTP server does not seem to support any of the authentications modes we support \
             [CRAM-MD5|PLAIN|LOGIN], skipping authentication, knowing it is likely to fail... \
             Server Auth Modes: XOAUTH2|GSSAPI";
        let expected = if index == 4 { vec![unknown] } else { vec![] };
        assert_eq!(rig.log(expected.len()).await, expected, "{index}");
    }
}

#[tokio::test]
async fn an_empty_password_means_no_login() {
    let mut rig = Rig::new(&[], "None").await;
    rig.set("req_auth", "true");
    rig.set("password", "");
    rig.mailer.send_test();
    assert_eq!(without_message(rig.conversation().await), after_login(&[]));
}

#[tokio::test]
async fn says_what_the_server_refused() {
    let cases: [(Script, usize, &str); 10] = [
        (&[("", "554 go away")], 0, "Connection failed, unrecognized reply: 554 go away"),
        (&[("ehlo", "502 what"), ("helo", "502 no")], 1, "Both EHLO and HELO failed, msg: no"),
        (&[("auth", "535 5.7.8 no")], 1, "Authentication failed, msg: 535 5.7.8 no"),
        (&[("dXNl", "535 no")], 2, "Authentication failed, msg: 535 no"),
        (&[("ehlo", "250-hi\r\n250 AUTH LOGIN"), ("auth", "535 no")], 1, "Authentication failed, msg: 535 no"),
        (&[("mail", "550 no mail")], 3, "<mail from> was rejected by server, msg: 550 no mail"),
        (&[("rcpt", "550 no rcpt")], 4, "<rcpt to> was rejected by server, msg: 550 no rcpt"),
        (&[("rcpt to:<b", "550 no b")], 5, "<rcpt to> was rejected by server, msg: 550 no b"),
        (&[("data", "550 no data")], 6, "<data> was rejected by server, msg: 550 no data"),
        (&[(".", "552 too big")], 7, "Message was rejected by the server, error: 552 too big"),
    ];
    for (script, commands, text) in cases {
        let mut rig = Rig::new(script, "None").await;
        rig.set("req_auth", "true");
        rig.set("email", "a@x.org,b@x.org");
        rig.mailer.send_test();
        assert_eq!(rig.log(1).await, [text]);
        assert_eq!(rig.conversation().await.len(), commands, "{text}");
    }
}

#[tokio::test]
async fn names_the_failures_of_the_connection() {
    let rig = Rig::new(&[], "None").await;
    let cases = [
        // The system never hands out port 1, so nobody listens there.
        ("127.0.0.1:1", "Connection refused"),
        ("nosuch.invalid", "Host not found"),
        ("", "Host not found"),
        ("::1", "Host not found"),
    ];
    for (index, (server, text)) in cases.into_iter().enumerate() {
        rig.set("smtp_server", server);
        rig.mailer.send_test();
        assert_eq!(rig.log(index + 1).await[index], text, "{server:?}");
    }
}

#[tokio::test]
async fn a_server_that_hangs_up_causes_no_message() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let rig = Rig::new(&[], "None").await;
    rig.set("smtp_server", &listener.local_addr().unwrap().to_string());
    rig.mailer.send_test();
    let (mut stream, _) = listener.accept().await.unwrap();
    stream.write_all(b"220 hi\r\n").await.unwrap();
    drop(stream);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(rig.log.lock().unwrap().is_empty());
}

#[tokio::test]
async fn encrypts_before_it_logs_in() {
    const OFFER: &str = "250-hi\r\n250-STARTTLS\r\n250 AUTH PLAIN";
    for (encryption, commands) in [("STARTTLS", 2), ("SMTPS", 0)] {
        let mut rig = Rig::new(&[("ehlo", OFFER), ("starttls", "220 go")], encryption).await;
        rig.mailer = rig.mailer.clone().without_certificate_checks();
        rig.set("req_auth", "true");
        rig.mailer.send_test();
        let mut seen = rig.conversation().await;
        if encryption == "STARTTLS" {
            assert_eq!(seen[0], "starttls");
            assert!(seen[1].starts_with("ehlo "), "{seen:?}");
        }
        let rest = seen.split_off(commands);
        assert_eq!(without_message(rest), after_login(&["auth plain AHVzZXIAcGFzcw=="]), "{encryption}");
        assert!(rig.log.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn sends_nothing_without_the_encryption_that_the_settings_ask_for() {
    let required = "STARTTLS is required but was not";
    let cases: [(Script, String, usize); 2] = [
        (&[], format!("{required} offered by the server. Unable to send the email."), 0),
        (
            &[("ehlo", "250-hi\r\n250 STARTTLS"), ("starttls", "454 no")],
            format!("{required} enabled by the server. Unable to send the email."),
            1,
        ),
    ];
    for (script, text, commands) in cases {
        let mut rig = Rig::new(script, "STARTTLS").await;
        rig.set("req_auth", "true");
        rig.mailer.send_test();
        assert_eq!(rig.log(1).await, [text]);
        assert_eq!(rig.conversation().await.len(), commands);
    }
}

#[tokio::test]
async fn refuses_a_certificate_that_nobody_vouches_for() {
    const HINT: &str = "Check the email server supports SMTPS (SMTP over SSL) and you are using the correct port";
    for (encryption, lines) in [("SMTPS", 2), ("STARTTLS", 1)] {
        let mut rig = Rig::new(&[("ehlo", "250-hi\r\n250 STARTTLS"), ("starttls", "220 go")], encryption).await;
        // This setting is for downloads only.
        rig.profile.set("Preferences/Advanced/IgnoreSSLErrors", "true");
        rig.set("req_auth", "true");
        rig.mailer.send_test();
        let log = rig.log(lines).await;
        assert_eq!((log.len(), log[lines - 1] == HINT), (lines, encryption == "SMTPS"), "{log:?}");
        assert!(rig.conversation().await.iter().all(|command| command == "starttls"));
    }
    // A server without encryption.
    let rig = Rig::new(&[], "None").await;
    rig.set("SMTPEncryptionType", "SMTPS");
    rig.mailer.send_test();
    let log = rig.log(2).await;
    assert!(log[0].starts_with("Error during SSL handshake") && log[1] == HINT, "{log:?}");
}

#[tokio::test]
async fn each_group_of_recipients_gets_its_own_mail() {
    let mut rig = Rig::new(&[], "None").await;
    rig.set("email", "a@x.org, b@x.org;c@x.org; ;,");
    rig.mailer.send_test();
    let mut recipients = Vec::new();
    for _ in 0..2 {
        let seen = rig.conversation().await;
        let to: Vec<String> = seen.iter().filter(|command| command.starts_with("rcpt")).cloned().collect();
        let header = seen.iter().find_map(|command| command.split("\r\n").find(|line| line.starts_with("To: ")));
        recipients.push((header.unwrap().to_owned(), to.join(" ")));
    }
    recipients.sort();
    let expected = [
        ("To: a@x.org, b@x.org".to_owned(), "rcpt to:<a@x.org> rcpt to:<b@x.org>".to_owned()),
        ("To: c@x.org".to_owned(), "rcpt to:<c@x.org>".to_owned()),
    ];
    assert_eq!(recipients, expected);
    assert!(rig.conversations.try_recv().is_err());
}

#[tokio::test]
async fn nothing_is_sent_while_notifications_are_off() {
    let mut rig = Rig::new(&[], "None").await;
    rig.set("enabled", "false");
    rig.mailer.send_test();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(rig.conversations.try_recv().is_err() && rig.log.lock().unwrap().is_empty());
}

#[tokio::test]
async fn addresses_cannot_bring_in_commands() {
    let mut rig = Rig::new(&[], "None").await;
    rig.set("sender", "é\u{4e2d}\r\nquit@example.org");
    rig.mailer.send_test();
    let seen = rig.conversation().await;
    assert_eq!(seen[0], "mail from:<é?  quit@example.org>");
    assert_eq!(seen.len(), 5);
}

#[test]
fn headers_are_folded_and_encoded_as_upstream_does() {
    let now: ZonedDateTime = "2026-12-04T13:15:23+01:00[Europe/Berlin]".parse().unwrap();
    let to: Vec<String> = (0..6).map(|number| format!("someone{number:02}@example.org")).collect();
    let message = compose("m\u{e9}@example.org", &to, "a\r\nBcc: =?b", &"x".repeat(100), &now);
    let (head, body) = message.split_once("\r\n\r\n").unwrap();
    let expected = format!(
        "Date: Fri, 04 Dec 2026 13:15:23 +0100\r\n\
         From: =?utf-8?b?{}?=\r\n\
         Subject: =?utf-8?b?{}?=\r\n\
         To: someone00@example.org, someone01@example.org, someone02@example.org, someone03@example.org,\r\n \
         someone04@example.org, someone05@example.org\r\n",
        BASE64_STANDARD.encode("Millrace <m\u{e9}@example.org>"),
        BASE64_STANDARD.encode("a  Bcc: =?b"),
    );
    assert!(head.starts_with(&expected), "{head}");
    let lines: Vec<&str> = body.split("\r\n").collect();
    assert!(lines.iter().all(|line| (1..=76).contains(&line.len())), "{lines:?}");
    assert_eq!(BASE64_STANDARD.decode(lines.concat()).unwrap(), "x".repeat(100).as_bytes());
}
