//! Categories and tags.

use std::collections::BTreeSet;

use mr_config::clean_path;
use mr_core::{
    Categories, CategoryOptions, DownloadPathOption, Session, ShareLimitAction, ShareLimits, ShareLimitsMode, Tag,
    TorrentView,
};
use serde_json::{Map, Value};

use super::{ApiError, bad_params, change_each, conflict, done, split};
use crate::api::{Context, Request, Result, parse, parse_bool};

pub fn categories(categories: &Categories) -> Value {
    let describe = |(name, options): (&String, &CategoryOptions)| {
        let mut fields = options.to_json();
        if let Value::Object(fields) = &mut fields {
            let save_path = fields.remove("save_path").unwrap_or_default();
            fields.insert("savePath".to_owned(), save_path);
            fields.insert("name".to_owned(), name.as_str().into());
        }
        (name.clone(), fields)
    };
    Value::Object(categories.iter().map(describe).collect::<Map<_, _>>())
}

pub fn tags(tags: &BTreeSet<Tag>) -> Value {
    tags.iter().map(Tag::as_str).collect()
}

fn category_name(request: &Request) -> Result<String> {
    request.require(&["category"])?;
    let name = request.text("category");
    if name.is_empty() { Err(bad_params("Category cannot be empty")) } else { Ok(name.to_owned()) }
}

pub async fn create_category(context: &Context, request: &Request) -> Result {
    let name = category_name(request)?;
    if !Categories::is_valid_name(&name) {
        return Err(conflict("Incorrect category name"));
    }
    let mut options = CategoryOptions::default();
    change_options(&mut options, request)?;
    let is_created = context.call(move |session| session.add_category(&name, options)).await?;
    if is_created { done() } else { Err(conflict("Unable to create category")) }
}

pub async fn edit_category(context: &Context, request: &Request) -> Result {
    let name = category_name(request)?;
    let core = context.config.core.clone();
    let request = Request { params: request.params.clone(), ..Request::default() };
    let edit = move |session: &mut Session| {
        // Of a category that does not exist, upstream still checks the other parameters first.
        let mut options = core.view().categories.get(&name).cloned().unwrap_or_default();
        change_options(&mut options, &request)?;
        Ok(session.edit_category(&name, options))
    };
    let is_known = context.call(edit).await??;
    if is_known { done() } else { Err(ApiError::NotFound("Category does not exist".to_owned())) }
}

/// Changes only the options that the request names.
fn change_options(options: &mut CategoryOptions, request: &Request) -> Result<()> {
    if let Some(path) = request.params.get("savePath") {
        options.save_path = clean_path(path);
    }
    if let Some(text) = request.params.get("downloadPathEnabled") {
        options.download_path = match (text.as_str(), parse_bool(text)) {
            ("", _) => None,
            (_, Some(true)) => Some(DownloadPathOption::Enabled(clean_path(request.text("downloadPath")))),
            (_, Some(false)) => Some(DownloadPathOption::Disabled),
            (_, None) => return Err(invalid("downloadPathEnabled")),
        };
    }
    change_share_limits(&mut options.share_limits, request)
}

/// Ported from `applyShareLimitsParams`.
fn change_share_limits(limits: &mut ShareLimits, request: &Request) -> Result<()> {
    let special = [ShareLimits::UNLIMITED, ShareLimits::INHERIT].map(f64::from);
    let is_ratio = |ratio: &f64| ratio.is_finite() && (*ratio >= 0.0 || special.contains(ratio));
    let is_time = |minutes: &i32| *minutes >= ShareLimits::INHERIT;
    change(&mut limits.ratio, request, "ratioLimit", |text| parse::double(text).filter(is_ratio))?;
    change(&mut limits.seeding_minutes, request, "seedingTimeLimit", |text| parse::int(text).filter(is_time))?;
    let minutes = &mut limits.inactive_seeding_minutes;
    change(minutes, request, "inactiveSeedingTimeLimit", |text| parse::int(text).filter(is_time))?;
    change(&mut limits.mode, request, "shareLimitsMode", ShareLimitsMode::parse)?;
    change(&mut limits.action, request, "shareLimitAction", ShareLimitAction::parse)
}

fn change<T>(value: &mut T, request: &Request, name: &str, parse: impl Fn(&str) -> Option<T>) -> Result<()> {
    if let Some(text) = request.params.get(name) {
        *value = parse(text).ok_or_else(|| invalid(name))?;
    }
    Ok(())
}

fn invalid(name: &str) -> ApiError {
    ApiError::BadParams(format!("'{name}' parameter has invalid value"))
}

pub async fn remove_categories(context: &Context, request: &Request) -> Result {
    request.require(&["categories"])?;
    let names: Vec<String> = request.text("categories").split('\n').map(str::to_owned).collect();
    let remove = move |session: &mut Session| {
        for name in &names {
            session.remove_category(name);
        }
    };
    context.call(remove).await?;
    done()
}

pub async fn set_category(context: &Context, request: &Request) -> Result {
    request.require(&["hashes", "category"])?;
    let category = request.text("category").to_owned();
    let change = move |session: &mut Session, torrent: &TorrentView| {
        torrent.category == category || session.set_category(torrent.id, &category)
    };
    let changed = change_each(context, request.text("hashes"), change).await?;
    if changed.contains(&false) { Err(conflict("Incorrect category name")) } else { done() }
}

