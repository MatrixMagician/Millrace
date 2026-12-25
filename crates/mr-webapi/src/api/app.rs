//! Ported from upstream's `appcontroller.cpp`.

mod address;
mod convert;
mod files;
mod network;
mod preferences;
#[cfg(test)]
mod tests;
mod watched;

use std::sync::Arc;
use std::time::Duration;

use mr_net::Cookie;
use serde_json::{Map, Value, json};
use tokio::task::spawn_blocking;

pub use self::address::normal_subnet;
use self::preferences::{API_KEY, Access};
use super::{Answer, ApiError, Context, Request, Result, parse, unknown_action};
use crate::WebConfig;
use crate::password::generate_api_key;

/// What does the work of zlib here. There is no zlib in the program.
const ZLIB: &str = "miniz_oxide";
/// So that the answer to `shutdown` arrives before the end.
const SHUTDOWN_DELAY: Duration = Duration::from_millis(100);

pub async fn run(action: &str, context: &Context, request: &Request) -> Result {
    let config = &context.config;
    match action {
        "webapiVersion" => Ok(config.upstream_api_version.to_owned().into()),
        "version" => Ok(format!("v{}", config.upstream_version).into()),
        "buildInfo" => Ok(build_info().into()),
        "processInfo" => Ok(json!({"launch_time": config.launch_time}).into()),
        "shutdown" => Ok(shut_down(config)),
        "preferences" => read_preferences(context).await.map(Answer::from),
        "setPreferences" => set_preferences(context, request).await,
        "defaultSavePath" => with_access(context, |access| preferences::save_path(access).into_string().into()).await,
        "sendTestEmail" => Ok(send_test_email(config)),
        "getDirectoryContent" => directory_content(request).await,
        "getFreeSpaceAtPath" => {
            request.require(&["path"])?;
            let path = request.text("path").to_owned();
            blocking(move || files::free_space(&path).to_string().into()).await
        }
        "cookies" => Ok(cookies(config).into()),
        "setCookies" => set_cookies(config, request),
        "rotateAPIKey" => {
            let key = generate_api_key();
            set_api_key(config, key.clone()).await?;
            Ok(json!({"apiKey": key}).into())
        }
        "deleteAPIKey" => set_api_key(config, String::new()).await.map(Answer::from),
        "networkInterfaceList" => blocking(|| interface_list().into()).await,
        "networkInterfaceAddressList" => {
            request.require(&["iface"])?;
            let name = request.text("iface").to_owned();
            blocking(move || interface_addresses(&name).into()).await
        }
        _ => unknown_action(),
    }
}

/// Runs what waits for the disk or the system.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    spawn_blocking(work).await.map_err(|error| ApiError::Conflict(error.to_string()))
}

async fn with_access<T: Send + 'static>(
    context: &Context,
    work: impl FnOnce(&Access) -> T + Send + 'static,
) -> Result<T> {
    let download_path = context.call(|session| session.default_paths().download.clone()).await?;
    let config = Arc::clone(&context.config);
    let work = move || {
        let WebConfig { settings, profile, watched_folders, .. } = &*config;
        work(&Access { store: settings, profile, watched_folders, download_path })
    };
    blocking(work).await
}

/// Text that is not a JSON object changes nothing.
async fn set_preferences(context: &Context, request: &Request) -> Result {
    request.require(&["json"])?;
    let changes = match parse::json(request.text("json")) {
        Ok(Value::Object(changes)) => changes,
        _ => Map::new(),
    };
    change_preferences(context, changes).await?;
    Ok(String::new().into())
}

pub async fn read_preferences(context: &Context) -> Result<Value> {
    with_access(context, preferences::read).await
}

/// Changes settings and makes the program follow them, also those that changed before the call.
pub async fn change_preferences(context: &Context, changes: Map<String, Value>) -> Result<()> {
    // Upstream looks at the port of the tracker only then.
    let has_tracker = changes.contains_key("enable_embedded_tracker");
    let outcome = with_access(context, move |access| preferences::write(access, &changes)).await?;
    // Settings in front of a refused one are changed all the same.
    let apply = move |session: &mut mr_core::Session| {
        session.apply_settings();
        if has_tracker {
            session.apply_embedded_tracker();
        }
    };
    context.call(apply).await?;
    context.config.rss.apply_settings();
    (context.config.apply_log_settings)();
    context.config.search.configure().await;
    outcome?;
    save(&context.config).await
}

