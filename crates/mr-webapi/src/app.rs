//! Who may do what: web sessions, logins, bans and the checks of a request.
//! Ported from upstream's `webapplication.cpp`, `webui.cpp` and `authcontroller.cpp`.

use std::io::{self, ErrorKind};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use arc_swap::ArcSwapOption;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use base64::{Engine, alphabet};
use hyper::StatusCode;
use mr_core::{Log, LogKind, WatchedFolders};
use mr_http::{
    Environment, Handler, Headers, ListenOn, Method, Request, Response, Server, TEXT, describe_bind_error, send_file,
};
use serde_json::{Map, Value};
use tokio::task::{JoinError, spawn_blocking};
use tokio_rustls::TlsAcceptor;

use crate::api::{self, ApiError, Body, POST_ONLY};
use crate::configuration::{Configuration, WebSettings};
use crate::files::{FileError, WebFile};
use crate::net::{Authority, forwarded_client, is_in_any, is_loopback, is_same, parse_address};
use crate::password::{generate_api_key, hash_password, is_equal, verify_password};
use crate::sessions::{CurrentSession, FailedLogins, SessionKind, Sessions};
use crate::{WebConfig, json, tls};

/// The actions of `app` after which upstream tells its parts about changed settings.
const APPLY_SETTINGS: &[&str] = &["deleteAPIKey", "rotateAPIKey", "setPreferences"];

/// What the program tells the user at its start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WebUiStatus {
    /// Such as `http://localhost:8080`.
    Listening {
        url: String,
    },
    Disabled,
    /// The text is upstream's `WebUI::errorMessage`.
    Failed(String),
}

/// The WebUI. It reads changed settings after each `POST` to an action of `app` that applies them.
#[derive(Clone)]
pub struct WebUi(Arc<App>);

impl WebUi {
    pub fn new(config: WebConfig) -> Self {
        Self(Arc::new(App {
            context: api::Context::new(Arc::new(config)),
            configuration: ArcSwapOption::empty(),
            state: Mutex::default(),
            login: tokio::sync::Mutex::default(),
            server: tokio::sync::Mutex::default(),
            seen_revision: AtomicU64::default(),
            status: Mutex::new(WebUiStatus::Disabled),
            cache_id: format!("{:x}", rand::random::<u32>()),
        }))
    }

    /// Starts to listen. A failure to listen goes to the log, as in upstream, and is tried again with
    /// the next change of the settings.
    pub async fn start(&self) {
        self.0.configure().await;
        // The start of the program changes settings itself, so the first action to look finds news.
        self.0.seen_revision.store(u64::MAX, Ordering::Relaxed);
    }

    /// For the options of the window.
    pub fn preferences(&self) -> Preferences {
        Preferences(Arc::clone(&self.0))
    }

    pub fn status(&self) -> WebUiStatus {
        lock(&self.0.status).clone()
    }

    /// Stops to listen and ends open connections.
    pub async fn stop(self) {
        let server = self.0.server.lock().await.take();
        if let Some(server) = server {
            server.stop().await;
        }
    }
}

/// Reads and changes the settings in the way of `app/preferences`. The futures need a `tokio` runtime. They fail only
/// for a refused value and while the program ends.
#[derive(Clone)]
pub struct Preferences(Arc<App>);

impl Preferences {
    /// With the names and values of `app/preferences`.
    pub async fn read(&self) -> Result<Map<String, Value>, ApiError> {
        match api::read_preferences(&self.0.context).await? {
            Value::Object(preferences) => Ok(preferences),
            _ => Ok(Map::new()),
        }
    }

    /// The whole program then follows the settings, also those that changed in the store before the call.
    pub async fn change(&self, changes: Map<String, Value>) -> Result<(), ApiError> {
        let outcome = api::change_preferences(&self.0.context, changes).await;
        self.follow().await;
        outcome
    }

