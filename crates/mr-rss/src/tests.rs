//! Compares the parser with what upstream made of the same feeds, from the recordings in `tests/parity`.

use std::fs;
use std::path::{Path, PathBuf};

use mr_config::{NestedHash, SettingsStore, Utf8PathBuf};
use mr_core::{Log, pretty_json};
use serde_json::Value;

use crate::article::key;
use crate::date::Date;
use crate::parser::{Channel, Parsed, parse};
use crate::state::{Config, State};
use crate::{Rule, load, to_file};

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
    parse_at(name, Date::now())
}

fn parse_at(name: &str, now: Date) -> Parsed {
    let data = fs::read(parity().join("fixtures/feeds").join(name).with_extension("xml")).unwrap();
    // The server of the scenarios puts its address in, too.
    let data = String::from_utf8(data).map_or_else(
        |error| error.into_bytes(),
        |text| text.replace("{world}", "http://127.0.0.1:{world_port}").into_bytes(),
    );
    parse(&data, Channel::default(), now)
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

/// Otherwise the order of the articles would depend on how long the parser takes.
#[test]
fn unreadable_dates_in_one_feed_are_the_same() {
    let now = Date::now().plus_days(-3);
    let wrong = recorded("rss-dates", "dates that cannot be read, so the time of the download stands in");
    let titles = wrong["atom-wrong-dates"].as_array().unwrap();
    let articles = parse_at("atom-wrong-dates", now).articles;
    let articles = articles.iter().filter(|article| titles.iter().any(|title| article.text(key::TITLE) == title));
    let dates: Vec<_> = articles.filter_map(|article| article.date).collect();
    assert!(dates.len() > 1, "only {} dates", dates.len());
    assert!(dates.iter().all(|date| *date == now), "{dates:?}");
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
fn rules_files_are_those_of_qt() {
    let file = fs::read(parity().join("fixtures/old-rss/exported.rssrules")).unwrap();
    let read = |data: &[u8]| -> Vec<Rule> {
        NestedHash::from_file(data).unwrap().0.values().filter_map(Rule::from_old).collect()
    };
    let rules = read(&file);
    let names: Vec<_> = rules.iter().map(|rule| rule.name.as_str()).collect();
    assert_eq!(names, ["Full \u{e9}", "Offset", "Plain"]);
    let full = &rules[0];
    assert_eq!((full.must_contain.as_str(), full.must_not_contain.as_str()), ("one|two", "three"));
    assert_eq!(full.feeds, ["http://a.example/1.xml", "http://b.example/2.xml"]);
    assert!(full.is_enabled && full.uses_regex);
    assert_eq!((full.add.stopped, full.add.auto_tmm, full.ignore_days), (Some(false), Some(false), 3));
    assert_eq!((full.add.category.as_str(), full.add.save_path.as_str()), ("old", "/rules/full"));
    let dates: Vec<_> = rules.iter().map(|rule| rule.last_match.map(|date| date.to_string())).collect();
    let date = Some("01 Dec 2026 10:00:01 +0000".to_owned());
    // Qt loses the offset of two hours when it writes the second one.
    assert_eq!(dates, [date.clone(), date, None]);

    let written = NestedHash::to_file(&rules.iter().map(|rule| (rule.name.clone(), rule.to_old())).collect());
    assert_eq!(read(&written), rules);
    // Qt writes the rules in any order, but all fields of the first and the last one are there.
    assert_eq!(NestedHash::from_file(&written).unwrap().0["Plain"], NestedHash::from_file(&file).unwrap().0["Plain"]);
    if let Some(copy) = std::env::var_os("MR_RULES_FILE") {
        fs::write(copy, &written).unwrap();
    }

    for data in [&b""[..], &file[..file.len() - 1], b"{\"a\": {}}"] {
        assert!(NestedHash::from_file(data).is_none());
    }
    assert!(NestedHash::from_file(&[0; 4]).unwrap().0.is_empty());
}

/// `fixtures/rss-profile` is what upstream 5.3.1 wrote after feeds and rules were added over its Web API.
#[test]
fn feeds_and_rules_are_written_as_upstream_does() {
    let folder = Utf8PathBuf::from_path_buf(parity().join("fixtures/rss-profile")).unwrap();
    let settings = SettingsStore::peek(folder.join("no-settings")).unwrap();
    let log = Log::default();
    let mut state = State::new(Config::read(&settings));
    assert!(!load::feeds(&mut state, &folder.join("feeds.json"), &settings, &log), "nothing to upgrade");
    load::rules(&mut state, &folder.join("download_rules.json"), &folder.join("no-old-rules"), &log);
    assert!(log.since(None).is_empty());

    let feeds: Vec<_> = state.feeds().map(|(path, feed)| (path.to_owned(), feed.url.clone())).collect();
    let expected =
        [("News\\\u{c4}lter\\First", "http://127.0.0.1:9/a.xml"), ("Second", "http://127.0.0.1:9/b.xml?x=1&y=2")];
    assert_eq!(feeds, expected.map(|(path, url)| (path.to_owned(), url.to_owned())));
    let full = state.rule("full \u{e9}").unwrap();
    assert!(!full.is_enabled && full.uses_regex);
    assert_eq!((full.priority, full.ignore_days, full.add.stopped), (3, 4, Some(true)));

    for (name, ours) in [("feeds.json", state.items_json(false)), ("download_rules.json", state.rules_json())] {
        // Qt breaks the line in an empty list. Everything else, such as the order, has to be the same.
        let theirs: Value = serde_json::from_slice(&fs::read(folder.join(name)).unwrap()).unwrap();
        let [ours, theirs] = [to_file(ours), pretty_json(&theirs)].map(|text| String::from_utf8(text).unwrap());
        assert_eq!(ours, theirs, "{name}");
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
