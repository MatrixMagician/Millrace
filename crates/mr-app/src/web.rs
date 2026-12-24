//! Starts the WebUI and tells the user how to reach it. Ported from upstream's `application.cpp`.

use std::sync::Arc;

use mr_config::{Profile, SettingsStore};
use mr_core::{CoreHandle, Log, WatchedFolders};
use mr_net::{Downloader, Services};
use mr_rss::Rss;
use mr_search::SearchJobs;
use mr_webapi::{WebConfig, WebUi, WebUiStatus, generate_password};
use tokio::sync::mpsc::UnboundedSender;

use crate::file_log::LogFile;
use crate::{UPSTREAM_API_VERSION, UPSTREAM_VERSION};

pub struct Parts {
    pub core: CoreHandle,
    pub settings: Arc<SettingsStore>,
    pub profile: Arc<Profile>,
    pub log: Arc<Log>,
    pub watched_folders: WatchedFolders,
    pub downloader: Downloader,
    pub services: Arc<Services>,
    pub rss: Rss,
    pub log_file: Arc<LogFile>,
    pub search: SearchJobs,
    pub launch_time: u64,
    /// Gets a message when a client asks the program to end.
    pub quit: UnboundedSender<()>,
    /// The WebUI is then off by default, and the user sets its password in the preferences.
    pub is_graphical: bool,
}

/// The WebUI before its start.
pub struct Prepared {
    pub web: WebUi,
    core: CoreHandle,
    user: String,
    temporary_password: Option<String>,
    is_graphical: bool,
}

pub fn prepare(parts: Parts) -> Prepared {
    let Parts {
        core,
        settings,
        profile,
        log,
        watched_folders,
        downloader,
        services,
        rss,
        search,
        log_file,
        launch_time,
        quit,
        is_graphical,
    } = parts;
    let has_password = !settings.get("WebUI/Password_PBKDF2", Vec::<u8>::new()).is_empty();
    let temporary_password = (!has_password && !is_graphical).then(|| generate_password(9));
    let user = settings.get("WebUI/Username", "admin".to_owned());
    let messages = Arc::clone(&log);
    let web = WebUi::new(WebConfig {
        core: core.clone(),
        settings,
        profile,
        log,
        watched_folders,
        downloader,
        services,
        rss,
        search,
        upstream_version: UPSTREAM_VERSION,
        upstream_api_version: UPSTREAM_API_VERSION,
        launch_time,
        is_enabled_by_default: !is_graphical,
        apply_log_settings: Box::new(move || log_file.apply_settings(&messages)),
        // The program may be ending already.
        shut_down: Box::new(move || {
            let _ = quit.send(());
        }),
        temporary_password: temporary_password.clone(),
    });
    Prepared { web, core, user, temporary_password, is_graphical }
}

/// Waits for the saved torrents first. Does nothing if the session ends before.
pub async fn start(prepared: Prepared) {
    let Prepared { web, core, user, temporary_password, is_graphical } = prepared;
    if !core.restored().await {
        return;
    }
    web.start().await;
    if !is_graphical {
        announce(&web.status(), &user, temporary_password.as_deref());
    }
}

fn announce(status: &WebUiStatus, user: &str, temporary_password: Option<&str>) {
    println!("\n******** Information ********");
    match status {
        WebUiStatus::Listening { url } => {
            println!("To control Millrace, access the WebUI at: {url}");
            if let Some(password) = temporary_password {
                println!("The WebUI administrator username is: {user}");
                println!(
                    "The WebUI administrator password was not set. A temporary password is provided for this session: {password}"
                );
                println!("You should set your own password in program preferences.");
            }
        }
        WebUiStatus::Disabled => {
            println!("The WebUI is disabled! To enable the WebUI, edit the config file manually.");
        }
        WebUiStatus::Failed(reason) => {
            eprintln!("WebUI configuration failed. Reason: {reason}");
            eprintln!("To fix the error, you may need to edit the config file manually.");
        }
    }
}