    /// Returns the new key, which is empty if there is to be none.
    pub async fn renew_api_key(&self, is_wanted: bool) -> Result<String, ApiError> {
        let key = if is_wanted { generate_api_key() } else { String::new() };
        api::set_api_key(&self.0.context.config, key.clone()).await?;
        self.follow().await;
        Ok(key)
    }

    /// Before the saved torrents are back, the start is still to come and reads the settings itself.
    async fn follow(&self) {
        let config = &self.0.context.config;
        if config.core.view().is_restored && self.0.has_new_settings() {
            self.0.configure().await;
        }
    }

    pub fn web_status(&self) -> WebUiStatus {
        lock(&self.0.status).clone()
    }

    pub fn watched_folders(&self) -> &WatchedFolders {
        &self.0.context.config.watched_folders
    }

    /// Needs a `tokio` runtime. Does nothing while the settings turn mails off.
    pub fn send_test_email(&self) {
        self.0.context.config.services.mailer.send_test();
    }
}

struct App {
    context: api::Context,
    /// Empty only while there is no server.
    configuration: ArcSwapOption<Configuration>,
    state: Mutex<State>,
    /// One login at a time, or many at once would get around the limit of failures.
    login: tokio::sync::Mutex<()>,
    server: tokio::sync::Mutex<Option<Server>>,
    /// Of the settings when they were read last.
    seen_revision: AtomicU64,
    status: Mutex<WebUiStatus>,
    cache_id: String,
}

#[derive(Default)]
struct State {
    sessions: Sessions,
    failed_logins: FailedLogins,
    /// The hash of the temporary password. It is gone for good once the settings hold a password.
    temporary_password: TemporaryPassword,
}

#[derive(Clone, Default)]
enum TemporaryPassword {
    #[default]
    Unread,
    Hash(Vec<u8>),
    Replaced,
}

