use std::collections::BTreeSet;

use serde_json::Value;

/// One line for every place where two transcripts differ, with its JSON path.
pub fn differences(recorded: &Value, actual: &Value) -> Vec<String> {
    let mut found = Vec::new();
    let steps = |transcript: &Value| transcript["steps"].as_array().cloned().unwrap_or_default();
    let (before, now) = (steps(recorded), steps(actual));
    for (index, (step, answer)) in before.iter().zip(&now).enumerate() {
        let note = step["note"].as_str().map(|note| format!(" ({note})")).unwrap_or_default();
        let place = format!("step {index}, {}{note}: ", step["do"].as_str().unwrap_or_default());
        compare(step, answer, &place, "", &mut found);
    }
    let end = actual["error"].as_str().map(|error| format!(" The replay ended early: {error}")).unwrap_or_default();
    if before.len() != now.len() || !end.is_empty() {
        found.push(format!("{} answers are recorded, and there are {}.{end}", before.len(), now.len()));
    }
    found
}

fn compare(recorded: &Value, actual: &Value, place: &str, path: &str, found: &mut Vec<String>) {
    match (recorded, actual) {
        (Value::Object(before), Value::Object(now)) => {
            for name in before.keys().chain(now.keys()).collect::<BTreeSet<_>>() {
                let path = format!("{path}/{}", name.replace('~', "~0").replace('/', "~1"));
                pair(before.get(name), now.get(name), place, &path, found);
            }
        }
        (Value::Array(before), Value::Array(now)) => {
            for index in 0..before.len().max(now.len()) {
                pair(before.get(index), now.get(index), place, &format!("{path}/{index}"), found);
            }
        }
        _ if recorded == actual => {}
        _ => {
            found.push(format!("{place}{path} is {}, upstream has {}", describe(actual), describe(recorded)));
        }
    }
}

fn pair(recorded: Option<&Value>, actual: Option<&Value>, place: &str, path: &str, found: &mut Vec<String>) {
    match (recorded, actual) {
        (Some(before), Some(now)) => compare(before, now, place, path, found),
        (Some(before), None) => found.push(format!("{place}{path} is missing, upstream has {}", describe(before))),
        (None, Some(now)) => found.push(format!("{place}{path} is {}, upstream has no such value", describe(now))),
        (None, None) => {}
    }
}

fn describe(value: &Value) -> String {
    let kind = match value {
        Value::Null => return "null".to_owned(),
        Value::Bool(_) => "",
        Value::Number(number) if number.is_f64() => "the fraction ",
        Value::Number(_) => "the integer ",
        Value::String(_) => "the text ",
        Value::Array(_) => "the list ",
        Value::Object(_) => "the object ",
    };
    let text = value.to_string();
    let short: String = text.chars().take(300).collect();
    format!("{kind}{short}{}", if short.len() < text.len() { "..." } else { "" })
}

#[cfg(test)]
mod tests {
    use anyhow::Result;
    use serde_json::json;

    use super::*;

    /// Damages a real recording in three ways, and expects exactly one line for each.
    #[test]
    fn every_kind_of_difference_is_found() -> Result<()> {
        let recorded: Value =
            serde_json::from_str(include_str!("../../../tests/parity/recorded/api/torrents-add-files.json"))?;
        assert_eq!(differences(&recorded, &recorded), [""; 0]);

        let mut actual = recorded.clone();
        let torrent = &mut actual["steps"][5]["body"][0];
        torrent["ratio_limit"] = json!(-1);
        torrent["progress"] = json!(0.0);
        torrent.as_object_mut().map(|fields| fields.remove("magnet_uri"));
        let found = differences(&recorded, &actual);
        assert_eq!(found.len(), 3, "{found:#?}");
        let step = "step 5, GET torrents/info (added in the background): /body/0/";
        assert!(found[0].starts_with(&format!("{step}magnet_uri is missing, upstream has the text \"magnet:?")));
        assert_eq!(found[1], format!("{step}progress is the fraction 0.0, upstream has the integer 0"));
        assert_eq!(found[2], format!("{step}ratio_limit is the integer -1, upstream has the integer -2"));

        let short = json!({"steps": [recorded["steps"][0]], "error": "connection refused"});
        let end = "14 answers are recorded, and there are 1. The replay ended early: connection refused";
        assert_eq!(differences(&recorded, &short), [end]);
        Ok(())
    }
}
