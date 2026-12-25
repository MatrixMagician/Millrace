//! Compares the parser with what upstream made of the same feeds, from the recordings in `tests/parity`.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::article::key;
use crate::date::Date;
use crate::parser::{Channel, Parsed, parse};

fn parity() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/parity")
}

/// The answer to the last step with this note.
fn recorded(scenario: &str, note: &str) -> Value {
    let text = fs::read_to_string(parity().join("recorded/api").join(scenario).with_extension("json")).unwrap();
    let recording: Value = serde_json::from_str(&text).unwrap();
    let steps = recording["steps"].as_array().unwrap();
    steps.iter().rfind(|step| step["note"] == note).unwrap_or_else(|| panic!("no step {note:?}"))["body"].clone()
}

fn parse_fixture(name: &str) -> Parsed {
    let data = fs::read(parity().join("fixtures/feeds").join(name).with_extension("xml")).unwrap();
    // The server of the scenarios puts its address in, too.
    let data = String::from_utf8(data).map_or_else(
        |error| error.into_bytes(),
        |text| text.replace("{world}", "http://127.0.0.1:{world_port}").into_bytes(),
    );
    parse(&data, Channel::default(), Date::now())
}

/// Every article of these feeds has a date that upstream could read.
#[test]
fn articles_are_those_of_upstream() {
    let mut compared = 0;
    for (scenario, note) in [("rss-feeds", "every article"), ("rss-dates", "dates that can")] {
        for (name, feed) in recorded(scenario, note).as_object().unwrap() {
            let articles = feed["articles"].as_array().unwrap();
            if name == "missing" {
                continue;
            }
            let parsed = parse_fixture(name);
            assert_eq!(parsed.channel.title, feed["title"], "{name}");
            assert_eq!(parsed.channel.last_build_date, feed["lastBuildDate"], "{name}");
            assert_eq!(parsed.error.is_some(), feed["hasError"], "{name}: {:?}", parsed.error);
            assert_eq!(parsed.articles.len(), articles.len(), "{name}");
            for article in parsed.articles {
                let expected = articles.iter().find(|other| other["id"] == article.text(key::ID));
                assert_eq!(Some(&article.to_json()), expected, "{name}");
                compared += 1;
            }
        }
    }
    assert!(compared > 40, "only {compared} articles");
}

#[test]
fn a_damaged_feed_ends_where_it_does_upstream() {
    for (name, titles) in recorded("rss-damaged", "the articles before the damage").as_object().unwrap() {
        let mut ours: Vec<_> =
            parse_fixture(name).articles.iter().map(|article| article.text(key::TITLE).to_owned()).collect();
        let mut theirs: Vec<_> =
            titles.as_array().unwrap().iter().map(|title| title.as_str().unwrap().to_owned()).collect();
        ours.sort();
        theirs.sort();
        assert_eq!(ours, theirs, "{name}");
    }
}

#[test]
fn an_error_has_its_place() {
    let error = parse_fixture("broken").error.unwrap();
    let log = recorded("rss-feeds", "what the log says").to_string();
    assert!(log.contains(&format!("broken.xml'. Reason: {error}")), "{error}");
    assert_eq!(parse_fixture("page").error.unwrap(), "Invalid RSS feed.");
}

#[test]
fn unreadable_dates_become_the_time_of_the_download() {
    let wrong = recorded("rss-dates", "dates that cannot be read, so the time of the download stands in");
    let mut compared = 0;
    for name in ["rss-wrong-dates", "atom-wrong-dates"] {
        for title in wrong[name].as_array().unwrap() {
            let parsed = parse_fixture(name);
            let article = parsed.articles.iter().find(|article| article.text(key::TITLE) == title).unwrap();
            // The feed fills in the time where the parser leaves it open.
            let is_recent = article.date.is_none_or(|date| date.plus_days(1) > Date::now());
            assert!(is_recent, "{title} was read as {:?}", article.date);
            compared += 1;
        }
    }
    assert!(compared > 10, "only {compared} dates");
}

#[test]
fn dates_of_rules_are_those_of_upstream() {
    let rules = recorded("rss-dates", "the dates of rules");
    for (text, rule) in rules.as_object().unwrap() {
        let ours = Date::from_rfc2822(text).map(|date| date.to_string()).unwrap_or_default();
        assert_eq!(ours, rule["lastMatch"], "{text}");
    }
}

#[test]
fn an_unchanged_feed_has_no_articles() {
    let Parsed { channel, articles, .. } = parse_fixture("rss");
    assert_eq!(articles.len(), 6);
    let data = fs::read(parity().join("fixtures/feeds/rss.xml")).unwrap();
    let again = parse(&data, channel.clone(), Date::now());
    assert_eq!((again.articles.len(), again.error, again.channel), (0, None, channel));
}
