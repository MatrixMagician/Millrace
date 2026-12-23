//! Where a torrent finds its data: trackers, web seeds and peers.

use mr_core::{Session, TorrentView, TrackerStatus};
use mr_engine::TrackerSpec;
use serde_json::{Map, Value, json};

use super::address::PeerAddress;
use super::url::{Url, decode_percent};
use super::{ApiError, bad_params, change_each, change_one, conflict, done, split};
use crate::api::{Context, Request, Result, parse};

pub async fn add_trackers(context: &Context, request: &Request) -> Result {
    request.require(&["hash", "urls"])?;
    let trackers = parse_trackers(request.text("urls"));
    change_each(context, request.text("hash"), move |session, torrent| session.add_trackers(torrent.id, &trackers))
        .await?;
    Ok(().into())
}

/// One URL per line. An empty line begins the next tier. Ported from upstream's `trackerentry.cpp`.
fn parse_trackers(text: &str) -> Vec<TrackerSpec> {
    let mut tier = 0_u8;
    let mut trackers = Vec::new();
    for url in text.split('\n').map(str::trim) {
        if url.is_empty() {
            tier = tier.saturating_add(1);
        } else {
            trackers.push(TrackerSpec { url: url.to_owned(), tier });
        }
    }
    trackers
}

pub async fn edit_tracker(context: &Context, request: &Request) -> Result {
    request.require(&["hash", "url"])?;
    let edit = TrackerEdit {
        url: request.text("url").to_owned(),
        new_url: request.params.get("newUrl").cloned(),
        new_tier: request.params.get("tier").cloned(),
    };
    let change = move |session: &mut Session, torrent: &TorrentView| {
        if let Some(trackers) = edit.apply(&torrent.trackers)? {
            session.replace_trackers(torrent.id, &trackers);
            session.reannounce(torrent.id, None);
        }
        Ok(())
    };
    change_one(context, request.text("hash"), change).await?;
    Ok(().into())
}

struct TrackerEdit {
    url: String,
    new_url: Option<String>,
    new_tier: Option<String>,
}

impl TrackerEdit {
    /// `None` if nothing changes.
    fn apply(&self, current: &[TrackerStatus]) -> Result<Option<Vec<TrackerSpec>>> {
        if self.new_url.is_none() && self.new_tier.is_none() {
            return Err(bad_params("Must specify at least one of [newUrl, tier]"));
        }
        let parse_tier = |text: &String| {
            let tier = parse::int(text).ok_or_else(|| bad_params("tier must be an integer"))?;
            u8::try_from(tier).map_err(|_| bad_params("tier must be between 0 and 255"))
        };
        let new_tier = self.new_tier.as_ref().map(parse_tier).transpose()?;
        let old_url = Url::parse(&self.url);
        let parse_url = |text: &String| Url::parse(text).ok_or_else(|| bad_params("New tracker URL is invalid"));
        let new_url = self.new_url.as_ref().map(parse_url).transpose()?;
        let new_url = new_url.filter(|new| old_url.as_ref() != Some(new));
        if new_url.is_none() && new_tier.is_none() {
            return Ok(None);
        }

        let mut is_found = false;
        let mut trackers = Vec::new();
        for tracker in current {
            let mut spec = TrackerSpec { url: tracker.url.clone(), tier: tracker.tier };
            let url = Url::parse(&tracker.url);
            if url.is_some() && url == new_url {
                return Err(conflict("New tracker URL already exists"));
            }
            if tracker.url == self.url || (url.is_some() && url == old_url) {
                if new_url.is_none() && new_tier == Some(tracker.tier) {
                    return Ok(None);
                }
                is_found = true;
                spec.url = new_url.as_ref().map_or(spec.url, Url::to_string);
                spec.tier = new_tier.unwrap_or(spec.tier);
            }
            trackers.push(spec);
        }
        if is_found { Ok(Some(trackers)) } else { Err(conflict("Tracker not found")) }
    }
}

pub async fn remove_trackers(context: &Context, request: &Request) -> Result {
    request.require(&["hash", "urls"])?;
    let ids = request.text("hash");
    let ids = if ids == "*" { "all" } else { ids };
    let urls: Vec<String> = split(request.text("urls"), '|').map(decode_percent).collect();
    change_each(context, ids, move |session, torrent| session.remove_trackers(torrent.id, &urls)).await?;
    Ok(().into())
}

