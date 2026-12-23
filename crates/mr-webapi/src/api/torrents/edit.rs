//! Changes to torrents.

use std::fs;

use mr_config::{Utf8Path, Utf8PathBuf, clean_path};
use mr_core::{
    LogKind, OperatingMode, QueueStep, RenameError, Session, ShareLimitAction, ShareLimits, ShareLimitsMode, TorrentId,
    TorrentView,
};
use nix::unistd::{AccessFlags, access};
use tokio::task::spawn_blocking;

use super::{ApiError, bad_params, change_each, change_one, conflict, done, query, sources, ssl};
use crate::api::{Context, Request, Result, parse, unknown_action};

pub async fn run(action: &str, context: &Context, request: &Request) -> Result {
    let flag = |name| request.flag(name).unwrap_or(false);
    match action {
        "start" => simple(context, request, &["hashes"], |s, id| s.start(id, OperatingMode::AutoManaged)).await,
        "stop" => simple(context, request, &["hashes"], Session::stop).await,
        "recheck" => simple(context, request, &["hashes"], Session::recheck).await,
        "toggleSequentialDownload" => simple(context, request, &["hashes"], Session::toggle_sequential_download).await,
        "toggleFirstLastPiecePrio" => {
            simple(context, request, &["hashes"], Session::toggle_first_last_piece_priority).await
        }
        "setForceStart" => {
            let mode = if flag("value") { OperatingMode::Forced } else { OperatingMode::AutoManaged };
            simple(context, request, &["hashes", "value"], move |s, id| s.start(id, mode)).await
        }
        "setSuperSeeding" => {
            let enabled = flag("value");
            simple(context, request, &["hashes", "value"], move |s, id| s.set_super_seeding(id, enabled)).await
        }
        "setAutoManagement" => {
            let enabled = flag("enable");
            simple(context, request, &["hashes", "enable"], move |s, id| s.set_auto_tmm(id, enabled)).await
        }
        "delete" => {
            let delete_files = flag("deleteFiles");
            simple(context, request, &["hashes", "deleteFiles"], move |s, id| s.remove(id, delete_files)).await
        }
        "setUploadLimit" => {
            let limit = parse_limit(request);
            simple(context, request, &["hashes", "limit"], move |s, id| s.set_torrent_limits(id, None, limit)).await
        }
        "setDownloadLimit" => {
            let limit = parse_limit(request);
            simple(context, request, &["hashes", "limit"], move |s, id| s.set_torrent_limits(id, limit, None)).await
        }
        "setShareLimits" => set_share_limits(context, request).await,
        "topPrio" => move_in_queue(context, request, QueueStep::Top).await,
        "bottomPrio" => move_in_queue(context, request, QueueStep::Bottom).await,
        "increasePrio" => move_in_queue(context, request, QueueStep::Up).await,
        "decreasePrio" => move_in_queue(context, request, QueueStep::Down).await,
        "rename" => rename(context, request).await,
        "setComment" => set_comment(context, request).await,
        "setLocation" => set_location(context, request).await,
        "setSavePath" => set_save_path(context, request).await,
        "setDownloadPath" => set_download_path(context, request).await,
        "filePrio" => set_file_priorities(context, request).await,
        "renameFile" => rename_content(context, request, "File", Session::rename_file).await,
        "renameFolder" => rename_content(context, request, "Folder", Session::rename_folder).await,
        "addTrackers" => sources::add_trackers(context, request).await,
        "editTracker" => sources::edit_tracker(context, request).await,
        "removeTrackers" => sources::remove_trackers(context, request).await,
        "reannounce" => sources::reannounce(context, request).await,
        "addWebSeeds" => sources::add_web_seeds(context, request).await,
        "editWebSeed" => sources::edit_web_seed(context, request).await,
        "removeWebSeeds" => sources::remove_web_seeds(context, request).await,
        "addPeers" => sources::add_peers(context, request).await,
        "setSSLParameters" => set_ssl_parameters(context, request).await,
        _ => unknown_action(),
    }
}

/// Changes the torrents in the parameter `hashes`. What the command returns is of no interest.
async fn simple<T: Send + 'static>(
    context: &Context,
    request: &Request,
    required: &[&str],
    change: impl Fn(&mut Session, TorrentId) -> T + Send + 'static,
) -> Result {
    request.require(required)?;
    change_each(context, request.text("hashes"), move |session, torrent| change(session, torrent.id)).await?;
    done()
}

/// Upstream cuts off what does not fit too.
fn parse_limit(request: &Request) -> Option<i32> {
    Some(parse::long(request.text("limit")).unwrap_or(0) as i32)
}

