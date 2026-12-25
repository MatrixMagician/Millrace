//! `torrents/add`

use mr_config::clean_path;
use mr_core::{
    AddOptions, AddOutcome, ContentLayout, Session, ShareLimitAction, ShareLimits, ShareLimitsMode, StopCondition,
    TorrentId,
};
use mr_engine::AddParams;
use serde_json::{Value, json};

use super::edit::parse_priority;
use super::metadata::{MetadataCache, is_plugin};
use super::{ApiError, bad_params, labels, split, ssl};
use crate::api::search::add_through_plugin;
use crate::api::{Answer, Context, Request, Result, SessionState, parse};

pub async fn add(context: &Context, session: &SessionState, request: &Request) -> Result {
    let urls: Vec<&str> = split(request.text("urls"), '\n').collect();
    let priorities = file_priorities(request, urls.len())?;
    let downloader = request.text("downloader");
    if !downloader.is_empty() && !is_plugin(context, downloader).await {
        return Err(bad_params("`downloader` must be a valid search plugin"));
    }
    let options = add_options(request);
    let mut results = Results::default();
    for url in urls.into_iter().map(str::trim).filter(|url| !url.is_empty()) {
        add_url(context, session, url, downloader, &options, &priorities, &mut results).await?;
    }
    let limits = context.config.core.load_limits();
    for (name, data) in &request.files {
        let invalid = |_| ApiError::BadData(format!("Error: '{name}' is not a valid torrent file."));
        let params = AddParams::from_torrent(data, limits).map_err(invalid)?;
        let id = TorrentId::new(&params.info().info_hashes);
        results.count(id, add_params(context, params, options.clone()).await?);
    }
    results.answer()
}

async fn add_params(context: &Context, params: AddParams, options: AddOptions) -> Result<bool> {
    context.call(move |session| session.add_torrent(params, &options).is_ok()).await
}

/// `priorities` need metadata, which only the cache can have.
async fn add_url(
    context: &Context,
    session: &SessionState,
    url: &str,
    downloader: &str,
    options: &AddOptions,
    priorities: &[u8],
    results: &mut Results,
) -> Result<()> {
    let (id, cached) = {
        let cache = MetadataCache::lock(session);
        let id = cache.hashes(url).map(|hashes| TorrentId::new(&hashes));
        (id, id.and_then(|id| cache.complete(id).map(|params| (id, params))))
    };
    if let Some((id, params)) = cached {
        let files = params.metadata().and_then(|metadata| metadata.describe().ok());
        let count = files.map_or(0, |metadata| metadata.files.iter().filter(|file| !file.is_pad).count());
        if !priorities.is_empty() && priorities.len() != count {
            return Err(bad_params("Length of filePriorities must equal number of files in torrent"));
        }
        let options = AddOptions { file_priorities: priorities.to_vec(), ..options.clone() };
        let link = url.to_owned();
        let add = move |session: &mut Session| session.add_fetched(params, &link, &options).is_ok();
        results.count(id, context.call(add).await?);
    } else {
        if !priorities.is_empty() {
            let text = "`filePriorities` may only be specified when metadata has already been fetched";
            return Err(bad_params(text));
        }
        if !downloader.is_empty() && id.is_none() {
            add_through_plugin(context, downloader, url, options.clone());
            results.pending += 1;
            MetadataCache::lock(session).forget(url, id);
            return Ok(());
        }
        match (context.config.core.add_source(url, options).await, id) {
            (AddOutcome::Refused | AddOutcome::Duplicate, _) => results.failed += 1,
            (_, Some(id)) => results.added.push(id),
            // Upstream counts every source as pending whose hash it cannot tell from its text.
            (_, None) => results.pending += 1,
        }
    }
    MetadataCache::lock(session).forget(url, id);
    Ok(())
}

#[derive(Default)]
struct Results {
    added: Vec<TorrentId>,
    failed: usize,
    pending: usize,
}

impl Results {
    fn count(&mut self, id: TorrentId, is_added: bool) {
        if is_added {
            self.added.push(id);
        } else {
            self.failed += 1;
        }
    }

    fn answer(&self) -> Result {
        if self.added.is_empty() && self.pending == 0 {
            return Err(ApiError::Conflict(String::new()));
        }
        let ids: Value = self.added.iter().map(TorrentId::to_string).collect();
        let results = json!({
            "success_count": self.added.len(),
            "failure_count": self.failed,
            "pending_count": self.pending,
            "added_torrent_ids": ids,
        });
        Ok(Answer { is_accepted: self.pending > 0, ..results.into() })
    }
}

fn file_priorities(request: &Request, urls: usize) -> Result<Vec<u8>> {
    let priorities: Vec<&str> = split(request.text("filePriorities"), ',').collect();
    if priorities.is_empty() {
        return Ok(Vec::new());
    }
    if urls > 1 {
        return Err(bad_params("Cannot specify filePriorities when adding multiple torrents"));
    }
    if !request.files.is_empty() {
        return Err(bad_params("Cannot specify filePriorities when uploading torrent files"));
    }
    priorities.into_iter().map(parse_priority).collect()
}

