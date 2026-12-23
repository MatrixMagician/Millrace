use std::collections::BTreeMap;
use std::fmt::Write;

use anyhow::{Context, Result};

use crate::{Scenario, Site};

/// Only this machine, no random ports, fast updates and [`PASSWORD`](crate::PASSWORD).
const COMMON: &[(&str, &str)] = &[
    ("BitTorrent/Session/DHTEnabled", "false"),
    ("BitTorrent/Session/InterfaceAddress", "127.0.0.1"),
    ("BitTorrent/Session/LSDEnabled", "false"),
    ("BitTorrent/Session/MultiConnectionsPerIp", "true"),
    ("BitTorrent/Session/PeXEnabled", "false"),
    ("BitTorrent/Session/Port", "{bt_port}"),
    ("BitTorrent/Session/RefreshInterval", "250"),
    ("BitTorrent/Session/SSL/Port", "{ssl_port}"),
    ("Core/AutoDeleteAddedTorrentFile", "Never"),
    ("Meta/MigrationVersion", "12"),
    ("Network/PortForwardingEnabled", "false"),
    (
        "WebUI/Password_PBKDF2",
        "\"@ByteArray(BwcHBwcHBwcHBwcHBwcHBw==:qtUwKauIbYfdR5LzK553lCcfpO17JIFmPPZAQMhcjlfau5zWWdFyURF867n2x9anyPbgi4IAOXQjQfgXylSLHw==)\"",
    ),
];

/// The settings file that both programs start with.
pub fn settings(scenario: &Scenario, site: &Site) -> Result<String> {
    let names = site.names()?;
    let mut sections: BTreeMap<&str, BTreeMap<String, String>> = BTreeMap::new();
    let own = scenario.settings.iter().map(|(key, value)| (key.as_str(), value.as_str()));
    for (key, value) in COMMON.iter().copied().chain(own) {
        let (section, key) = key.split_once('/').with_context(|| format!("{key:?} has no section"))?;
        sections.entry(section).or_default().insert(key.replace('/', "\\"), names.expand(value)?);
    }
    let mut text = String::new();
    for (section, entries) in sections {
        writeln!(text, "[{section}]")?;
        for (key, value) in entries {
            writeln!(text, "{key}={value}")?;
        }
        writeln!(text)?;
    }
    Ok(text)
}