async fn set_share_limits(context: &Context, request: &Request) -> Result {
    let limits = ShareLimits {
        ratio: parse::double(request.text("ratioLimit")).unwrap_or(0.0),
        seeding_minutes: parse::int(request.text("seedingTimeLimit")).unwrap_or(0),
        inactive_seeding_minutes: parse::int(request.text("inactiveSeedingTimeLimit")).unwrap_or(0),
        mode: ShareLimitsMode::parse(request.text("shareLimitsMode")).unwrap_or_default(),
        action: ShareLimitAction::parse(request.text("shareLimitAction")).unwrap_or_default(),
    };
    let required =
        ["hashes", "ratioLimit", "seedingTimeLimit", "inactiveSeedingTimeLimit", "shareLimitAction", "shareLimitsMode"];
    simple(context, request, &required, move |session, id| session.set_share_limits(id, limits)).await
}

async fn move_in_queue(context: &Context, request: &Request, step: QueueStep) -> Result {
    request.require(&["hashes"])?;
    if !context.config.settings.get("BitTorrent/Session/QueueingSystemEnabled", false) {
        return Err(conflict("Torrent queueing must be enabled"));
    }
    // Unlike elsewhere, `all` names no torrent here.
    let ids: Vec<TorrentId> = request.text("hashes").split('|').filter_map(|id| id.parse().ok()).collect();
    context.call(move |session| session.move_in_queue(&ids, step)).await?;
    done()
}

async fn rename(context: &Context, request: &Request) -> Result {
    request.require(&["hash", "name"])?;
    let name = request.text("name").trim();
    if name.is_empty() {
        return Err(conflict("Incorrect torrent name"));
    }
    let name = name.replace("\r\n", " ").replace(['\r', '\n'], " ");
    change_one(context, request.text("hash"), move |session, torrent| Ok(session.rename(torrent.id, &name))).await?;
    done()
}

async fn set_comment(context: &Context, request: &Request) -> Result {
    let comment = request.text("comment").trim().to_owned();
    simple(context, request, &["hashes", "comment"], move |session, id| session.set_comment(id, &comment)).await?;
    Ok(().into())
}

enum Folder {
    Usable,
    Missing,
    ReadOnly,
}

/// Creates the folder if it does not exist.
async fn prepare(path: &Utf8PathBuf) -> Folder {
    let path = path.clone();
    let prepare = move || match fs::create_dir_all(&path) {
        Err(_) => Folder::Missing,
        Ok(()) if access(path.as_std_path(), AccessFlags::W_OK).is_err() => Folder::ReadOnly,
        Ok(()) => Folder::Usable,
    };
    spawn_blocking(prepare).await.unwrap_or(Folder::Missing)
}

async fn require_usable(path: &Utf8PathBuf) -> Result<()> {
    match prepare(path).await {
        Folder::Usable => Ok(()),
        Folder::Missing => Err(conflict("Cannot create target directory")),
        Folder::ReadOnly => Err(ApiError::AccessDenied("Cannot write to directory".to_owned())),
    }
}

async fn set_location(context: &Context, request: &Request) -> Result {
    request.require(&["hashes", "location"])?;
    let path = clean_path(request.text("location").trim());
    if path.as_str().is_empty() {
        return Err(bad_params("Save path cannot be empty"));
    }
    if let Folder::Missing = prepare(&path).await {
        return Err(conflict("Cannot make save path"));
    }
    let log = context.config.log.clone();
    let change = move |session: &mut Session, torrent: &TorrentView| {
        let (name, from) = (&torrent.name, &torrent.save_path);
        log.add(LogKind::Normal, format!("WebUI Set location: moving \"{name}\", from \"{from}\" to \"{path}\""));
        session.set_auto_tmm(torrent.id, false);
        session.set_save_path(torrent.id, &path);
    };
    change_each(context, request.text("hashes"), change).await?;
    done()
}

async fn set_save_path(context: &Context, request: &Request) -> Result {
    request.require(&["id", "path"])?;
    let path = clean_path(request.text("path"));
    if path.as_str().is_empty() {
        return Err(bad_params("Save path cannot be empty"));
    }
    require_usable(&path).await?;
    // The session leaves torrents alone whose paths follow their category.
    change_each(context, request.text("id"), move |session, torrent| session.set_save_path(torrent.id, &path)).await?;
    done()
}

async fn set_download_path(context: &Context, request: &Request) -> Result {
    request.require(&["id", "path"])?;
    let path = clean_path(request.text("path"));
    if !path.as_str().is_empty() {
        require_usable(&path).await?;
    }
    let change = move |session: &mut Session, torrent: &TorrentView| session.set_download_path(torrent.id, &path);
    change_each(context, request.text("id"), change).await?;
    done()
}

/// Upstream also lets -1 pass, which stands for a folder with different priorities. libtorrent reads
/// it as the highest one.
pub fn parse_priority(text: &str) -> Result<u8> {
    match parse::int(text).ok_or_else(|| bad_params("Priority must be an integer"))? {
        -1 => Ok(7),
        priority @ (0 | 1 | 6 | 7) => Ok(priority as u8),
        _ => Err(bad_params("Priority is not valid")),
    }
}

