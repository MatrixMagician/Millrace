//! The Web API and the WebUI. Ported from upstream's `src/webui`.
//!
//! `mr-http` speaks HTTP, `app` decides who may do what, and `api` holds one module per controller.
//! Controllers read the latest `SessionView` and send commands to the session. They never see HTTP.

mod api;
mod app;
mod configuration;
mod files;
mod json;
mod languages;
mod net;
mod password;
mod sessions;
mod tls;
mod translation;

use std::sync::Arc;

use mr_config::{Profile, SettingsStore};
use mr_core::{CoreHandle, Log, WatchedFolders};
use mr_net::{Downloader, Services};
use mr_rss::Rss;
use mr_search::SearchJobs;

pub use api::{ApiError, interfaces, normal_subnet};
pub use app::{Preferences, WebUi, WebUiStatus};
pub use languages::LANGUAGES;
pub use password::{generate_password, hash_password, is_valid_api_key, verify_password};
pub use tls::{has_certificates, has_private_key};

/// What the Web API needs from the rest of the program.
pub struct WebConfig {
    pub core: CoreHandle,
    pub settings: Arc<SettingsStore>,
    pub profile: Arc<Profile>,
    pub log: Arc<Log>,
    pub watched_folders: WatchedFolders,
    pub downloader: Downloader,
    pub services: Arc<Services>,
    pub rss: Rss,
    pub search: SearchJobs,
    /// `app/version` and `app/webapiVersion`, such as `5.3.1` and `2.16.2`.
    pub upstream_version: &'static str,
    pub upstream_api_version: &'static str,
    /// Seconds since the Unix epoch.
    pub launch_time: u64,
    /// Whether the WebUI runs when the settings do not say. Upstream's GUI program leaves it off.
    pub is_enabled_by_default: bool,
    /// Makes the log file follow the settings.
    pub apply_log_settings: Box<dyn Fn() + Send + Sync>,
    /// Ends the program in an orderly way.
    pub shut_down: Box<dyn Fn() + Send + Sync>,
    /// Used while the settings hold no password.
    pub temporary_password: Option<String>,
}
