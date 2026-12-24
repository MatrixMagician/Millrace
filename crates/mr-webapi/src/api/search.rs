//! Ported from upstream's `searchcontroller.cpp`.

use mr_core::AddOptions;
use mr_search::{SearchJob, SearchPlugin, SearchResult, category_name};
use serde_json::{Value, json};

use super::{ApiError, Context, Request, Result, parse, unknown_action};

pub async fn run(action: &str, context: &Context, request: &Request) -> Result {
    match action {
        "start" => start(context, request).await,
        "stop" => stop(context, request),
        "status" => status(context, request),
        "results" => results(context, request),
        "delete" => delete(context, request).await,
        "downloadTorrent" => download_torrent(context, request).await,
        "plugins" => {
            Ok(context.config.search.plugins().all().await.iter().map(describe_plugin).collect::<Value>().into())
        }
        "installPlugin" => install(context, request).await,
        "uninstallPlugin" => uninstall(context, request).await,
        "enablePlugin" => enable(context, request).await,
        "updatePlugins" => {
            context.config.search.plugins().check_for_updates().await;
            done()
        }
        _ => unknown_action(),
    }
}

/// 200 without a body.
fn done() -> Result {
    Ok(String::new().into())
}

fn not_found() -> ApiError {
    ApiError::NotFound(String::new())
}

fn number(request: &Request, name: &str) -> i32 {
    parse::int(request.text(name)).unwrap_or(0)
}

async fn start(context: &Context, request: &Request) -> Result {
    request.require(&["pattern", "category", "plugins"])?;
    let search = &context.config.search;
    if search.plugins().python().await.is_none() {
        return Err(ApiError::Conflict("Python must be installed to use the Search Engine.".to_owned()));
    }
    let names = request.text("plugins");
    let word = names.to_lowercase();
    let plugins = match word.as_str() {
        "all" | "enabled" | "multi" => {
            let known = search.plugins().all().await.into_iter();
            known.filter(|plugin| word == "all" || plugin.is_enabled).map(|plugin| plugin.name).collect()
        }
        _ => names.split('|').map(str::to_owned).collect(),
    };
    let id = search.start(request.text("pattern").trim(), request.text("category").trim(), plugins).await;
    Ok(json!({"id": id.map_err(ApiError::Conflict)?}).into())
}

fn stop(context: &Context, request: &Request) -> Result {
    request.require(&["id"])?;
    if context.config.search.stop(number(request, "id")) { done() } else { Err(not_found()) }
}

async fn delete(context: &Context, request: &Request) -> Result {
    request.require(&["id"])?;
    if context.config.search.delete(number(request, "id")).await { done() } else { Err(not_found()) }
}

fn status(context: &Context, request: &Request) -> Result {
    let search = &context.config.search;
    let jobs = match number(request, "id") {
        0 => search.all(),
        id => vec![search.get(id).ok_or_else(not_found)?],
    };
    let describe = |job: &SearchJob| {
        json!({
            "id": job.id,
            "status": state(job),
            "pattern": job.pattern,
            "category": job.category,
            "plugins": job.plugins,
            "total": job.results.len(),
        })
    };
    Ok(jobs.iter().map(describe).collect::<Value>().into())
}

fn state(job: &SearchJob) -> &'static str {
    if job.is_running { "Running" } else { "Stopped" }
}

fn results(context: &Context, request: &Request) -> Result {
    request.require(&["id"])?;
    let job = context.config.search.get(number(request, "id")).ok_or_else(not_found)?;
    let total = job.results.len();
    let offset = number(request, "offset");
    let distance = usize::try_from(offset.unsigned_abs()).unwrap_or(usize::MAX);
    // A negative one counts from the end.
    let start = if offset < 0 { total.checked_sub(distance) } else { Some(distance) };
    let rest = start.and_then(|start| job.results.get(start..));
    let rest = rest.ok_or_else(|| ApiError::Conflict("Offset is out of range".to_owned()))?;
    let limit = usize::try_from(number(request, "limit")).ok().filter(|limit| *limit > 0).unwrap_or(usize::MAX);
    let shown: Value = rest.iter().take(limit).map(describe_result).collect();
    Ok(json!({"status": state(&job), "results": shown, "total": total}).into())
}

fn describe_result(result: &SearchResult) -> Value {
    json!({
        "fileName": result.file_name,
        "fileUrl": result.file_url,
        "fileSize": result.file_size,
        "nbSeeders": result.seeders,
        "nbLeechers": result.leechers,
        "engineName": result.engine,
        "siteUrl": result.site_url,
        "descrLink": result.description_url,
        "pubDate": result.published.unwrap_or(-1),
    })
}

fn describe_plugin(plugin: &SearchPlugin) -> Value {
    let mut categories: Vec<&str> = plugin.categories.iter().map(String::as_str).collect();
    categories.sort_by_key(|category| category.to_lowercase());
    categories.insert(0, "all");
    let categories = categories.iter().map(|id| json!({"id": id, "name": category_name(id)}));
    json!({
        "name": plugin.name,
        "version": plugin.version.to_string(),
        "fullName": plugin.full_name,
        "url": plugin.url,
        "supportedCategories": categories.collect::<Value>(),
        "enabled": plugin.is_enabled,
    })
}

async fn download_torrent(context: &Context, request: &Request) -> Result {
    request.require(&["torrentUrl", "pluginName"])?;
    let (url, core) = (request.text("torrentUrl"), &context.config.core);
    if url.get(..7).is_some_and(|start| start.eq_ignore_ascii_case("magnet:")) {
        core.add_source(url, &AddOptions::default()).await;
    } else {
        add_through_plugin(context, request.text("pluginName"), url, AddOptions::default());
    }
    done()
}

/// Has a plugin download a torrent and adds it, in the background.
pub fn add_through_plugin(context: &Context, plugin: &str, url: &str, options: AddOptions) {
    let (search, core) = (context.config.search.clone(), context.config.core.clone());
    let (plugin, url) = (plugin.to_owned(), url.to_owned());
    let work = async move {
        let source = search.plugins().download(&plugin, &url).await;
        if !source.is_empty() {
            core.add_source(&source, &options).await;
        }
    };
    context.config.search.plugins().spawn(work, async {});
}

async fn install(context: &Context, request: &Request) -> Result {
    request.require(&["sources"])?;
    for source in request.text("sources").split('|') {
        context.config.search.plugins().install(source).await;
    }
    done()
}

async fn uninstall(context: &Context, request: &Request) -> Result {
    request.require(&["names"])?;
    for name in request.text("names").split('|') {
        context.config.search.plugins().uninstall(name.trim()).await;
    }
    done()
}

async fn enable(context: &Context, request: &Request) -> Result {
    request.require(&["names", "enable"])?;
    let is_enabled = super::parse_bool(request.text("enable").trim()).unwrap_or(false);
    for name in request.text("names").split('|') {
        context.config.search.plugins().enable(name.trim(), is_enabled).await;
    }
    done()
}
