//! Ported from upstream's `torrentscontroller.cpp`.

mod add;
mod address;
mod edit;
mod info;
mod labels;
#[cfg(test)]
mod live;
mod metadata;
mod query;
mod sources;
mod ssl;
#[cfg(test)]
mod testing;
mod url;

use std::sync::Arc;

use mr_core::{Session, SessionView, TorrentView};

use super::{ApiError, Context, Request, Result, SessionState};

pub use address::PeerAddress;
pub use metadata::MetadataCache;

pub async fn run(action: &str, context: &Context, session: &SessionState, request: &Request) -> Result {
    match action {
        "count" => Ok(context.config.core.view().torrents.len().to_string().into()),
        "info" => info::info(context, request).await,
        "properties" => query::properties(context, request),
        "trackers" => query::trackers(context, request).await,
        "webseeds" => query::web_seeds(context, request),
        "files" => query::files(context, request).await,
        "pieceHashes" => query::piece_hashes(context, request).await,
        "pieceStates" => query::piece_states(context, request).await,
        "pieceAvailability" => query::piece_availability(context, request).await,
        "uploadLimit" => query::limits(context, request, |torrent| torrent.upload_limit),
        "downloadLimit" => query::limits(context, request, |torrent| torrent.download_limit),
        "export" => query::export(context, request).await,
        "downloadFile" => query::download_file(context, request),
        "SSLParameters" => query::ssl_parameters(context, request).await,

        "add" => add::add(context, session, request).await,
        "fetchMetadata" => metadata::fetch(context, session, request).await,
        "parseMetadata" => metadata::parse(context, session, request).await,
        "saveMetadata" => metadata::save(session, request),

        "categories" => Ok(labels::categories(&context.config.core.view().categories).into()),
        "createCategory" => labels::create_category(context, request).await,
        "editCategory" => labels::edit_category(context, request).await,
        "removeCategories" => labels::remove_categories(context, request).await,
        "setCategory" => labels::set_category(context, request).await,
        "tags" => Ok(labels::tags(&context.config.core.view().tags).into()),
        "createTags" => labels::create_tags(context, request).await,
        "deleteTags" => labels::delete_tags(context, request).await,
        "addTags" => labels::add_tags(context, request).await,
        "setTags" => labels::set_tags(context, request).await,
        "removeTags" => labels::remove_tags(context, request).await,

        _ => edit::run(action, context, request).await,
    }
}

/// The error of upstream without a text.
fn not_found() -> ApiError {
    ApiError::NotFound(String::new())
}

fn bad_params(text: &str) -> ApiError {
    ApiError::BadParams(text.to_owned())
}

fn conflict(text: &str) -> ApiError {
    ApiError::Conflict(text.to_owned())
}

/// 200 without a body. `Ok(().into())` is 204, for actions in which upstream sets no result.
fn done() -> Result {
    Ok(String::new().into())
}

/// The parts between separators, without empty ones.
fn split(text: &str, separator: char) -> impl Iterator<Item = &str> {
    text.split(separator).filter(|part| !part.is_empty())
}

/// The torrent that the parameter `hash` names.
fn requested(context: &Context, request: &Request) -> Result<Arc<TorrentView>> {
    request.require(&["hash"])?;
    find(&context.config.core.view(), request.text("hash")).ok_or_else(not_found)
}

fn find(view: &SessionView, id: &str) -> Option<Arc<TorrentView>> {
    view.torrents.get(&id.parse().ok()?).cloned()
}

/// `ids` are separated by `|`, or `all`. Unknown ones are skipped.
fn select(view: &SessionView, ids: &str) -> Vec<Arc<TorrentView>> {
    if ids == "all" {
        return view.torrents.values().cloned().collect();
    }
    ids.split('|').filter_map(|id| find(view, id)).collect()
}

/// Changes one torrent. `change` sees it as it is when its turn comes, so that no other request can
/// come in between.
async fn change_one<T: Send + 'static>(
    context: &Context,
    id: &str,
    change: impl FnOnce(&mut Session, &TorrentView) -> Result<T> + Send + 'static,
) -> Result<T> {
    let (core, id) = (context.config.core.clone(), id.to_owned());
    let command = move |session: &mut Session| {
        let torrent = find(&core.view(), &id).ok_or_else(not_found)?;
        change(session, &torrent)
    };
    context.call(command).await?
}

/// Changes several torrents in one step.
async fn change_each<T: Send + 'static>(
    context: &Context,
    ids: &str,
    mut change: impl FnMut(&mut Session, &TorrentView) -> T + Send + 'static,
) -> Result<Vec<T>> {
    let (core, ids) = (context.config.core.clone(), ids.to_owned());
    let command = move |session: &mut Session| {
        select(&core.view(), &ids).iter().map(|torrent| change(session, torrent)).collect()
    };
    context.call(command).await
}
