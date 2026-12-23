//! `torrents/info`: filters, sorts and cuts the list. Ported from `infoAction` and upstream's
//! `torrentfilter.cpp`.

use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::time::{SystemTime, UNIX_EPOCH};

use mr_core::{Tag, TorrentId, TorrentState, TorrentView};
use serde_json::{Map, Value};

use super::{bad_params, query, split};
use crate::api::{Context, Request, Result, parse, serialize};

type Torrent = Map<String, Value>;

pub async fn info(context: &Context, request: &Request) -> Result {
    let filter = Filter::from_request(request);
    let has_files = request.flag("includeFiles").unwrap_or(false);
    let has_trackers = request.flag("includeTrackers").unwrap_or(false);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs());
    let now = i64::try_from(now).unwrap_or(i64::MAX);

    let core = &context.config.core;
    let view = core.view();
    let mut torrents = Vec::new();
    for torrent in view.torrents.values().filter(|torrent| filter.matches(torrent)) {
        let mut fields = serialize::torrent(torrent, now);
        if has_files && torrent.metadata.is_some() {
            fields.insert("files".to_owned(), query::file_list(core, torrent, &[]).await);
        }
        if has_trackers {
            fields.insert("trackers".to_owned(), query::tracker_list(torrent).into());
        }
        torrents.push(fields);
    }
    sort(&mut torrents, request.text("sort"), request.flag("reverse").unwrap_or(false))?;
    let number = |name| i64::from(parse::int(request.text(name)).unwrap_or(0));
    let torrents = cut(torrents, number("offset"), number("limit"));
    Ok(torrents.into_iter().map(Value::Object).collect::<Value>().into())
}

/// The statuses of the parameter `filter`. Any other text shows every torrent.
type Status = fn(&TorrentView) -> bool;
const STATUSES: [(&str, Status); 13] = [
    ("downloading", |torrent| {
        use TorrentState as S;
        matches!(
            torrent.state,
            S::Downloading
                | S::DownloadingMetadata
                | S::ForcedDownloadingMetadata
                | S::StalledDownloading
                | S::CheckingDownloading
                | S::StoppedDownloading
                | S::QueuedDownloading
                | S::ForcedDownloading
        )
    }),
    ("seeding", |torrent| is_seeding(torrent.state)),
    ("completed", |torrent| is_seeding(torrent.state) || torrent.state == TorrentState::StoppedUploading),
    ("stopped", |torrent| torrent.is_stopped),
    ("running", |torrent| !torrent.is_stopped),
    ("active", is_active),
    ("inactive", |torrent| !is_active(torrent)),
    ("stalled", |torrent| matches!(torrent.state, TorrentState::StalledUploading | TorrentState::StalledDownloading)),
    ("stalled_uploading", |torrent| torrent.state == TorrentState::StalledUploading),
    ("stalled_downloading", |torrent| torrent.state == TorrentState::StalledDownloading),
    ("checking", |torrent| {
        use TorrentState as S;
        matches!(torrent.state, S::CheckingUploading | S::CheckingDownloading | S::CheckingResumeData)
    }),
    ("moving", |torrent| torrent.state == TorrentState::Moving),
    ("errored", |torrent| matches!(torrent.state, TorrentState::MissingFiles | TorrentState::Error)),
];

fn is_seeding(state: TorrentState) -> bool {
    use TorrentState as S;
    matches!(state, S::Uploading | S::StalledUploading | S::CheckingUploading | S::QueuedUploading | S::ForcedUploading)
}

fn is_active(torrent: &TorrentView) -> bool {
    let status = &torrent.status;
    !torrent.is_stopped && (status.upload_payload_rate > 0 || status.download_payload_rate > 0)
}

struct Filter<'a> {
    status: Status,
    /// `None` accepts any torrent, here and below.
    ids: Option<BTreeSet<TorrentId>>,
    category: Option<&'a str>,
    /// Empty for torrents without tags.
    tag: Option<&'a str>,
    is_private: Option<bool>,
}

impl<'a> Filter<'a> {
    fn from_request(request: &'a Request) -> Self {
        let status = STATUSES.iter().find(|(name, _)| *name == request.text("filter"));
        let optional = |name| request.params.get(name).map(String::as_str);
        let mut ids = split(request.text("hashes"), '|').peekable();
        Self {
            status: status.map_or(|_| true, |(_, matches)| *matches),
            ids: ids.peek().is_some().then(|| ids.filter_map(|id| id.parse().ok()).collect()),
            category: optional("category"),
            tag: optional("tag").map(str::trim),
            is_private: request.flag("private"),
        }
    }