// Every change is complete before the lock is released, so a panic leaves nothing half done.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the settings ask for.
enum Plan {
    Disabled,
    Failed(&'static str),
    Serve {
        configuration: Box<Configuration>,
        tls: Option<TlsAcceptor>,
        address: String,
        port: u16,
        forwards_port: bool,
    },
}

impl App {
    fn log(&self) -> &Log {
        &self.context.config.log
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    /// Follows the settings: the rules for requests, the certificate and the address.
    async fn configure(self: &Arc<Self>) {
        let mut slot = self.server.lock().await;
        // Before the settings are read, so that a change in the meantime counts as new.
        self.seen_revision.store(self.context.config.settings.revision(), Ordering::Relaxed);
        let app = Arc::clone(self);
        let plan = match spawn_blocking(move || app.plan()).await {
            Ok(plan) => plan,
            // What was in force stays in force.
            Err(error) => return log_panic(self.log(), &error),
        };
        let forwarded = match &plan {
            Plan::Serve { port, forwards_port: true, .. } => Some(*port),
            _ => None,
        };
        // Without a session the program is ending.
        let _ = self.context.config.core.call(move |session| session.forward_port("webui", forwarded)).await;
        self.context.config.services.configure(matches!(plan, Plan::Serve { .. })).await;
        let status = match plan {
            Plan::Disabled => {
                self.end(&mut slot);
                WebUiStatus::Disabled
            }
            Plan::Failed(text) => {
                self.end(&mut slot);
                WebUiStatus::Failed(text.to_owned())
            }
            Plan::Serve { configuration, tls, address, port, .. } => {
                self.configuration.store(Some(Arc::from(configuration)));
                self.state().sessions.renew_all_cookies();
                let is_https = tls.is_some();
                let server = slot.get_or_insert_with(Server::new);
                match self.listen(server, tls, &address, port).await {
                    Ok(local) => WebUiStatus::Listening { url: url(is_https, local) },
                    Err(error) => {
                        let reason = describe_bind_error(&error);
                        WebUiStatus::Failed(format!("Unable to bind to IP: {address}, port: {port}. Reason: {reason}"))
                    }
                }
            }
        };
        if let WebUiStatus::Failed(text) = &status {
            self.log().add(LogKind::Critical, format!("WebUI: {text}"));
        }
        *lock(&self.status) = status;
    }

    fn has_new_settings(&self) -> bool {
        self.context.config.settings.revision() != self.seen_revision.load(Ordering::Relaxed)
    }

    fn end(&self, slot: &mut Option<Server>) {
        self.configuration.store(None);
        // The request that led here may run on this server, so nothing waits for its end.
        if let Some(server) = slot.take() {
            tokio::spawn(server.stop());
        }
    }

    async fn listen(
        self: &Arc<Self>,
        server: &mut Server,
        tls: Option<TlsAcceptor>,
        address: &str,
        port: u16,
    ) -> io::Result<SocketAddr> {
        let on = match address {
            "" | "*" => Some(ListenOn { address: None, port }),
            address => parse_address(address).map(|address| ListenOn { address: Some(address), port }),
        };
        server.leave_unless(on).await;
        server.set_tls(tls);
        let (local, is_new) = server.listen(on.ok_or(ErrorKind::InvalidInput)?, self)?;
        if is_new {
            self.log().add(LogKind::Normal, format!("WebUI: Now listening on IP: {address}, port: {port}"));
        }
        Ok(local)
    }

    /// Reads the settings and the files they name. It blocks.
    fn plan(&self) -> Plan {
        let store = &self.context.config.settings;
        let settings = WebSettings(store);
        if !settings.flag("Enabled", self.context.config.is_enabled_by_default) {
            return Plan::Disabled;
        }
        let password_hash = self.password_hash(settings.get("Password_PBKDF2", Vec::new()));
        if password_hash.is_empty() || settings.text("Username", "admin").is_empty() {
            return Plan::Failed("Credentials are not set");
        }
        let previous = self.configuration.load();
        let configuration = Configuration::load(store, password_hash, previous.as_deref(), &self.cache_id, self.log());
        Plan::Serve {
            tls: configuration.is_https.then(|| self.load_certificate(&settings)).flatten(),
            configuration: Box::new(configuration),
            address: settings.text("Address", "*").trim().to_owned(),
            port: settings.port(),
            forwards_port: settings.flag("UseUPnP", false),
        }
    }

    fn password_hash(&self, stored: Vec<u8>) -> Vec<u8> {
        if !stored.is_empty() {
            self.state().temporary_password = TemporaryPassword::Replaced;
            return stored;
        }
        let known = self.state().temporary_password.clone();
        match known {
            TemporaryPassword::Replaced => Vec::new(),
            TemporaryPassword::Hash(hash) => hash,
            TemporaryPassword::Unread => {
                let password = self.context.config.temporary_password.as_deref();
                let hash = password.map(hash_password).unwrap_or_default();
                self.state().temporary_password = TemporaryPassword::Hash(hash.clone());
                hash
            }
        }
    }

    fn load_certificate(&self, settings: &WebSettings) -> Option<TlsAcceptor> {
        match tls::load(&settings.path("HTTPS/CertificatePath"), &settings.path("HTTPS/KeyPath")) {
            Ok(tls) => {
                self.log().add(LogKind::Normal, "WebUI: HTTPS setup successful");
                Some(tls)
            }
            Err(error) => {
                self.log().add(LogKind::Critical, "WebUI: HTTPS setup failed, fallback to HTTP");
                eprintln!("WebUI: {error}");
                None
            }
        }
    }

    async fn respond(self: Arc<Self>, request: Request, environment: Environment) -> Response {
        let Some(configuration) = self.configuration.load_full() else {
            return Response::bare(StatusCode::SERVICE_UNAVAILABLE);
        };
        let mut headers = configuration.headers.clone();
        let exchange = Exchange { app: self, configuration, environment };
        match exchange.process(request, &mut headers).await {
            Ok(response) => response,
            Err(HttpError { status, text }) => {
                let text =
                    if text.is_empty() { status.canonical_reason().unwrap_or_default().to_owned() } else { text };
                headers.insert("content-type".to_owned(), TEXT.to_owned());
                Response::new(status, headers, text)
            }
        }
    }
}

impl Handler for App {
    async fn handle(self: Arc<Self>, request: Request, environment: Environment) -> Response {
        let respond = Arc::clone(&self).respond(request, environment);
        guard(self.log(), respond).await
    }
}

/// Runs the work in a task of its own, so that a panic ends there and a lost connection does not end the
/// work.
async fn guard(log: &Log, work: impl Future<Output = Response> + Send + 'static) -> Response {
    tokio::spawn(work).await.unwrap_or_else(|error| {
        log_panic(log, &error);
        let status = StatusCode::INTERNAL_SERVER_ERROR;
        let headers = Headers::from([("content-type".to_owned(), TEXT.to_owned())]);
        Response::new(status, headers, status.canonical_reason().unwrap_or_default())
    })
}

fn log_panic(log: &Log, error: &JoinError) {
    log.add(LogKind::Critical, format!("Web server error. {error}"));
}

fn url(is_https: bool, local: SocketAddr) -> String {
    let scheme = if is_https { "https" } else { "http" };
    let host = if local.ip().is_unspecified() { "localhost".to_owned() } else { local.ip().to_string() };
    format!("{scheme}://{host}:{}", local.port())
}

/// The client gets the text, or the name of the status.
#[derive(Debug)]
struct HttpError {
    status: StatusCode,
    text: String,
}

impl From<StatusCode> for HttpError {
    fn from(status: StatusCode) -> Self {
        Self { status, text: String::new() }
    }
}

impl From<ApiError> for HttpError {
    fn from(error: ApiError) -> Self {
        let status = match error {
            ApiError::BadParams(_) => StatusCode::BAD_REQUEST,
            ApiError::AccessDenied(_) => StatusCode::FORBIDDEN,
            ApiError::NotFound(_) => StatusCode::NOT_FOUND,
            ApiError::Conflict(_) => StatusCode::CONFLICT,
            ApiError::BadData(_) => StatusCode::UNSUPPORTED_MEDIA_TYPE,
        };
        Self { status, text: error.to_string() }
    }
}

type Result<T, E = HttpError> = std::result::Result<T, E>;

/// One request under the rules that were in force when it came in.
struct Exchange {
    app: Arc<App>,
    configuration: Arc<Configuration>,
    environment: Environment,
}

impl Exchange {
    /// `headers` go with every answer, also with an error.
    async fn process(&self, request: Request, headers: &mut Headers) -> Result<Response> {
        let (scheme, credentials) = parse_authorization(request.header("authorization"));
        let has_api_key = scheme.eq_ignore_ascii_case("bearer");
        // The start page has no side effects, so links from other sites may lead to it.
        let is_start_page = ["/", "/index.html"].contains(&request.path.as_str());
        let checks_origin = self.configuration.checks_origin && !has_api_key && !is_start_page;
        if (checks_origin && self.is_cross_site(&request))
            || (self.configuration.checks_host && !self.has_valid_host(&request))
        {
            return Err(StatusCode::UNAUTHORIZED.into());
        }

        let client = self.client(&request);
        let session = if has_api_key {
            self.api_key_session(credentials)
        } else {
            let session = self.cookie_session(&request, client, scheme, credentials).await?;
            if let Some(session) = &session {
                self.renew_cookie(session, &request, headers);
            }
            session
        };

        match request.path.strip_prefix("/api/v2/") {
            Some(endpoint) if has_api_key && endpoint.starts_with("auth/") => Err(StatusCode::FORBIDDEN.into()),
            Some(endpoint) => {
                let (scope, action) = parse_endpoint(endpoint).ok_or(StatusCode::NOT_FOUND)?;
                let (scope, action) = (scope.to_owned(), action.to_owned());
                self.answer_api(&scope, &action, request, session, client, headers).await
            }
            None if has_api_key => Err(StatusCode::NOT_FOUND.into()),
            None => self.answer_file(request.path, session.is_some(), headers).await,
        }
    }

