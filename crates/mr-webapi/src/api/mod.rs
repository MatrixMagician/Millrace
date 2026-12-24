//! One module per controller. A controller turns parameters into an answer and knows nothing of HTTP.

mod app;
mod clientdata;
mod log;
mod parse;
mod rss;
mod search;
mod serialize;
mod sync;
mod torrentcreator;
mod torrents;
mod transfer;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use mr_config::Utf8PathBuf;
use mr_core::{Session, TorrentCreator};
use mr_http::Form;
use serde_json::Value;

use crate::WebConfig;

pub use app::{change_preferences, interfaces, normal_subnet, read_preferences, set_api_key};
pub use clientdata::ClientData;

/// What every controller can reach. One per server.
pub struct Context {
    pub config: Arc<WebConfig>,
    client_data: ClientData,
    creator: TorrentCreator,
}

impl Context {
    pub fn new(config: Arc<WebConfig>) -> Self {
        let creator = TorrentCreator::new(config.core.clone(), &config.settings);
        Self { config, client_data: ClientData::default(), creator }
    }

    /// Runs a command on the session. It fails only while the program ends.
    async fn call<T: Send + 'static>(
        &self,
        command: impl FnOnce(&mut Session) -> T + Send + 'static,
    ) -> Result<T, ApiError> {
        let ended = || ApiError::Conflict("The session has ended".to_owned());
        self.config.core.call(command).await.ok_or_else(ended)
    }
}

/// What controllers remember for one web session.
#[derive(Default)]
pub struct SessionState {
    pub sync: Mutex<sync::SyncState>,
    pub torrents: Mutex<torrents::MetadataCache>,
}

/// The query of a GET request or the form of a POST request.
#[derive(Clone, Debug, Default)]
pub struct Request {
    pub params: BTreeMap<String, String>,
    /// Uploaded files by name.
    pub files: BTreeMap<String, Vec<u8>>,
}

impl From<Form> for Request {
    fn from(Form { params, files }: Form) -> Self {
        Self { params, files }
    }
}

impl Request {
    pub fn from_query(query: BTreeMap<String, Vec<u8>>) -> Self {
        let text = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
        Self { params: query.into_iter().map(|(name, value)| (name, text(value))).collect(), ..Self::default() }
    }

    /// An absent parameter reads as an empty one, as in upstream.
    pub fn text(&self, name: &str) -> &str {
        self.params.get(name).map_or("", String::as_str)
    }

    pub fn require(&self, names: &[&str]) -> Result<(), ApiError> {
        let missing: Vec<&str> = names.iter().copied().filter(|name| !self.params.contains_key(*name)).collect();
        if missing.is_empty() {
            return Ok(());
        }
        Err(ApiError::BadParams(format!("Missing required parameters: {}", missing.join(", "))))
    }

    pub fn flag(&self, name: &str) -> Option<bool> {
        parse_bool(self.text(name))
    }
}

/// `None` for anything but the words that upstream's `Utils::String::parseBool` knows.
pub fn parse_bool(text: &str) -> Option<bool> {
    let is = |word: &str| text.eq_ignore_ascii_case(word);
    if is("true") { Some(true) } else { is("false").then_some(false) }
}

#[derive(Debug, PartialEq)]
pub enum Body {
    /// 204
    None,
    Text(String),
    Json(Value),
    Data {
        bytes: Vec<u8>,
        mime: &'static str,
        file_name: String,
    },
    /// Sent from the disk, in ranges if the client asks.
    File(Utf8PathBuf),
}

#[derive(Debug, PartialEq)]
pub struct Answer {
    pub body: Body,
    /// 202 instead of 200, because the work goes on.
    pub is_accepted: bool,
}

impl From<Body> for Answer {
    fn from(body: Body) -> Self {
        Self { body, is_accepted: false }
    }
}

impl From<Value> for Answer {
    fn from(value: Value) -> Self {
        Body::Json(value).into()
    }
}

impl From<String> for Answer {
    fn from(text: String) -> Self {
        Body::Text(text).into()
    }
}

/// The work is done and there is nothing to say.
impl From<()> for Answer {
    fn from((): ()) -> Self {
        Body::None.into()
    }
}

/// The text goes to the client. If it is empty, the client gets the name of the status.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ApiError {
    /// 400
    #[error("{0}")]
    BadParams(String),
    /// 403
    #[error("{0}")]
    AccessDenied(String),
    /// 404
    #[error("{0}")]
    NotFound(String),
    /// 409
    #[error("{0}")]
    Conflict(String),
    /// 415
    #[error("{0}")]
    BadData(String),
}

