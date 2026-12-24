//! Ported from upstream's `torrentcreatorcontroller.cpp`.

use std::fs::File;
use std::io::Read;

use mr_config::{Utf8Path, Utf8PathBuf, clean_path};
use mr_core::{CreatorParams, CreatorTask};
use mr_engine::TorrentFormat;
use mr_http::describe;
use percent_encoding::percent_decode;
use serde_json::{Map, Value, json};
use tokio::task::spawn_blocking;

use super::{Answer, ApiError, Body, Context, Request, Result, parse, unknown_action};

pub async fn run(action: &str, context: &Context, request: &Request) -> Result {
    match action {
        "addTask" => add_task(context, request),
        "status" => status(context, request),
        "torrentFile" => torrent_file(context, request).await,
        "deleteTask" => delete_task(context, request),
        _ => unknown_action(),
    }
}

fn add_task(context: &Context, request: &Request) -> Result {
    request.require(&["sourcePath"])?;
    let params = CreatorParams {
        source: path(request.text("sourcePath")),
        torrent_file: path(request.text("torrentFilePath")),
        format: match request.text("format").to_lowercase().as_str() {
            "v1" => TorrentFormat::V1,
            "v2" => TorrentFormat::V2,
            _ => TorrentFormat::Hybrid,
        },
        piece_size: parse::int(request.text("pieceSize")).unwrap_or(0),
        is_private: request.flag("private").unwrap_or(false),
        ignore_dotfiles: request.flag("ignoreDotfiles").unwrap_or(true),
        comment: request.text("comment").to_owned(),
        source_tag: request.text("source").to_owned(),
        trackers: urls(request.text("trackers")),
        url_seeds: urls(request.text("urlSeeds")),
    };
    let start_seeding = request.flag("startSeeding").unwrap_or(params.torrent_file.as_str().is_empty());
    let id = context.creator.create(params, start_seeding);
    let id = id.ok_or_else(|| ApiError::Conflict("Too many active tasks".to_owned()))?;
    Ok(json!({"taskID": id}).into())
}

/// `Path`, which keeps a text without a slash as it is.
fn path(text: &str) -> Utf8PathBuf {
    if text.contains('/') { clean_path(text) } else { text.into() }
}

/// Empty ones stay, because they separate the tiers of trackers.
fn urls(text: &str) -> Vec<String> {
    let decode = |url: &str| percent_decode(&parse::to_latin1(url)).decode_utf8_lossy().into_owned();
    text.split('|').map(decode).collect()
}

fn not_found() -> ApiError {
    ApiError::NotFound(String::new())
}

fn status(context: &Context, request: &Request) -> Result {
    let tasks = match request.text("taskID") {
        "" => context.creator.tasks(),
        id => vec![context.creator.task(id).ok_or_else(not_found)?],
    };
    Ok(Value::from_iter(tasks.iter().map(describe_task)).into())
}

fn describe_task(task: &CreatorTask) -> Value {
    let params = &task.params;
    let status = match (&task.outcome, task.started) {
        (Some(Err(_)), _) => "Failed",
        (Some(Ok(_)), _) => "Finished",
        (None, Some(_)) => "Running",
        (None, None) => "Queued",
    };
    let format = match params.format {
        TorrentFormat::V1 => "v1",
        TorrentFormat::V2 => "v2",
        _ => "hybrid",
    };
    let mut fields = Map::new();
    let mut set = |name: &str, value: Value| drop(fields.insert(name.to_owned(), value));
    set("taskID", task.id.as_str().into());
    set("sourcePath", params.source.as_str().into());
    set("pieceSize", params.piece_size.into());
    set("ignoreDotfiles", params.ignore_dotfiles.into());
    set("private", params.is_private.into());
    set("timeAdded", task.added.into());
    set("format", format.into());
    set("status", status.into());
    // A list from a parameter has at least one item.
    set("trackers", params.trackers.clone().into());
    set("urlSeeds", params.url_seeds.clone().into());
    let texts = [
        ("comment", &*params.comment),
        ("torrentFilePath", params.torrent_file.as_str()),
        ("source", &*params.source_tag),
    ];
    for (name, text) in texts.into_iter().filter(|(_, text)| !text.is_empty()) {
        set(name, text.into());
    }
    for (name, time) in [("timeStarted", task.started), ("timeFinished", task.finished)] {
        if let Some(time) = time {
            set(name, time.into());
        }
    }
    match &task.outcome {
        Some(Ok(created)) => set("pieceSize", created.piece_size.into()),
        Some(Err(reason)) => set("errorMessage", reason.as_str().into()),
        None if task.started.is_some() => set("progress", task.percent.into()),
        None => {}
    }
    fields.into()
}

async fn torrent_file(context: &Context, request: &Request) -> Result {
    request.require(&["taskID"])?;
    let id = request.text("taskID");
    let task = context.creator.task(id).ok_or_else(not_found)?;
    let conflict = |text: &str| ApiError::Conflict(text.to_owned());
    let created = task.outcome.ok_or_else(|| conflict("Torrent creation is still unfinished."))?;
    let created = created.map_err(|_| conflict("Torrent creation failed."))?;
    let limit: i64 = context.config.settings.get("BitTorrent/TorrentFileSizeLimit", 100 * 1024 * 1024);
    // The task may be deleted in the meantime, and its file with it.
    let read = spawn_blocking(move || read(&created.path, limit)).await;
    let bytes = read.map_err(|error| ApiError::Conflict(error.to_string()))?.map_err(ApiError::Conflict)?;
    let name = task.params.source.as_str().rsplit('/').next().filter(|name| !name.is_empty()).unwrap_or(id);
    let body = Body::Data { bytes, mime: "application/x-bittorrent", file_name: format!("{name}.torrent") };
    Ok(body.into())
}

/// `Utils::IO::readFile`. A negative limit is none.
pub fn read(path: &Utf8Path, limit: i64) -> Result<Vec<u8>, String> {
    let cannot = |what: &str, error| format!("File {what} error. File: \"{path}\". Error: \"{}\"", describe(&error));
    if path.as_str().is_empty() {
        // Qt's words.
        return Err("File open error. File: \"\". Error: \"No file name specified\"".to_owned());
    }
    let mut file = File::open(path).map_err(|error| cannot("open", error))?;
    let size = file.metadata().map_err(|error| cannot("open", error))?.len();
    if u64::try_from(limit).is_ok_and(|limit| size > limit) {
        return Err(format!("File size exceeds limit. File: \"{path}\". File size: {size}. Size limit: {limit}"));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(|error| cannot("read", error))?;
    Ok(bytes)
}

fn delete_task(context: &Context, request: &Request) -> Result {
    request.require(&["taskID"])?;
    if !context.creator.delete(request.text("taskID")) {
        return Err(not_found());
    }
    Ok(Answer::from(String::new()))
}