    fn warn(&self, text: String) {
        self.app.log().add(LogKind::Warning, text);
    }

    fn is_cross_site(&self, request: &Request) -> bool {
        let forwarded_host =
            self.configuration.trusted_proxies.as_ref().and_then(|_| request.headers.get("x-forwarded-host"));
        let target = forwarded_host.map_or(request.header("host"), String::as_str);
        let source_ip = self.environment.client.ip();

        // Browsers set it themselves, so it says more than the others.
        let fetch_site = request.header("sec-fetch-site");
        if !fetch_site.is_empty() {
            let is_same = ["same-origin", "none"].iter().any(|site| fetch_site.eq_ignore_ascii_case(site));
            if !is_same {
                self.warn(format!(
                    "WebUI: Cross-site request blocked. Source IP: '{source_ip}'. Sec-Fetch-Site header: '{fetch_site}'. Target origin: '{target}'"
                ));
            }
            return !is_same;
        }
        // Clients of the API send neither.
        let sent = [("Origin", request.header("origin")), ("Referer", request.header("referer"))];
        let Some((name, value)) = sent.into_iter().find(|(_, value)| !value.is_empty()) else {
            return false;
        };
        let is_same = Authority::of_host_header(target) == Authority::of_url(value);
        if !is_same {
            self.warn(format!(
                "WebUI: {name} header & Target origin mismatch! Source IP: '{source_ip}'. {name} header: '{value}'. Target origin: '{target}'"
            ));
        }
        !is_same
    }

