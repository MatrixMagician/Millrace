use std::sync::Arc;

use mr_config::SettingsStore;

use crate::{Downloader, DynamicDns, Mailer, Reporter};

/// The servers that the services ask, without a path at the end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sites {
    /// Shows the address of its client.
    pub address_check: String,
    pub dyndns: String,
    pub no_ip: String,
}

impl Default for Sites {
    fn default() -> Self {
        Self {
            address_check: "https://checkip.dyndns.org".to_owned(),
            dyndns: "https://members.dyndns.org".to_owned(),
            no_ip: "https://dynupdate.no-ip.com".to_owned(),
        }
    }
}

impl Sites {
    /// One server in the place of all, for tests. Each site is a folder there with the name of its field.
    pub fn at(server: &str) -> Self {
        let site = |name: &str| format!("{server}/{name}");
        Self { address_check: site("address_check"), dyndns: site("dyndns"), no_ip: site("no_ip") }
    }
}

/// The network services that run beside the session. They read the settings when they need them.
pub struct Services {
    pub mailer: Mailer,
    dynamic_dns: DynamicDns,
}

impl Services {
    /// Nothing touches the network before `configure`.
    pub fn new(settings: Arc<SettingsStore>, downloader: Downloader, reporter: Reporter, sites: Sites) -> Self {
        Self {
            mailer: Mailer::new(Arc::clone(&settings), reporter.clone()),
            dynamic_dns: DynamicDns::new(settings, downloader, reporter, sites),
        }
    }

    /// Follows the settings. Call it at the start and after every change.
    pub async fn configure(&self, serves_web_ui: bool) {
        self.dynamic_dns.configure(serves_web_ui);
    }

    /// Puts what the services remember into the settings.
    pub fn stop(&self) {
        self.dynamic_dns.stop();
    }
}