/// Tags that cannot exist are left out.
pub fn parse_tags(text: &str) -> Vec<Tag> {
    text.split(',').filter_map(Tag::new).collect()
}

pub async fn create_tags(context: &Context, request: &Request) -> Result {
    request.require(&["tags"])?;
    let tags = parse_tags(request.text("tags"));
    let create = move |session: &mut Session| {
        for tag in &tags {
            session.create_tag(tag);
        }
    };
    context.call(create).await?;
    done()
}

pub async fn delete_tags(context: &Context, request: &Request) -> Result {
    request.require(&["tags"])?;
    let tags = parse_tags(request.text("tags"));
    let delete = move |session: &mut Session| {
        for tag in &tags {
            session.delete_tag(tag);
        }
    };
    context.call(delete).await?;
    done()
}

pub async fn add_tags(context: &Context, request: &Request) -> Result {
    request.require(&["hashes", "tags"])?;
    let tags = parse_tags(request.text("tags"));
    let add = move |session: &mut Session, torrent: &TorrentView| {
        for tag in &tags {
            session.add_tag(torrent.id, tag.clone());
        }
    };
    change_each(context, request.text("hashes"), add).await?;
    done()
}

pub async fn set_tags(context: &Context, request: &Request) -> Result {
    request.require(&["hashes", "tags"])?;
    let tags = parse_tags(request.text("tags"));
    change_each(context, request.text("hashes"), move |session, torrent| session.set_tags(torrent.id, &tags)).await?;
    Ok(().into())
}

/// Without tags in the request, a torrent loses all of its tags.
pub async fn remove_tags(context: &Context, request: &Request) -> Result {
    request.require(&["hashes"])?;
    let removes_all = split(request.text("tags"), ',').next().is_none();
    let tags = parse_tags(request.text("tags"));
    let remove = move |session: &mut Session, torrent: &TorrentView| {
        if removes_all {
            session.set_tags(torrent.id, &[]);
        }
        for tag in &tags {
            session.remove_tag(torrent.id, tag);
        }
    };
    change_each(context, request.text("hashes"), remove).await?;
    done()
}

#[cfg(test)]
mod tests {
    use mr_core::{Categories, CategoryOptions, DownloadPathOption, ShareLimitAction, ShareLimits, ShareLimitsMode};
    use serde_json::json;

    use super::{categories, change_options, parse_tags};
    use crate::api::ApiError;
    use crate::api::torrents::testing::request;

    #[test]
    fn categories_have_the_old_name_of_the_save_path() {
        let mut known = Categories::default();
        let download_path = Some(DownloadPathOption::Enabled("/tmp/films".into()));
        known.add("films", CategoryOptions { save_path: "/films".into(), download_path, ..Default::default() });
        let expected = json!({"films": {
            "download_path": "/tmp/films", "inactive_seeding_time_limit": -2, "name": "films", "ratio_limit": -2,
            "savePath": "/films", "seeding_time_limit": -2, "share_limit_action": "Default",
            "share_limits_mode": "Default",
        }});
        assert_eq!(categories(&known), expected);
    }

    #[test]
    fn only_named_options_change() {
        let before = CategoryOptions {
            save_path: "/a".into(),
            download_path: Some(DownloadPathOption::Disabled),
            share_limits: ShareLimits { ratio: 1.5, ..ShareLimits::default() },
        };
        let changed = |params: &[(&str, &str)]| {
            let mut options = before.clone();
            change_options(&mut options, &request(params)).map(|()| options)
        };
        assert_eq!(changed(&[("downloadPath", "/x")]), Ok(before.clone()));
        assert_eq!(changed(&[("savePath", "")]).unwrap().save_path, "");
        assert_eq!(changed(&[("downloadPathEnabled", "")]).unwrap().download_path, None);
        let enabled = changed(&[("downloadPathEnabled", "True"), ("downloadPath", "/x//y")]).unwrap();
        assert_eq!(enabled.download_path, Some(DownloadPathOption::Enabled("/x/y".into())));
        let limits = changed(&[
            ("ratioLimit", "-1"),
            ("seedingTimeLimit", "-2"),
            ("inactiveSeedingTimeLimit", "0"),
            ("shareLimitsMode", "MatchAll"),
            ("shareLimitAction", "RemoveWithContent"),
        ]);
        let expected = ShareLimits {
            ratio: -1.0,
            seeding_minutes: -2,
            inactive_seeding_minutes: 0,
            mode: ShareLimitsMode::MatchAll,
            action: ShareLimitAction::RemoveWithContent,
        };
        assert_eq!(limits.unwrap().share_limits, expected);
        for (name, value) in [
            ("downloadPathEnabled", "1"),
            ("ratioLimit", ""),
            ("ratioLimit", "-1.5"),
            ("ratioLimit", "inf"),
            ("ratioLimit", "nan"),
            ("seedingTimeLimit", "-3"),
            ("inactiveSeedingTimeLimit", "1.0"),
            ("shareLimitsMode", "matchall"),
            ("shareLimitAction", "Pause"),
        ] {
            let error = ApiError::BadParams(format!("'{name}' parameter has invalid value"));
            assert_eq!(changed(&[(name, value)]), Err(error));
        }
    }

    #[test]
    fn tags_in_a_list() {
        let tags = parse_tags(" a ,b,, ,a b");
        assert_eq!(tags.iter().map(mr_core::Tag::as_str).collect::<Vec<_>>(), ["a", "b", "a b"]);
    }
}