    fn has_valid_host(&self, request: &Request) -> bool {
        let Environment { local, client } = self.environment;
        let header = request.header("host");
        let Authority { host, port } = Authority::of_host_header(header);
        if port.is_some_and(|port| port != local.port()) {
            self.warn(format!(
                "WebUI: Invalid Host header, port mismatch. Request source IP: '{}'. Server port: '{}'. Received Host header: '{header}'",
                client.ip(),
                local.port()
            ));
            return false;
        }
        if parse_address(&host).is_some_and(|address| is_same(address, local.ip()))
            || self.configuration.domains.iter().any(|domain| domain.is_match(&host))
        {
            return true;
        }
        self.warn(format!(
            "WebUI: Invalid Host header. Request source IP: '{}'. Received Host header: '{header}'",
            client.ip()
        ));
        false
    }

    fn client(&self, request: &Request) -> IpAddr {
        let peer = self.environment.client.ip();
        let trusted = self.configuration.trusted_proxies.as_deref();
        trusted.map_or(peer, |trusted| forwarded_client(peer, request.header("x-forwarded-for"), trusted))
    }

    fn needs_login(&self, client: IpAddr) -> bool {
        let is_trusted_loopback = !self.configuration.needs_login_on_loopback && is_loopback(client);
        !is_trusted_loopback && !is_in_any(client, &self.configuration.trusted_subnets)
    }

    fn api_key_session(&self, key: &str) -> Option<CurrentSession> {
        let expected = self.configuration.api_key.as_ref()?;
        if !is_equal(key.as_bytes(), expected.as_bytes()) {
            return None;
        }
        let limits = self.configuration.sessions;
        let sessions = &mut self.app.state().sessions;
        let known = sessions.find(key, SessionKind::ApiKey, limits);
        Some(known.unwrap_or_else(|| sessions.insert(key.to_owned(), SessionKind::ApiKey, limits)))
    }