pub async fn reannounce(context: &Context, request: &Request) -> Result {
    let urls: Vec<String> = split(request.text("urls"), '|').map(decode_percent).collect();
    let urls = (!urls.is_empty()).then_some(urls);
    request.require(&["hashes"])?;
    let change = move |session: &mut Session, torrent: &TorrentView| session.reannounce(torrent.id, urls.as_deref());
    change_each(context, request.text("hashes"), change).await?;
    done()
}

fn parse_web_seed(text: &str) -> Result<Url> {
    let text = decode_percent(text);
    let invalid = || ApiError::BadParams(format!("\"{text}\" is not a valid URL"));
    let url = Url::parse_strict(&text).ok_or_else(invalid)?;
    // Upstream lists them in random order.
    let is_supported = ["http", "https", "ftp"].contains(&url.scheme());
    is_supported.then_some(url).ok_or_else(|| bad_params("URL scheme must be one of [http, https, ftp]"))
}

/// The seeds of the torrent that equal one of `urls`, as the engine knows them.
fn known_seeds(torrent: &TorrentView, urls: &[Url]) -> Vec<String> {
    let is_wanted = |seed: &&String| Url::parse(seed).is_some_and(|seed| urls.contains(&seed));
    torrent.url_seeds.iter().filter(is_wanted).cloned().collect()
}

fn add_missing_seeds(session: &mut Session, torrent: &TorrentView, urls: &[Url]) {
    let known: Vec<Url> = torrent.url_seeds.iter().filter_map(|seed| Url::parse(seed)).collect();
    let missing: Vec<String> = urls.iter().filter(|url| !known.contains(url)).map(Url::to_string).collect();
    if !missing.is_empty() {
        session.add_url_seeds(torrent.id, &missing);
    }
}

/// Upstream looks for the torrent before it reads the URLs, so that is where the errors come from.
async fn change_web_seeds(
    context: &Context,
    request: &Request,
    change: impl FnOnce(&mut Session, &TorrentView, &[Url]) + Send + 'static,
) -> Result {
    request.require(&["hash", "urls"])?;
    let urls: Result<Vec<Url>> = split(request.text("urls"), '|').map(parse_web_seed).collect();
    let change = move |session: &mut Session, torrent: &TorrentView| {
        change(session, torrent, &urls?);
        Ok(())
    };
    change_one(context, request.text("hash"), change).await?;
    done()
}

pub async fn add_web_seeds(context: &Context, request: &Request) -> Result {
    change_web_seeds(context, request, add_missing_seeds).await
}

pub async fn remove_web_seeds(context: &Context, request: &Request) -> Result {
    let remove = |session: &mut Session, torrent: &TorrentView, urls: &[Url]| {
        session.remove_url_seeds(torrent.id, &known_seeds(torrent, urls));
    };
    change_web_seeds(context, request, remove).await
}

pub async fn edit_web_seed(context: &Context, request: &Request) -> Result {
    request.require(&["hash", "origUrl", "newUrl"])?;
    let (old, new) = (parse_web_seed(request.text("origUrl")), parse_web_seed(request.text("newUrl")));
    let change = move |session: &mut Session, torrent: &TorrentView| {
        let (old, new) = (old?, new?);
        if old == new {
            return Ok(());
        }
        let known = known_seeds(torrent, std::slice::from_ref(&old));
        if known.is_empty() {
            return Err(ApiError::Conflict(format!("\"{old}\" is not an existing URL")));
        }
        session.remove_url_seeds(torrent.id, &known);
        add_missing_seeds(session, torrent, &[new]);
        Ok(())
    };
    change_one(context, request.text("hash"), change).await?;
    done()
}

pub async fn add_peers(context: &Context, request: &Request) -> Result {
    request.require(&["hashes", "peers"])?;
    let peers = request.text("peers");
    let count = peers.split('|').count();
    let peers: Vec<PeerAddress> = peers.split('|').filter_map(PeerAddress::parse).collect();
    if peers.is_empty() {
        return Err(bad_params("No valid peers were specified"));
    }
    let change = move |session: &mut Session, torrent: &TorrentView| {
        let added = peers.iter().filter(|peer| session.connect_peer(torrent.id, &peer.endpoint())).count();
        (torrent.id.to_string(), json!({"added": added, "failed": count - added}))
    };
    let results = change_each(context, request.text("hashes"), change).await?;
    Ok(Value::Object(Map::from_iter(results)).into())
}

#[cfg(test)]
mod tests {
    use mr_core::TrackerStatus;

