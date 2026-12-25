//! Notification mail. Ported from upstream's `src/base/net/smtpclient.cpp`, with the keys of
//! `src/base/preferences.cpp`.

use std::sync::Arc;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use jiff::ZonedDateTime;
use mr_config::SettingsStore;
use mr_i18n::{renamed, tr};
use rustls::ClientConfig;

use crate::smtp::{Encryption, Envelope, Server, deliver};
use crate::{Reporter, Severity, tls};

/// Sends mail with the server and the addresses from the settings. Cheap to clone.
#[derive(Clone)]
pub struct Mailer {
    settings: Arc<SettingsStore>,
    reporter: Reporter,
    /// `None` only if `ring` lacked the default protocol versions.
    tls: Option<Arc<ClientConfig>>,
}

impl Mailer {
    pub(crate) fn new(settings: Arc<SettingsStore>, reporter: Reporter) -> Self {
        // As upstream, mail does not follow the setting that ignores the errors of downloads.
        Self { settings, reporter, tls: tls::client_config(false).map(Arc::new) }
    }

    #[cfg(test)]
    pub(crate) fn without_certificate_checks(mut self) -> Self {
        self.tls = tls::client_config(true).map(Arc::new);
        self
    }

    fn text(&self, name: &str) -> String {
        self.settings.get(&format!("Preferences/MailNotification/{name}"), String::new())
    }

    fn flag(&self, name: &str) -> bool {
        self.settings.get(&format!("Preferences/MailNotification/{name}"), false)
    }

    pub fn is_enabled(&self) -> bool {
        self.flag("enabled")
    }

    /// Does nothing while notifications are off, as upstream.
    pub fn send_test(&self) {
        if self.is_enabled() {
            let (test, thanks) =
                (tr("Application", "This is a test email."), tr("Application", "Thank you for using qBittorrent."));
            self.send(&tr("Application", "Test email"), &format!("{test}\n{}\n", renamed(thanks)));
        }
    }

    /// Sends in the background. A failure goes to the log. It needs a `tokio` runtime.
    ///
    /// A semicolon in the setting parts groups of recipients, and each group gets a mail of its own.
    pub fn send(&self, subject: &str, body: &str) {
        let from = self.text("sender");
        for group in self.text("email").replace(' ', "").split(';') {
            let to: Vec<String> = group.split(',').filter(|to| !to.is_empty()).map(str::to_owned).collect();
            if to.is_empty() {
                continue;
            }
            let message = compose(&from, &to, subject, body, &ZonedDateTime::now());
            let envelope = Envelope { from: from.clone(), to, message };
            let (server, tls, reporter) = (self.server(), self.tls.clone(), self.reporter.clone());
            tokio::spawn(async move {
                let warn = |text: &str| reporter.add(Severity::Warning, format!("Email Notification Error: {text}"));
                deliver(&server, tls, &envelope, &warn).await;
            });
        }
    }

    fn server(&self) -> Server {
        let encryption = match self.text("SMTPEncryptionType").as_str() {
            "None" => Encryption::None,
            "STARTTLS" => Encryption::StartTls,
            _ => Encryption::Smtps,
        };
        let address = self.text("smtp_server");
        let mut parts = address.split(':');
        let host = parts.next().unwrap_or_default().to_owned();
        let port = parts.next().and_then(|port| port.trim().parse().ok()).unwrap_or(encryption.default_port());
        let (user, password) =
            if self.flag("req_auth") { (self.text("username"), self.text("password")) } else { Default::default() };
        let credentials = (!user.is_empty() && !password.is_empty()).then_some((user, password));
        Server { host, port, encryption, credentials }
    }
}

/// Header and body, with `\r\n` between lines. The lines of the body are short, because a server may refuse
/// long ones. An encoded header stays on one line, as in upstream.
pub(crate) fn compose(from: &str, to: &[String], subject: &str, body: &str, now: &ZonedDateTime) -> String {
    const LINE: usize = 76;
    let mut message = format!("Date: {}\r\n", now.strftime("%a, %d %b %Y %H:%M:%S %z"));
    message += &header("From", &format!("Millrace <{from}>"));
    message += &header("Subject", subject);
    message += &header("To", &to.join(", "));
    message += "MIME-Version: 1.0\r\nContent-Type: text/plain; charset=UTF-8\r\nContent-Transfer-Encoding: base64\r\n";
    let body = BASE64_STANDARD.encode(body.replace('\n', "\r\n"));
    for (index, c) in body.chars().enumerate() {
        if index % LINE == 0 {
            message += "\r\n";
        }
        message.push(c);
    }
    message
}

/// Ported from `encodeMimeHeader`.
fn header(name: &str, value: &str) -> String {
    // A line break in a value would start another header.
    let value = value.replace(|c: char| c.is_ascii_control(), " ");
    if !value.is_ascii() || value.contains("=?") {
        return format!("{name}: =?utf-8?b?{}?=\r\n", BASE64_STANDARD.encode(value));
    }
    let mut lines = String::new();
    let mut line = format!("{name}: ");
    for (index, word) in value.split(' ').enumerate() {
        if line.len() > 78 {
            lines += &line;
            lines += "\r\n";
            line.clear();
        }
        if index > 0 {
            line.push(' ');
        }
        line += word;
    }
    lines + &line + "\r\n"
}