    async fn cookie_session(
        &self,
        request: &Request,
        client: IpAddr,
        scheme: &str,
        credentials: &str,
    ) -> Result<Option<CurrentSession>> {
        if let Some(id) = find_cookie(request.header("cookie"), &self.configuration.cookie_name) {
            let known = self.app.state().sessions.find(id, SessionKind::Cookie, self.configuration.sessions);
            if known.is_some() {
                return Ok(known);
            }
        }
        if self.needs_login(client) {
            if !scheme.eq_ignore_ascii_case("basic") {
                return Ok(None);
            }
            let decoded = decode_base64(credentials);
            let decoded = String::from_utf8_lossy(&decoded);
            let pair = decoded.split_once(':').filter(|(user, _)| !user.is_empty());
            let (user, password) = pair.ok_or(StatusCode::UNAUTHORIZED)?;
            self.log_in(client, user, password).await?;
        }
        Ok(Some(self.start_session()))
    }

    fn start_session(&self) -> CurrentSession {
        self.app.state().sessions.start(self.configuration.sessions)
    }

    /// Fails with a text only if the client is banned.
    async fn log_in(&self, client: IpAddr, user: &str, password: &str) -> Result<()> {
        let _one_at_a_time = self.app.login.lock().await;
        if self.app.state().failed_logins.is_banned(client) {
            self.warn(format!("WebAPI login failure. Reason: IP has been banned, IP: {client}, username: {user}"));
            let text = "Your IP address has been banned after too many failed authentication attempts.";
            return Err(HttpError { status: StatusCode::FORBIDDEN, text: text.to_owned() });
        }
        let is_user = is_equal(user.as_bytes(), self.configuration.user.as_bytes());
        let (configuration, password) = (Arc::clone(&self.configuration), password.to_owned());
        let verify = spawn_blocking(move || verify_password(&configuration.password_hash, &password));
        if verify.await.unwrap_or(false) && is_user {
            self.app.state().failed_logins.forget(client);
            self.app.log().add(LogKind::Normal, format!("WebAPI login success. IP: {client}"));
            return Ok(());
        }
        let attempts = {
            let failed_logins = &mut self.app.state().failed_logins;
            if let Some(limit) = self.configuration.max_failed_logins {
                failed_logins.add(client, limit, self.configuration.ban_duration);
            }
            failed_logins.count(client)
        };
        self.warn(format!(
            "WebAPI login failure. Reason: invalid credentials, attempt count: {attempts}, IP: {client}, username: {user}"
        ));
        Err(StatusCode::UNAUTHORIZED.into())
    }

    fn renew_cookie(&self, session: &CurrentSession, request: &Request, headers: &mut Headers) {
        let Some(valid_for) = self.app.state().sessions.renew_cookie(&session.id, self.configuration.sessions) else {
            return;
        };
        let is_secure = self.configuration.secure_cookie && self.is_trustworthy(request);
        let secure = if is_secure { "; secure" } else { "" };
        let same_site = match (self.configuration.checks_origin, is_secure) {
            (true, _) => "; SameSite=Lax",
            (false, true) => "; SameSite=None",
            (false, false) => "",
        };
        let (name, id, end) =
            (&self.configuration.cookie_name, &session.id, cookie_date(SystemTime::now() + valid_for));
        let cookie = format!("{name}={id}{secure}; HttpOnly{same_site}; expires={end}; path=/");
        headers.insert("set-cookie".to_owned(), cookie);
    }

    /// Whether the client reaches the WebUI over HTTPS.
    fn is_trustworthy(&self, request: &Request) -> bool {
        let is_forwarded = self.configuration.trusted_proxies.is_some();
        self.configuration.is_https
            || (is_forwarded && request.header("x-forwarded-proto").eq_ignore_ascii_case("https"))
    }

