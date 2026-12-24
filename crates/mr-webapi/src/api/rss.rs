//! Ported from upstream's `rsscontroller.cpp`.

use serde_json::Value;

use super::{ApiError, Body, Context, Request, Result, parse, unknown_action};

pub async fn run(action: &str, context: &Context, request: &Request) -> Result {
    let rss = &context.config.rss;
    let text = |name| request.text(name);
    match action {
        "addFolder" => {
            request.require(&["path"])?;
            done(rss.add_folder(text("path")))
        }
        "addFeed" => {
            request.require(&["url", "path"])?;
            let (url, path) = (text("url"), text("path"));
            let interval = seconds(text("refreshInterval")).unwrap_or(0);
            done(rss.add_feed(url, if path.is_empty() { url } else { path }, interval))
        }
        "setFeedURL" => {
            request.require(&["path", "url"])?;
            done(rss.set_feed_url(text("path"), text("url")))
        }
        "setFeedRefreshInterval" => {
            request.require(&["path", "refreshInterval"])?;
            let interval = seconds(text("refreshInterval"));
            let interval = interval.ok_or_else(|| ApiError::BadParams("Invalid 'refreshInterval' value".to_owned()))?;
            rss.set_feed_refresh_interval(text("path"), interval).map_err(ApiError::Conflict)?;
            Ok(().into())
        }
        "removeItem" => {
            request.require(&["path"])?;
            done(rss.remove_item(text("path")))
        }
        "moveItem" => {
            request.require(&["itemPath", "destPath"])?;
            done(rss.move_item(text("itemPath"), text("destPath")))
        }
        "items" => Ok(rss.items(request.flag("withData").unwrap_or(false)).into()),
        "markAsRead" => {
            request.require(&["itemPath"])?;
            let article = request.params.get("articleId").map(String::as_str);
            if rss.mark_as_read(text("itemPath"), article) { done(Ok(())) } else { Ok(().into()) }
        }
        "refreshItem" => {
            request.require(&["itemPath"])?;
            rss.refresh_item(text("itemPath"));
            done(Ok(()))
        }
        "setRule" => {
            request.require(&["ruleName", "ruleDef"])?;
            // Text that is not a JSON object makes a rule with the defaults.
            let definition = match parse::json(text("ruleDef")) {
                Ok(Value::Object(definition)) => definition,
                _ => serde_json::Map::new(),
            };
            rss.set_rule(text("ruleName"), &definition);
            done(Ok(()))
        }
        "exportRules" => {
            let mut rules = rss.rules();
            // As Qt writes objects.
            rules.sort_all_objects();
            let file_name = "rss-downloader-rules.json".to_owned();
            Ok(Body::Data { bytes: mr_core::pretty_json(&rules), mime: "application/json", file_name }.into())
        }
        "importRules" => import_rules(context, request),
        "renameRule" => {
            request.require(&["ruleName", "newRuleName"])?;
            rss.rename_rule(text("ruleName"), text("newRuleName"));
            done(Ok(()))
        }
        "cloneRule" => {
            request.require(&["sourceName", "cloneName"])?;
            rss.clone_rule(text("sourceName"), text("cloneName"));
            done(Ok(()))
        }
        "removeRule" => {
            request.require(&["ruleName"])?;
            rss.remove_rule(text("ruleName"));
            done(Ok(()))
        }
        "rules" => Ok(rss.rules().into()),
        "matchingArticles" => {
            request.require(&["ruleName"])?;
            Ok(rss.matching_articles(text("ruleName")).into())
        }
        _ => unknown_action(),
    }
}

/// An empty text, or why it did not work.
fn done(outcome: Result<(), String>) -> Result {
    outcome.map(|()| String::new().into()).map_err(ApiError::Conflict)
}

/// `None` for what is not a number or is negative.
fn seconds(text: &str) -> Option<u64> {
    text.trim().parse::<i64>().ok().and_then(|number| u64::try_from(number).ok())
}

fn import_rules(context: &Context, request: &Request) -> Result {
    let mut files = request.files.values();
    let (Some(file), None) = (files.next(), files.next()) else {
        return Err(ApiError::BadParams("Exactly one rules file is required".to_owned()));
    };
    let rules = parse::json(&String::from_utf8_lossy(file)).map_err(|error| ApiError::BadParams(error.to_owned()))?;
    context.config.rss.import_rules(&rules).map_err(ApiError::BadParams)?;
    Ok(().into())
}