async fn set_file_priorities(context: &Context, request: &Request) -> Result {
    request.require(&["hash", "id", "priority"])?;
    let priority = parse_priority(request.text("priority"))?;
    let files = request.text("id").to_owned();
    let change = move |session: &mut Session, torrent: &TorrentView| {
        if let Some(priorities) = changed_priorities(torrent, &files, priority)? {
            session.prioritize_files(torrent.id, &priorities);
        }
        Ok(())
    };
    change_one(context, request.text("hash"), change).await?;
    done()
}

/// `None` if nothing changes.
fn changed_priorities(torrent: &TorrentView, files: &str, priority: u8) -> Result<Option<Vec<u8>>> {
    if torrent.metadata.is_none() {
        return Err(conflict("Torrent's metadata has not yet downloaded"));
    }
    let before: Vec<u8> = torrent.files.iter().map(|file| file.priority).collect();
    let mut priorities = before.clone();
    for file in files.split('|') {
        let index = parse::int(file).ok_or_else(|| bad_params("File IDs must be integers"))?;
        let file = usize::try_from(index).ok().and_then(|index| priorities.get_mut(index));
        *file.ok_or_else(|| conflict("File ID is not valid"))? = priority;
    }
    Ok((priorities != before).then_some(priorities))
}

type Rename = fn(&mut Session, TorrentId, &Utf8Path, &Utf8Path) -> Result<(), RenameError>;

/// `kind` begins the text of an error.
async fn rename_content(context: &Context, request: &Request, kind: &str, rename: Rename) -> Result {
    request.require(&["hash", "oldPath", "newPath"])?;
    let new = request.text("newPath");
    if !is_valid_file_name(new.rsplit('/').next().unwrap_or_default()) {
        return Err(ApiError::Conflict(format!("{kind} name has invalid characters")));
    }
    let (old, new) = (clean_path(request.text("oldPath")), clean_path(new));
    let change = move |session: &mut Session, torrent: &TorrentView| {
        rename(session, torrent.id, &old, &new).map_err(|error| ApiError::Conflict(error.to_string()))
    };
    change_one(context, request.text("hash"), change).await?;
    done()
}

/// Ported from `Utils::Fs::isValidFileName`.
fn is_valid_file_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && name.len() <= 255 && !name.contains(query::is_reserved)
}

async fn set_ssl_parameters(context: &Context, request: &Request) -> Result {
    request.require(&["hash", "ssl_certificate", "ssl_private_key", "ssl_dh_params"])?;
    let parameters = ssl::from_request(request);
    let change = move |session: &mut Session, torrent: &TorrentView| {
        if !ssl::is_complete(&parameters) {
            return Err(ApiError::BadData(String::new()));
        }
        session.set_ssl_parameters(torrent.id, parameters);
        Ok(())
    };
    change_one(context, request.text("hash"), change).await?;
    done()
}

#[cfg(test)]
mod tests {
    use super::{changed_priorities, is_valid_file_name, parse_priority};
    use crate::api::ApiError;
    use crate::api::torrents::testing::torrent;

    fn bad_params<T>(text: &str) -> Result<T, ApiError> {
        Err(ApiError::BadParams(text.to_owned()))
    }

    fn conflict<T>(text: &str) -> Result<T, ApiError> {
        Err(ApiError::Conflict(text.to_owned()))
    }

    #[test]
    fn priorities_of_files() {
        let mut torrent = torrent("a");
        assert_eq!(parse_priority(" 6"), Ok(6));
        assert_eq!(parse_priority("5"), bad_params("Priority is not valid"));
        assert_eq!(parse_priority(""), bad_params("Priority must be an integer"));
        assert_eq!(changed_priorities(&torrent, "0|3", 7), Ok(Some(vec![7, 1, 1, 7, 1])));
        assert_eq!(changed_priorities(&torrent, "0|3", 1), Ok(None));
        assert_eq!(changed_priorities(&torrent, "", 7), bad_params("File IDs must be integers"));
        assert_eq!(changed_priorities(&torrent, "0|5", 7), conflict("File ID is not valid"));
        assert_eq!(changed_priorities(&torrent, "-1", 7), conflict("File ID is not valid"));
        torrent.metadata = None;
        assert_eq!(changed_priorities(&torrent, "0", 7), conflict("Torrent's metadata has not yet downloaded"));
    }

    #[test]
    fn names_of_files() {
        assert!(is_valid_file_name("a b.txt") && is_valid_file_name("\\") && is_valid_file_name(&"x".repeat(255)));
        for name in ["", ".", "..", "a\u{1}", "\u{7f}", &"é".repeat(128)] {
            assert!(!is_valid_file_name(name), "{name:?}");
        }
    }
}