    use super::{TrackerEdit, known_seeds, parse_trackers, parse_web_seed};
    use crate::api::ApiError;
    use crate::api::torrents::testing::torrent;

    fn bad_params<T>(text: &str) -> Result<T, ApiError> {
        Err(ApiError::BadParams(text.to_owned()))
    }

    fn conflict<T>(text: &str) -> Result<T, ApiError> {
        Err(ApiError::Conflict(text.to_owned()))
    }

    #[test]
    fn empty_lines_part_tiers() {
        let trackers = parse_trackers("http://t1/a\n\nhttp://t2/b\r\nudp://T3:80\n not a url \n\n\nx");
        let trackers: Vec<_> = trackers.iter().map(|tracker| (tracker.url.as_str(), tracker.tier)).collect();
        assert_eq!(trackers, [("http://t1/a", 0), ("http://t2/b", 1), ("udp://T3:80", 1), ("not a url", 1), ("x", 3)]);
    }

    fn edited(url: &str, new_url: Option<&str>, tier: Option<&str>) -> Result<Option<String>, ApiError> {
        let trackers = [("http://t1/a", 0), ("http://t2/b", 1), ("udp://T3:80", 1), ("not a url", 1)];
        let trackers = trackers.map(|(url, tier)| TrackerStatus { url: url.to_owned(), tier, ..Default::default() });
        let own = |text: Option<&str>| text.map(str::to_owned);
        let edit = TrackerEdit { url: url.to_owned(), new_url: own(new_url), new_tier: own(tier) };
        let show = |tracker: &mr_engine::TrackerSpec| format!("{} {}", tracker.url, tracker.tier);
        Ok(edit.apply(&trackers)?.map(|trackers| trackers.iter().map(show).collect::<Vec<_>>().join(", ")))
    }

    #[test]
    fn trackers_are_edited_in_place() {
        let t1 = "http://t1/a";
        for (url, new_url, tier, expected) in [
            (t1, Some("HTTP://New/a b"), None, "http://new/a b 0, http://t2/b 1, udp://T3:80 1, not a url 1"),
            ("http://t2/b", None, Some("5"), "http://t1/a 0, http://t2/b 5, udp://T3:80 1, not a url 1"),
            // Upstream compares hosts without regard to case and leaves the old spelling.
            ("udp://t3:80", Some("udp://t3:80"), Some("0"), "http://t1/a 0, http://t2/b 1, udp://T3:80 0, not a url 1"),
            ("not a url", Some("x"), None, "http://t1/a 0, http://t2/b 1, udp://T3:80 1, x 1"),
        ] {
            assert_eq!(edited(url, new_url, tier), Ok(Some(expected.to_owned())), "{url}");
        }
        assert_eq!(edited(t1, Some(t1), None), Ok(None));
        assert_eq!(edited("http://t2/b", None, Some("1")), Ok(None));
        for (new_url, tier, error) in [
            (None, None, "Must specify at least one of [newUrl, tier]"),
            (None, Some("x"), "tier must be an integer"),
            (None, Some("256"), "tier must be between 0 and 255"),
            (None, Some("-1"), "tier must be between 0 and 255"),
            (Some(""), None, "New tracker URL is invalid"),
            (Some("http://a:99999/"), None, "New tracker URL is invalid"),
        ] {
            assert_eq!(edited(t1, new_url, tier), bad_params(error));
        }
        assert_eq!(edited(t1, Some("http://t2/b"), None), conflict("New tracker URL already exists"));
        assert_eq!(edited("nope", Some("http://q/"), None), conflict("Tracker not found"));
    }

    #[test]
    fn web_seeds() {
        let parse = |text| parse_web_seed(text).map(|url| url.to_string());
        assert_eq!(parse("http%3A%2F%2FHost%2Fa%2520b"), Ok("http://host/a b".to_owned()));
        assert_eq!(parse("http://host/a%20b"), bad_params("\"http://host/a b\" is not a valid URL"));
        for text in ["nope", "gopher://x/y"] {
            assert_eq!(parse(text), bad_params("URL scheme must be one of [http, https, ftp]"));
        }
        let mut torrent = torrent("a");
        let seed = "http://host/a%20b".to_owned();
        torrent.url_seeds = [seed.clone(), "http://host/c".to_owned()].into();
        // The engine only finds a seed by the text that it was given.
        assert_eq!(known_seeds(&torrent, &[parse_web_seed("http://HOST/a%2520b").unwrap()]), [seed]);
    }
}