    async fn answer_api(
        &self,
        scope: &str,
        action: &str,
        request: Request,
        session: Option<CurrentSession>,
        client: IpAddr,
        headers: &mut Headers,
    ) -> Result<Response> {
        let is_login = (scope, action) == ("auth", "login");
        if session.is_none() && !is_login {
            return Err(StatusCode::FORBIDDEN.into());
        }
        let is_post = request.method == Method::Post;
        if !is_post && POST_ONLY.contains(&(scope, action)) {
            return Err(StatusCode::METHOD_NOT_ALLOWED.into());
        }
        let Some(session) = session else {
            let text = |name: &str| request.form.params.get(name).map_or("", String::as_str);
            let (user, password) = (text("username"), text("password"));
            self.log_in(client, user, password).await?;
            self.renew_cookie(&self.start_session(), &request, headers);
            return Ok(self.finish(Body::None.into(), headers));
        };
        if scope == "auth" {
            let answer = self.answer_auth(action, &session, headers)?;
            return Ok(self.finish(answer, headers));
        }
        let range = request.header("range").to_owned();
        let parameters = if is_post { request.form.into() } else { api::Request::from_query(request.query) };
        let answer = api::run(scope, action, &self.app.context, &session.state, &parameters).await;
        let answer = answer.ok_or(StatusCode::NOT_FOUND)??;
        if scope == "app" && APPLY_SETTINGS.contains(&action) && self.app.has_new_settings() {
            self.app.configure().await;
        }
        if let Body::File(path) = answer.body {
            let headers = headers.clone();
            let send = spawn_blocking(move || send_file(&path, &range, &headers));
            return Ok(send.await.map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?);
        }
        Ok(self.finish(answer, headers))
    }

    /// `login` has nothing to do here, because there is a session already.
    fn answer_auth(&self, action: &str, session: &CurrentSession, headers: &mut Headers) -> Result<api::Answer> {
        match action {
            "login" => Ok(Body::None.into()),
            "logout" => {
                self.app.state().sessions.end(&session.id);
                const DAY: Duration = Duration::from_secs(24 * 60 * 60);
                let (name, past) = (&self.configuration.cookie_name, cookie_date(SystemTime::now() - DAY));
                headers.insert("set-cookie".to_owned(), format!("{name}=; expires={past}; path=/"));
                Ok(Body::Text(String::new()).into())
            }
            _ => Err(ApiError::NotFound("Endpoint does not exist".to_owned()).into()),
        }
    }

    fn finish(&self, answer: api::Answer, headers: &mut Headers) -> Response {
        let mut headers = std::mem::take(headers);
        let (kind, bytes) = match answer.body {
            Body::None | Body::File(_) => return Response::new(StatusCode::NO_CONTENT, headers, ""),
            Body::Text(text) => (TEXT, text.into_bytes()),
            Body::Json(value) => ("application/json", json::to_bytes(value)),
            Body::Data { bytes, mime, file_name } => {
                if !file_name.is_empty() {
                    let disposition = format!("attachment; filename=\"{file_name}\"");
                    headers.insert("content-disposition".to_owned(), disposition);
                }
                (if mime.is_empty() { TEXT } else { mime }, bytes)
            }
        };
        headers.insert("content-type".to_owned(), kind.to_owned());
        let status = if answer.is_accepted { StatusCode::ACCEPTED } else { StatusCode::OK };
        Response::new(status, headers, bytes)
    }

    async fn answer_file(&self, path: String, has_session: bool, headers: &mut Headers) -> Result<Response> {
        let files = Arc::clone(&self.configuration.files);
        let file = spawn_blocking(move || files.get(&path, has_session));
        let failed = |text: String| HttpError { status: StatusCode::INTERNAL_SERVER_ERROR, text };
        match file.await.map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)? {
            Ok(WebFile { kind, bytes }) => {
                headers.insert("content-type".to_owned(), kind.to_owned());
                headers.insert("cache-control".to_owned(), caching(kind).to_owned());
                Ok(Response::new(StatusCode::OK, std::mem::take(headers), bytes))
            }
            Err(FileError::BadPath) => Err(StatusCode::BAD_REQUEST.into()),
            Err(FileError::NotFound) => Err(StatusCode::NOT_FOUND.into()),
            Err(FileError::Unreadable(text)) => {
                self.warn(format!("Web server error. {text}"));
                Err(failed(text))
            }
            Err(FileError::Unacceptable { text, is_index }) => {
                if is_index {
                    self.disable_alternative_ui().await;
                }
                Err(failed(text.to_owned()))
            }
        }
    }

