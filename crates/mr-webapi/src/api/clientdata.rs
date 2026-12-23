//! Ported from upstream's `clientdatacontroller.cpp` and `clientdatastorage.cpp`.

use std::fs;
use std::io::{self, ErrorKind};

use mr_config::{Utf8Path, Utf8PathBuf, write_atomic};
use mr_core::{Log, LogKind};
use serde_json::{Map, Value};
use tokio::sync::{Mutex, MutexGuard};
use tokio::task::spawn_blocking;

use super::{ApiError, Context, Request, Result, parse, unknown_action};
use crate::json;

const MAX_SIZE: usize = 1024 * 1024;

/// Values that WebUI clients keep on the server, in `web_clientdata.json`.
#[derive(Default)]
pub struct ClientData {
    /// `None` until the first request reads the file.
    values: Mutex<Option<Map<String, Value>>>,
}

pub async fn run(action: &str, context: &Context, request: &Request) -> Result {
    match action {
        "load" => load(context, request).await,
        "store" => store(context, request).await,
        _ => unknown_action(),
    }
}

async fn load(context: &Context, request: &Request) -> Result {
    let keys = request.text("keys");
    let keys = if keys.is_empty() { None } else { Some(parse_keys(keys)?) };
    let mut guard = context.client_data.values.lock().await;
    let values = loaded(&mut guard, context).await;
    let Some(keys) = keys else { return Ok(Value::Object(values.clone()).into()) };
    let known = keys.into_iter().filter_map(|key| values.get(&key).cloned().map(|value| (key, value)));
    Ok(Value::Object(known.collect()).into())
}

fn parse_keys(text: &str) -> Result<Vec<String>> {
    let Value::Array(keys) = parse::json(text).map_err(bad_params)? else {
        return Err(bad_params("`keys` must be an array"));
    };
    let text = |key| match key {
        Value::String(key) => Ok(key),
        _ => Err(bad_params("Items of `keys` must be strings")),
    };
    keys.into_iter().map(text).collect()
}

async fn store(context: &Context, request: &Request) -> Result {
    request.require(&["data"])?;
    let Value::Object(changes) = parse::json(request.text("data")).map_err(bad_params)? else {
        return Err(bad_params("`data` must be an object"));
    };
    // Held until the file is written, so that the last change is also the last to reach the disk.
    let mut guard = context.client_data.values.lock().await;
    let values = loaded(&mut guard, context).await;
    let mut changed = values.clone();
    merge(&mut changed, changes);
    if changed == *values {
        return Ok(().into());
    }
    let bytes = json::to_bytes(Value::Object(changed.clone()));
    if bytes.len() > MAX_SIZE {
        let text = format!("Total web client data must not be larger than {MAX_SIZE} bytes");
        return Err(ApiError::Conflict(text));
    }
    let path = path(context);
    let written = spawn_blocking(move || write_atomic(&path, &bytes)).await.map_err(io::Error::from).flatten();
    let failed = |error| ApiError::Conflict(format!("Failed to save web client data. Error: \"{error}\""));
    written.map_err(failed)?;
    *values = changed;
    Ok(().into())
}

/// `null` removes a value.
fn merge(values: &mut Map<String, Value>, changes: Map<String, Value>) {
    for (key, value) in changes {
        if value.is_null() {
            values.remove(&key);
        } else {
            values.insert(key, value);
        }
    }
}

fn bad_params(text: &str) -> ApiError {
    ApiError::BadParams(text.to_owned())
}

fn path(context: &Context) -> Utf8PathBuf {
    context.config.profile.directories.data.join("web_clientdata.json")
}

async fn loaded<'a>(
    values: &'a mut MutexGuard<'_, Option<Map<String, Value>>>,
    context: &Context,
) -> &'a mut Map<String, Value> {
    if values.is_none() {
        let (path, log) = (path(context), context.config.log.clone());
        **values = Some(spawn_blocking(move || read(&path, &log)).await.unwrap_or_default());
    }
    values.get_or_insert_default()
}

/// A file that cannot be used counts as empty. The log says why.
fn read(path: &Utf8Path, log: &Log) -> Map<String, Value> {
    let warn = |text: String| {
        log.add(LogKind::Warning, text);
        Map::new()
    };
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => return Map::new(),
        Err(error) => {
            let reason = format!("File open error. File: \"{path}\". Error: \"{error}\"");
            return warn(format!("Failed to load web client data. {reason}"));
        }
    };
    let size = bytes.len();
    if size > MAX_SIZE {
        let reason = format!("File size exceeds limit. File: \"{path}\". File size: {size}. Size limit: {MAX_SIZE}");
        return warn(format!("Failed to load web client data. {reason}"));
    }
    match parse::json(&String::from_utf8_lossy(&bytes)) {
        Ok(Value::Object(values)) => values,
        Ok(_) => warn(format!("Failed to load web client data. File: \"{path}\". Error: \"Invalid data format\"")),
        Err(error) => warn(format!("Failed to parse web client data. File: \"{path}\". Error: \"{error}\"")),
    }
}
