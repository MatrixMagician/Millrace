use std::sync::Arc;

use mr_config::SettingsStore;

use crate::{Mailer, Reporter};

/// The network services that run beside the session. They read the settings when they need them.
pub struct Services {
    pub mailer: Mailer,
}

impl Services {
    /// Nothing touches the network yet.
    pub fn new(settings: Arc<SettingsStore>, reporter: Reporter) -> Self {
        Self { mailer: Mailer::new(settings, reporter) }
    }
}