    fn matches(&self, torrent: &TorrentView) -> bool {
        let is_private = || torrent.metadata.as_ref().is_some_and(|metadata| metadata.is_private);
        (self.status)(torrent)
            && self.ids.as_ref().is_none_or(|ids| ids.contains(&torrent.id))
            && self.category.is_none_or(|category| belongs_to(&torrent.category, category))
            && self.tag.is_none_or(|tag| match tag {
                "" => torrent.tags.is_empty(),
                tag => torrent.tags.iter().map(Tag::as_str).any(|known| known == tag),
            })
            && self.is_private.is_none_or(|wanted| wanted == is_private())
    }
}

/// Whether a torrent of `category` is in `wanted` or below it.
fn belongs_to(category: &str, wanted: &str) -> bool {
    if category.is_empty() {
        return wanted.is_empty();
    }
    category.strip_prefix(wanted).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

fn sort(torrents: &mut [Torrent], key: &str, reverse: bool) -> Result<()> {
    let Some(first) = torrents.first().filter(|_| !key.is_empty()) else { return Ok(()) };
    if !first.contains_key(key) {
        return Err(bad_params("'sort' parameter is invalid"));
    }
    torrents.sort_by(|a, b| {
        let order = compare(a.get(key), b.get(key));
        if reverse { order.reverse() } else { order }
    });
    Ok(())
}

fn compare(a: Option<&Value>, b: Option<&Value>) -> Ordering {
    match (a, b) {
        (Some(Value::String(a)), Some(Value::String(b))) => a.encode_utf16().cmp(b.encode_utf16()),
        (Some(Value::Number(a)), Some(Value::Number(b))) => match (a.as_i64(), b.as_i64()) {
            (Some(a), Some(b)) => a.cmp(&b),
            _ => a.as_f64().partial_cmp(&b.as_f64()).unwrap_or(Ordering::Equal),
        },
        // `private` is null without metadata, which counts as false. Lists have no order.
        _ => {
            let flag = |value: Option<&Value>| value.and_then(Value::as_bool).unwrap_or(false);
            flag(a).cmp(&flag(b))
        }
    }
}

/// A negative offset counts from the end. A limit of 0 or less is no limit.
fn cut<T>(mut items: Vec<T>, offset: i64, limit: i64) -> Vec<T> {
    let size = i64::try_from(items.len()).unwrap_or(i64::MAX);
    let start = if offset < 0 { size + offset } else { offset };
    let end = if limit > 0 { start + limit } else { size };
    let index = |position: i64| usize::try_from(position.clamp(0, size)).unwrap_or(0);
    items.truncate(index(end));
    items.split_off(index(start).min(items.len()))
}

#[cfg(test)]
mod tests {
    use mr_core::{Tag, TorrentState, TorrentView};
    use serde_json::{Map, Value, json};

    use super::{Filter, cut, sort};
    use crate::api::torrents::testing::{request, torrent};
    use crate::api::{ApiError, Result};

    fn shown(torrents: &[TorrentView], params: &[(&str, &str)]) -> String {
        let request = request(params);
        let filter = Filter::from_request(&request);
        let names = torrents.iter().filter(|torrent| filter.matches(torrent)).map(|torrent| torrent.name.as_str());
        names.collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn statuses() {
        use TorrentState::*;
        let of = |name: &str, state, is_stopped, rate| {
            let mut torrent = torrent(name);
            (torrent.state, torrent.is_stopped) = (state, is_stopped);
            torrent.status.upload_payload_rate = rate;
            torrent
        };
        let torrents = [
            of("dl", Downloading, false, 5),
            of("meta", DownloadingMetadata, false, 0),
            of("stalled-dl", StalledDownloading, false, 0),
            of("stopped-dl", StoppedDownloading, true, 5),
            of("up", Uploading, false, 5),
            of("stalled-up", StalledUploading, false, 0),
            of("stopped-up", StoppedUploading, true, 0),
            of("check", CheckingResumeData, false, 0),
            of("move", Moving, false, 0),
            of("missing", MissingFiles, true, 0),
            of("error", Error, false, 0),
        ];
        for (filter, expected) in [
            ("downloading", "dl meta stalled-dl stopped-dl"),
            ("seeding", "up stalled-up"),
            ("completed", "up stalled-up stopped-up"),
            ("stopped", "stopped-dl stopped-up missing"),
            ("active", "dl up"),
            ("stalled", "stalled-dl stalled-up"),
            ("stalled_uploading", "stalled-up"),
            ("stalled_downloading", "stalled-dl"),
            ("checking", "check"),
            ("moving", "move"),
            ("errored", "missing error"),
        ] {
            assert_eq!(shown(&torrents, &[("filter", filter)]), expected, "{filter}");
        }
        let count = |filter| shown(&torrents, &[("filter", filter)]).split(' ').count();
        assert_eq!([count("running"), count("inactive"), count("all"), count("paused")], [8, 9, 11, 11]);
    }

    #[test]
    fn other_filters() {
        let mut torrents = [torrent("a"), torrent("b"), torrent("c")];
        torrents[1].category = "films/old".to_owned();
        torrents[2].category = "filmsx".to_owned();
        torrents[1].tags.extend(Tag::new("x y"));
        torrents[0].metadata = None;
        let id = torrents[1].id.to_string();
        for (params, expected) in [
            (&[("category", "")][..], "a"),
            (&[("category", "films")], "b"),
            (&[("category", "films/old")], "b"),
            (&[("tag", "")], "a c"),
            (&[("tag", " x y ")], "b"),
            (&[("tag", "x")], ""),
            (&[("hashes", &id.to_uppercase())], "b"),
            (&[("hashes", &format!("|zz|{id}"))], "b"),
            (&[("hashes", "all")], ""),
            (&[("hashes", "|")], "a b c"),
            (&[("private", "TRUE")], ""),
            (&[("private", "false")], "a b c"),
            (&[("private", "0")], "a b c"),
            (&[("category", "films"), ("tag", "")], ""),
        ] {
            assert_eq!(shown(&torrents, params), expected, "{params:?}");
        }
    }

    fn sorted(values: &[Value], key: &str, reverse: bool) -> Result<Vec<Value>> {
        let mut torrents: Vec<Map<String, Value>> =
            values.iter().map(|value| Map::from_iter([("key".to_owned(), value.clone())])).collect();
        sort(&mut torrents, key, reverse)?;
        Ok(torrents.into_iter().map(|mut torrent| torrent.remove("key").unwrap()).collect())
    }

    #[test]
    fn every_type_has_its_order() {
        for (values, expected) in [
            // As `QString` compares, so without regard to a language.
            (json!(["b", "a10", "B", "ä", "a2"]), json!(["B", "a10", "a2", "b", "ä"])),
            (json!([3, -1, 20]), json!([-1, 3, 20])),
            (json!([1.0, 0.5, -1.0]), json!([-1.0, 0.5, 1.0])),
            (json!([true, null, true, null]), json!([null, null, true, true])),
        ] {
            let (Value::Array(values), Value::Array(mut expected)) = (values, expected) else { unreachable!() };
            assert_eq!(sorted(&values, "key", false), Ok(expected.clone()));
            expected.reverse();
            assert_eq!(sorted(&values, "key", true), Ok(expected));
        }
    }

    #[test]
    fn unknown_keys() {
        let error = ApiError::BadParams("'sort' parameter is invalid".to_owned());
        assert_eq!(sorted(&[json!(1)], "nothing", false), Err(error));
        assert_eq!(sorted(&[json!(2), json!(1)], "", false), Ok(vec![json!(2), json!(1)]));
        // Upstream answers an empty list before it looks at the key.
        assert_eq!(sorted(&[], "nothing", false), Ok(vec![]));
    }

    #[test]
    fn offsets_and_limits() {
        for (offset, limit, expected) in [
            (0, 0, &[0, 1, 2, 3, 4][..]),
            (0, 2, &[0, 1]),
            (3, 0, &[3, 4]),
            (3, -1, &[3, 4]),
            (1, 2, &[1, 2]),
            (9, 1, &[]),
            (-2, 0, &[3, 4]),
            (-2, 1, &[3]),
            (-9, 0, &[0, 1, 2, 3, 4]),
            // From `QList::mid`: the window begins before the list.
            (-7, 3, &[0]),
            (-7, 2, &[]),
        ] {
            assert_eq!(cut(vec![0, 1, 2, 3, 4], offset, limit), expected, "{offset} {limit}");
        }
    }
}