/// The program saves again later if this fails, and logs why.
async fn save(config: &WebConfig) -> Result<()> {
    let settings = Arc::clone(&config.settings);
    blocking(move || drop(settings.save())).await
}

pub async fn set_api_key(config: &WebConfig, key: String) -> Result<()> {
    if key != config.settings.get(API_KEY, String::new()) {
        config.settings.set(API_KEY, &key);
    }
    save(config).await
}

/// Clients compare versions of Qt, so there is one.
fn build_info() -> Value {
    let versions = mr_engine::versions();
    let mut boost = versions.boost.replace('_', ".");
    if boost.matches('.').count() == 1 {
        boost += ".0";
    }
    json!({
        "qt": "6.6.0",
        "libtorrent": versions.libtorrent,
        "boost": boost,
        "openssl": versions.openssl,
        "zlib": ZLIB,
        "bitness": usize::BITS,
        "platform": std::env::consts::OS,
        "millrace": env!("CARGO_PKG_VERSION"),
    })
}

fn shut_down(config: &Arc<WebConfig>) -> Answer {
    let config = Arc::clone(config);
    tokio::spawn(async move {
        tokio::time::sleep(SHUTDOWN_DELAY).await;
        (config.shut_down)();
    });
    String::new().into()
}

fn send_test_email(config: &WebConfig) -> Answer {
    config.services.mailer.send_test();
    String::new().into()
}

async fn directory_content(request: &Request) -> Result {
    request.require(&["dirPath"])?;
    let path = request.text("dirPath").to_owned();
    let mode = request.params.get("mode").map_or("all", String::as_str).to_owned();
    let with_metadata = request.flag("withMetadata").unwrap_or(false);
    blocking(move || files::list(&path, &mode, with_metadata)).await?.map(Answer::from)
}

fn cookies(config: &WebConfig) -> Value {
    let describe = |cookie: Cookie| {
        json!({
            "name": cookie.name,
            "domain": cookie.domain,
            "path": cookie.path,
            "value": cookie.value,
            "expirationDate": cookie.expires.unwrap_or(-1),
        })
    };
    config.downloader.cookies().into_iter().map(describe).collect()
}

fn set_cookies(config: &WebConfig, request: &Request) -> Result {
    request.require(&["cookies"])?;
    let cookies = parse::json(request.text("cookies").trim()).map_err(|error| ApiError::BadParams(error.to_owned()))?;
    let Value::Array(cookies) = cookies else {
        return Err(ApiError::BadParams("cookies must be array".to_owned()));
    };
    let read = |cookie: &Value| {
        let fields = cookie.as_object()?;
        let text = |name: &str| fields.get(name).and_then(Value::as_str).unwrap_or_default().to_owned();
        Some(Cookie {
            name: text("name"),
            domain: text("domain"),
            path: text("path"),
            value: text("value"),
            // What is not a whole number reads as 0.
            expires: fields.get("expirationDate").map(|date| whole_number(date).unwrap_or(0)),
        })
    };
    let cookies: Option<Vec<_>> = cookies.iter().map(read).collect();
    config.downloader.set_cookies(cookies.ok_or(ApiError::BadParams(String::new()))?);
    Ok(String::new().into())
}

/// `2.0` is one as well.
fn whole_number(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| value.as_f64().filter(|number| number.fract() == 0.0).map(|number| number as i64))
}

/// The names of the network interfaces with their addresses.
pub fn interfaces() -> Vec<(String, Vec<String>)> {
    let addresses = |interface: &network::Interface| interface.addresses.iter().map(ToString::to_string).collect();
    network::interfaces().iter().map(|interface| (interface.name.clone(), addresses(interface))).collect()
}

fn interface_list() -> Value {
    let interfaces = network::interfaces();
    interfaces.into_iter().map(|interface| json!({"name": interface.name, "value": interface.name})).collect()
}

/// An empty name stands for all interfaces.
fn interface_addresses(name: &str) -> Value {
    let interfaces = network::interfaces().into_iter().filter(|interface| name.is_empty() || interface.name == name);
    interfaces.flat_map(|interface| interface.addresses).map(|address| address.to_string()).collect()
}
