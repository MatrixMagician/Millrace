//! Compares `Settings` with recordings of Qt's own `QSettings`.
//! `tests/oracles/qsettings` in the repository root regenerates the recordings.

use std::collections::{BTreeMap, BTreeSet};

use mr_config::{Settings, Value, Variant};
use serde_json::{Value as Json, json};

const WRITTEN: &[u8] = include_bytes!("corpus/written.conf");
const WRITTEN_JSON: &str = include_str!("corpus/written.json");
const READ: &str = include_str!("corpus/read.jsonl");

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap()).collect()
}

fn describe(value: &Value) -> Json {
    match value {
        Value::Invalid => json!({"type": "invalid"}),
        Value::String(text) => json!({"type": "string", "value": text}),
        Value::Bytes(bytes) => json!({"type": "bytes", "hex": hex(bytes)}),
        Value::List(items) => {
            json!({"type": "list", "items": items.iter().map(describe).collect::<Vec<_>>()})
        }
        Value::Variant(Variant::IntegerHash(hash)) => {
            let entries: BTreeMap<_, _> = hash.iter().map(|(key, value)| (key, value.to_string())).collect();
            json!({"type": "hash", "entries": entries})
        }
        // The recording names only the type of these.
        Value::Opaque(_)
        | Value::Variant(Variant::UShort(_) | Variant::Time(_) | Variant::TextMap(_) | Variant::MixedHash(_)) => {
            json!({"type": "opaque"})
        }
    }
}

/// Drops the Qt type name, which `Value::Opaque` does not model.
fn without_names(mut value: Json) -> Json {
    if value["type"] == "opaque" {
        value.as_object_mut().unwrap().remove("name");
    }
    if let Some(items) = value.get_mut("items").and_then(Json::as_array_mut) {
        for item in items {
            *item = without_names(item.take());
        }
    }
    value
}

fn describe_all(settings: &Settings) -> BTreeMap<String, Json> {
    settings.0.iter().map(|(key, value)| (key.clone(), describe(value))).collect()
}

fn expected(entries: Json) -> BTreeMap<String, Json> {
    let entries: BTreeMap<String, Json> = serde_json::from_value(entries).unwrap();
    entries.into_iter().map(|(key, value)| (key, without_names(value))).collect()
}

#[test]
fn reads_what_qt_wrote() {
    let actual = describe_all(&Settings::parse(WRITTEN));
    let expected = expected(serde_json::from_str(WRITTEN_JSON).unwrap());
    let wrong: Vec<_> = expected
        .iter()
        .filter(|(key, value)| actual.get(*key) != Some(value))
        .map(|(key, value)| format!("{key:?}\n  qt   {value}\n  ours {:?}", actual.get(key).map(Json::to_string)))
        .collect();
    assert!(
        wrong.is_empty(),
        "{} of {} differ:\n{}",
        wrong.len(),
        expected.len(),
        wrong[..wrong.len().min(8)].join("\n")
    );
    assert_eq!(actual.len(), expected.len());
}

/// Qt orders sections and keys by insertion, so the files are compared as sets of lines.
#[test]
fn writes_the_lines_qt_writes() {
    let text = String::from_utf8(Settings::parse(WRITTEN).to_bytes()).unwrap();
    let ours: BTreeSet<&str> = text.lines().collect();
    let qt: BTreeSet<&str> = std::str::from_utf8(WRITTEN).unwrap().lines().collect();
    // Qt iterates a hash in arbitrary order, so those lines may list their entries differently.
    let differing = |a: &BTreeSet<&str>, b: &BTreeSet<&str>| -> Vec<String> {
        a.difference(b).filter(|line| !line.contains("@Variant(")).map(|line| line.to_string()).collect()
    };
    let (missing, extra) = (differing(&qt, &ours), differing(&ours, &qt));
    assert!(
        missing.is_empty() && extra.is_empty(),
        "{} only in Qt: {:#?}\n{} only in ours: {:#?}",
        missing.len(),
        &missing[..missing.len().min(6)],
        extra.len(),
        &extra[..extra.len().min(6)]
    );
}