/// What cannot be read counts as absent, unlike in `torrents/createCategory`.
fn add_options(request: &Request) -> AddOptions {
    let is_set = |name| request.flag(name).unwrap_or(false);
    let path = |name| clean_path(request.text(name).trim());
    let int = |name| parse::int(request.text(name));
    let defaults = ShareLimits::default();
    // A text that names nothing means the first value, not the setting.
    let choice = |name| Some(request.text(name)).filter(|text| !text.is_empty());
    AddOptions {
        name: request.text("rename").trim().to_owned(),
        category: request.text("category").to_owned(),
        tags: labels::parse_tags(request.text("tags")).into_iter().collect(),
        save_path: path("savepath"),
        use_download_path: request.flag("useDownloadPath"),
        download_path: path("downloadPath"),
        sequential: is_set("sequentialDownload"),
        first_last_piece_priority: is_set("firstLastPiecePrio"),
        forced: is_set("forced"),
        to_queue_top: request.flag("addToTopOfQueue"),
        stopped: request.flag("stopped"),
        stop_condition: choice("stopCondition").map(|text| StopCondition::parse(text).unwrap_or_default()),
        file_paths: Vec::new(),
        file_priorities: Vec::new(),
        seed_mode: is_set("seedMode"),
        content_layout: choice("contentLayout").map(|text| ContentLayout::parse(text).unwrap_or_default()),
        auto_tmm: request.flag("autoTMM"),
        upload_limit: int("upLimit"),
        download_limit: int("dlLimit"),
        share_limits: ShareLimits {
            ratio: parse::double(request.text("ratioLimit")).unwrap_or(defaults.ratio),
            seeding_minutes: int("seedingTimeLimit").unwrap_or(defaults.seeding_minutes),
            inactive_seeding_minutes: int("inactiveSeedingTimeLimit").unwrap_or(defaults.inactive_seeding_minutes),
            mode: ShareLimitsMode::parse(request.text("shareLimitsMode")).unwrap_or_default(),
            action: ShareLimitAction::parse(request.text("shareLimitAction")).unwrap_or_default(),
        },
        ssl: ssl::from_request(request),
    }
}

#[cfg(test)]
mod tests {
    use mr_core::{AddOptions, ContentLayout, ShareLimitAction, ShareLimits, StopCondition, Tag, TorrentId};
    use serde_json::json;

    use super::{Results, add_options, file_priorities};
    use crate::api::torrents::testing::request;
    use crate::api::{ApiError, Body};

    #[test]
    fn options() {
        assert_eq!(add_options(&request(&[])), AddOptions::default());
        let options = add_options(&request(&[
            ("rename", " new name "),
            ("category", "films/new"),
            ("tags", "b, a ,,b"),
            ("savepath", " /data//x/ "),
            ("downloadPath", "part"),
            ("useDownloadPath", "false"),
            ("sequentialDownload", "TRUE"),
            ("firstLastPiecePrio", "1"),
            ("stopped", "true"),
            ("stopCondition", "FilesChecked"),
            ("contentLayout", "nonsense"),
            ("autoTMM", "x"),
            ("upLimit", "5"),
            ("dlLimit", "5k"),
            ("ratioLimit", "1.5"),
            ("seedingTimeLimit", "90"),
            ("shareLimitAction", "Remove"),
        ]));
        let expected = AddOptions {
            name: "new name".to_owned(),
            category: "films/new".to_owned(),
            tags: ["a", "b"].into_iter().filter_map(Tag::new).collect(),
            save_path: "/data/x".into(),
            download_path: "part".into(),
            use_download_path: Some(false),
            sequential: true,
            stopped: Some(true),
            stop_condition: Some(StopCondition::FilesChecked),
            content_layout: Some(ContentLayout::Original),
            upload_limit: Some(5),
            share_limits: ShareLimits {
                ratio: 1.5,
                seeding_minutes: 90,
                action: ShareLimitAction::Remove,
                ..ShareLimits::default()
            },
            ..AddOptions::default()
        };
        assert_eq!(options, expected);
    }

    #[test]
    fn priorities_need_exactly_one_link() {
        let mut request = request(&[("filePriorities", "0,1,,7")]);
        assert_eq!(file_priorities(&request, 1), Ok(vec![0, 1, 7]));
        let refused = |text: &str| Err(ApiError::BadParams(text.to_owned()));
        let many = refused("Cannot specify filePriorities when adding multiple torrents");
        assert_eq!(file_priorities(&request, 2), many);
        request.files.insert("a".to_owned(), Vec::new());
        let uploaded = refused("Cannot specify filePriorities when uploading torrent files");
        assert_eq!(file_priorities(&request, 0), uploaded);
    }

    #[test]
    fn answers() {
        let id: TorrentId = "ab".repeat(20).parse().unwrap();
        let results = |added: &[TorrentId], failed, pending| Results { added: added.to_vec(), failed, pending };
        assert_eq!(results(&[], 2, 0).answer(), Err(ApiError::Conflict(String::new())));
        let answer = results(&[id], 1, 1).answer().unwrap();
        let body =
            json!({"added_torrent_ids": ["ab".repeat(20)], "failure_count": 1, "pending_count": 1, "success_count": 1});
        assert_eq!((answer.is_accepted, answer.body), (true, Body::Json(body)));
        assert!(!results(&[id], 1, 0).answer().unwrap().is_accepted);
    }
}