pub type Result<T = Answer, E = ApiError> = std::result::Result<T, E>;

/// Actions that accept `POST` only. Ported from `m_allowedMethod` in `webapplication.h`.
pub const POST_ONLY: &[(&str, &str)] = &[
    ("app", "deleteAPIKey"),
    ("app", "rotateAPIKey"),
    ("app", "sendTestEmail"),
    ("app", "setCookies"),
    ("app", "setPreferences"),
    ("app", "shutdown"),
    ("auth", "login"),
    ("auth", "logout"),
    ("clientdata", "store"),
    ("rss", "addFeed"),
    ("rss", "addFolder"),
    ("rss", "cloneRule"),
    ("rss", "importRules"),
    ("rss", "markAsRead"),
    ("rss", "moveItem"),
    ("rss", "refreshItem"),
    ("rss", "removeItem"),
    ("rss", "removeRule"),
    ("rss", "renameRule"),
    ("rss", "setFeedRefreshInterval"),
    ("rss", "setFeedURL"),
    ("rss", "setRule"),
    ("search", "delete"),
    ("search", "downloadTorrent"),
    ("search", "enablePlugin"),
    ("search", "installPlugin"),
    ("search", "start"),
    ("search", "stop"),
    ("search", "uninstallPlugin"),
    ("search", "updatePlugins"),
    ("torrentcreator", "addTask"),
    ("torrentcreator", "deleteTask"),
    ("torrents", "add"),
    ("torrents", "addPeers"),
    ("torrents", "addTags"),
    ("torrents", "addTrackers"),
    ("torrents", "addWebSeeds"),
    ("torrents", "bottomPrio"),
    ("torrents", "createCategory"),
    ("torrents", "createTags"),
    ("torrents", "decreasePrio"),
    ("torrents", "delete"),
    ("torrents", "deleteTags"),
    ("torrents", "editCategory"),
    ("torrents", "editTracker"),
    ("torrents", "editWebSeed"),
    ("torrents", "fetchMetadata"),
    ("torrents", "filePrio"),
    ("torrents", "increasePrio"),
    ("torrents", "parseMetadata"),
    ("torrents", "reannounce"),
    ("torrents", "recheck"),
    ("torrents", "removeCategories"),
    ("torrents", "removeTags"),
    ("torrents", "removeTrackers"),
    ("torrents", "removeWebSeeds"),
    ("torrents", "rename"),
    ("torrents", "renameFile"),
    ("torrents", "renameFolder"),
    ("torrents", "setAutoManagement"),
    ("torrents", "setCategory"),
    ("torrents", "setComment"),
    ("torrents", "setDownloadLimit"),
    ("torrents", "setDownloadPath"),
    ("torrents", "setForceStart"),
    ("torrents", "setLocation"),
    ("torrents", "setSSLParameters"),
    ("torrents", "setSavePath"),
    ("torrents", "setShareLimits"),
    ("torrents", "setSuperSeeding"),
    ("torrents", "setTags"),
    ("torrents", "setUploadLimit"),
    ("torrents", "start"),
    ("torrents", "stop"),
    ("torrents", "toggleFirstLastPiecePrio"),
    ("torrents", "toggleSequentialDownload"),
    ("torrents", "topPrio"),
    ("transfer", "banPeers"),
    ("transfer", "pauseSession"),
    ("transfer", "resumeSession"),
    ("transfer", "setDownloadLimit"),
    ("transfer", "setSpeedLimits"),
    ("transfer", "setSpeedLimitsMode"),
    ("transfer", "setUploadLimit"),
    ("transfer", "toggleSpeedLimitsMode"),
];

/// Runs an action. `None` means that there is no such controller.
pub async fn run(
    scope: &str,
    action: &str,
    context: &Context,
    session: &SessionState,
    request: &Request,
) -> Option<Result> {
    Some(match scope {
        "app" => app::run(action, context, request).await,
        "clientdata" => clientdata::run(action, context, request).await,
        "log" => log::run(action, context, request),
        "rss" => rss::run(action, context, request).await,
        "search" => search::run(action, context, request).await,
        "sync" => sync::run(action, context, session, request).await,
        "torrentcreator" => torrentcreator::run(action, context, request).await,
        "torrents" => torrents::run(action, context, session, request).await,
        "transfer" => transfer::run(action, context, request).await,
        _ => return None,
    })
}

fn unknown_action() -> Result {
    Err(ApiError::NotFound("Endpoint does not exist".to_owned()))
}
