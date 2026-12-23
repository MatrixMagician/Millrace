use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};

use crate::site::{PASSWORD, Site, TORRENTS, USER};

/// Placeholders of the form `{name}`, which stand for what differs between the two programs. A scenario uses them in
/// requests, and [`hide`](Self::hide) puts them back into answers.
pub struct Names {
    values: BTreeMap<String, String>,
    /// Numbers that belong to a name wherever they appear.
    ports: Vec<(&'static str, u16)>,
    profile: String,
    application: &'static str,
    fixtures: PathBuf,
}

impl Site {
    pub fn names(&self) -> Result<Names> {
        let profile = self.profile.to_str().context("the profile path is not UTF-8")?.to_owned();
        let ports = &self.ports;
        let ports = vec![
            ("web_port", ports.web),
            ("bt_port", ports.torrents),
            ("ssl_port", ports.ssl_torrents),
            ("seeder_port", ports.seeder),
            ("world_port", ports.world),
        ];
        let mut values: BTreeMap<String, String> =
            ports.iter().map(|(name, port)| ((*name).to_owned(), port.to_string())).collect();
        for (name, value) in [
            ("profile", profile.clone()),
            ("fixtures", self.fixtures.to_str().context("the fixture path is not UTF-8")?.to_owned()),
            ("application", self.application.to_owned()),
            ("seeder", format!("127.0.0.1:{}", self.ports.seeder)),
            ("world", format!("http://127.0.0.1:{}", self.ports.world)),
            ("user", USER.to_owned()),
            ("password", PASSWORD.to_owned()),
            ("megabyte", "x".repeat(1 << 20)),
        ] {
            values.insert(name.to_owned(), value);
        }
        for (name, id) in TORRENTS {
            values.insert(format!("id:{name}"), (*id).to_owned());
        }
        Ok(Names { values, ports, profile, application: self.application, fixtures: self.fixtures.clone() })
    }
}

impl Names {
    pub fn insert(&mut self, name: &str, value: String) {
        self.values.insert(name.to_owned(), value);
    }

    /// Replaces the placeholders. Braces around anything but a name stay as they are.
    pub fn expand(&self, text: &str) -> Result<String> {
        let mut expanded = String::new();
        let mut rest = text;
        while let Some(start) = rest.find('{') {
            expanded.push_str(&rest[..start]);
            rest = &rest[start..];
            let name = rest.find('}').map(|end| &rest[1..end]).filter(|name| is_name(name));
            if let Some(name) = name {
                expanded.push_str(&self.value(name)?);
                rest = &rest[name.len() + 2..];
            } else {
                expanded.push('{');
                rest = &rest[1..];
            }
        }
        Ok(expanded + rest)
    }

    fn value(&self, name: &str) -> Result<String> {
        if let Some(file) = name.strip_prefix("file:") {
            return fs::read_to_string(self.fixtures.join(file)).with_context(|| format!("fixture {file:?}"));
        }
        if let Some(value) = self.values.get(name) {
            return Ok(value.clone());
        }
        bail!("nothing is called {{{name}}}")
    }

    /// The bytes of an upload.
    pub fn content(&self, text: &str) -> Result<Vec<u8>> {
        match text.strip_prefix("{torrent:").and_then(|name| name.strip_suffix('}')) {
            Some(name) => {
                let path = self.fixtures.join("torrents").join(name).with_extension("torrent");
                fs::read(&path).with_context(|| path.display().to_string())
            }
            None => Ok(self.expand(text)?.into_bytes()),
        }
    }

    /// Replaces the paths and the ports of this side.
    pub fn hide(&self, text: &str) -> String {
        let mut text = text.replace(&self.profile, "{profile}");
        if let Some(fixtures) = self.fixtures.to_str() {
            text = text.replace(fixtures, "{fixtures}");
        }
        text = text.replace(&format!("{{profile}}/{}", self.application), "{profile}/{application}");
        for (name, port) in &self.ports {
            text = replace_number(&text, &port.to_string(), &format!("{{{name}}}"));
        }
        text
    }

    pub fn port_name(&self, number: u64) -> Option<&'static str> {
        self.ports.iter().find(|(_, port)| u64::from(*port) == number).map(|(name, _)| *name)
    }
}

fn is_name(text: &str) -> bool {
    let is_word = |text: &str| {
        text.starts_with(|first: char| first.is_ascii_lowercase())
            && text.chars().all(|letter| letter.is_ascii_alphanumeric() || letter == '_')
    };
    text.starts_with("id:") || text.starts_with("file:") || is_word(text)
}

fn replace_number(text: &str, number: &str, name: &str) -> String {
    let mut replaced = String::new();
    let mut rest = text;
    while let Some(start) = rest.find(number) {
        let end = start + number.len();
        let is_part = rest[..start].ends_with(|last: char| last.is_ascii_digit())
            || rest[end..].starts_with(|next: char| next.is_ascii_digit());
        replaced.push_str(&rest[..start]);
        replaced.push_str(if is_part { number } else { name });
        rest = &rest[end..];
    }
    replaced + rest
}