    /// Without a start page nobody could turn it off in the WebUI.
    async fn disable_alternative_ui(&self) {
        let settings = Arc::clone(&self.app.context.config.settings);
        settings.set("WebUI/AlternativeUIEnabled", &false);
        // If this fails, the program saves the settings again soon.
        let _ = spawn_blocking(move || settings.save()).await;
        self.app.configure().await;
    }
}

/// `<scope>/<action>`, both of letters, digits and `_`.
fn parse_endpoint(endpoint: &str) -> Option<(&str, &str)> {
    let is_name = |name: &str| {
        name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    };
    endpoint.split_once('/').filter(|(scope, action)| is_name(scope) && is_name(action))
}

/// Scheme and credentials, both empty if one is missing.
fn parse_authorization(header: &str) -> (&str, &str) {
    let parts = header.split_once(char::is_whitespace).map(|(scheme, rest)| (scheme, rest.trim_start()));
    parts.filter(|(scheme, rest)| !scheme.is_empty() && !rest.is_empty()).unwrap_or_default()
}

/// The last of several cookies with one name counts.
fn find_cookie<'a>(header: &'a str, name: &str) -> Option<&'a str> {
    let mut cookies = header.split(';').filter_map(|cookie| cookie.split_once('='));
    let value = cookies.rfind(|(known, _)| known.trim() == name)?.1.trim();
    let value = value.strip_prefix('"').and_then(|value| value.strip_suffix('"')).unwrap_or(value);
    (!value.is_empty()).then_some(value)
}

/// Such as `Wed, 23-Dec-2026 18:00:00 GMT`.
fn cookie_date(time: SystemTime) -> String {
    let date = httpdate::fmt_http_date(time);
    let (weekday, rest) = date.split_once(' ').unwrap_or_default();
    format!("{weekday} {}", rest.replacen(' ', "-", 2))
}

/// As `QByteArray::fromBase64`, which skips what is not base64 and needs no padding.
fn decode_base64(text: &str) -> Vec<u8> {
    const LENIENT: GeneralPurposeConfig = GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true);
    let mut text: String = text.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/')).collect();
    // A single character at the end holds no whole byte.
    if text.len() % 4 == 1 {
        text.pop();
    }
    GeneralPurpose::new(&alphabet::STANDARD, LENIENT).decode(text).unwrap_or_default()
}

fn caching(kind: &str) -> &'static str {
    match kind {
        "text/css" | "text/javascript" => "private, max-age=43200",
        _ if kind.starts_with("image/") => "private, max-age=604800",
        _ => "no-store",
    }
}

#[cfg(test)]
mod tests {
    use mr_core::Log;

    use super::guard;

    #[test]
    fn base64_reads_as_in_qt() {
        for text in ["YWRtaW46cGFyaXR5", "YWRtaW46cGFyaXR5Lg==", "YWRtaW46cGFyaXR5Lg", "YWRt aW46cGFy*aXR5"] {
            assert!(super::decode_base64(text).starts_with(b"admin:parity"), "{text}");
        }
        assert_eq!(super::decode_base64("*"), b"");
    }

    #[tokio::test]
    async fn a_panic_becomes_an_answer_and_a_line_in_the_log() {
        let log = Log::default();
        let response = guard(&log, async { panic!("on purpose") }).await;
        assert_eq!(response.status, 500);
        let lines = log.since(None);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].text.contains("on purpose"), "{}", lines[0].text);
    }
}