#[test]
fn survives_a_round_trip() {
    let settings = Settings::parse(WRITTEN);
    assert_eq!(Settings::parse(&settings.to_bytes()), settings);
}

#[test]
fn reads_malformed_input_as_qt_does() {
    let mut wrong = Vec::new();
    let mut total = 0;
    for line in READ.lines() {
        let case: Json = serde_json::from_str(line).unwrap();
        let input = unhex(case["input"].as_str().unwrap());
        let expected = expected(case["entries"].clone());
        let actual = describe_all(&Settings::parse(&input));
        total += 1;
        if actual != expected {
            wrong.push(format!("{:?}\n  qt   {expected:?}\n  ours {actual:?}", String::from_utf8_lossy(&input)));
        }
    }
    assert!(wrong.is_empty(), "{} of {total} differ:\n{}", wrong.len(), wrong[..wrong.len().min(12)].join("\n"));
}

#[test]
fn reads_the_all_time_totals() {
    let settings = Settings::parse(WRITTEN);
    let Some(Value::Variant(Variant::IntegerHash(totals))) = settings.0.get("Stats/AllStats") else {
        panic!("Stats/AllStats is {:?}", settings.0.get("Stats/AllStats"));
    };
    assert_eq!(totals["AlltimeDL"], 123_456_789_012);
    assert_eq!(totals["AlltimeUL"], 987_654_321);
}

/// Upstream wrote these for port 1080, 23:59 and 24:00.
#[test]
fn numbers_and_times_in_binary_come_back_as_written() {
    let text = "[Network]\nProxy\\Port=@Variant(\\0\\0\\0\\x85\\x4\\x38)\n\n[Preferences]\n\
        Scheduler\\end_time=@Variant(\\0\\0\\0\\xf\\x5%q\\xa0)\n\
        Scheduler\\start_time=@Variant(\\0\\0\\0\\xf\\xff\\xff\\xff\\xff)\n";
    let settings = Settings::parse(text.as_bytes());
    assert_eq!(settings.0["Network/Proxy/Port"], Value::Variant(Variant::UShort(1080)));
    assert_eq!(settings.0["Preferences/Scheduler/end_time"], Value::Variant(Variant::Time((23 * 60 + 59) * 60_000)));
    assert_eq!(settings.0["Preferences/Scheduler/start_time"], Value::Variant(Variant::Time(-1)));
    assert_eq!(String::from_utf8(settings.to_bytes()).unwrap(), text);
}

/// Qt wrote this for a `QVariantMap` as qBittorrent kept its categories in before 4.4.
#[test]
fn old_categories_come_back_as_written() {
    let text = r"[BitTorrent]
Session\Categories=@Variant(\0\0\0\b\0\0\0\x4\0\0\0\b\0\x63\0\x61\0\x66\0\xe9\0\0\0\n\0\0\0\x6\0r\0\x65\0l\0\0\0\n\0\x66\0i\0l\0m\0s\0\0\0\n\0\0\0\x16\0/\0\x64\0\x61\0t\0\x61\0/\0\x66\0i\0l\0m\0s\0\0\0\x12\0\x66\0i\0l\0m\0s\0/\0n\0\x65\0w\0\0\0\n\0\0\0\0\0\0\0\b\0n\0u\0l\0l\0\0\0\n\xff\xff\xff\xff)
";
    let settings = Settings::parse(text.as_bytes());
    let expected =
        [("caf\u{e9}", Some("rel")), ("films", Some("/data/films")), ("films/new", Some("")), ("null", None)]
            .map(|(name, path)| (name.to_owned(), path.map(str::to_owned)));
    assert_eq!(settings.0["BitTorrent/Session/Categories"], Value::Variant(Variant::TextMap(expected.into())));
    assert_eq!(String::from_utf8(settings.to_bytes()).unwrap(), text);
}
