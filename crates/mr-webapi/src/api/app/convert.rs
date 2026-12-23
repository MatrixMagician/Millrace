//! JSON values read as `QVariant` converts them.

use mr_config::{Utf8PathBuf, clean_path};
use serde_json::Value;

use crate::api::parse;

pub fn to_bool(value: &Value) -> bool {
    match value {
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64() != Some(0.0),
        Value::String(text) => !(text.is_empty() || text == "0" || text.eq_ignore_ascii_case("false")),
        _ => false,
    }
}

/// `None` where `QVariant::toInt` reports a failure. A larger number wraps around.
pub fn try_int(value: &Value) -> Option<i32> {
    match value {
        Value::String(text) => parse::int(text),
        value => try_long(value).map(wrapping_int),
    }
}

pub fn wrapping_int(number: i64) -> i32 {
    number as i32
}

pub fn to_int(value: &Value) -> i32 {
    try_int(value).unwrap_or(0)
}

fn try_long(value: &Value) -> Option<i64> {
    match value {
        Value::Bool(value) => Some((*value).into()),
        Value::Number(number) => number.as_i64().or_else(|| number.as_f64().map(|number| number.round() as i64)),
        Value::String(text) => parse::long(text),
        _ => None,
    }
}

pub fn to_long(value: &Value) -> i64 {
    try_long(value).unwrap_or(0)
}

/// A larger number wraps around here too.
pub fn to_port(value: &Value) -> u16 {
    to_long(value) as u16
}

pub fn to_double(value: &Value) -> f64 {
    match value {
        Value::Bool(value) => f64::from(u8::from(*value)),
        Value::Number(number) => number.as_f64().unwrap_or(0.0),
        Value::String(text) => parse::double(text).unwrap_or(0.0),
        _ => 0.0,
    }
}

pub fn to_text(value: &Value) -> String {
    match value {
        Value::Bool(value) => value.to_string(),
        Value::Number(number) => match (number.as_i64(), number.as_f64()) {
            (Some(number), _) => number.to_string(),
            (None, number) => number.unwrap_or(0.0).to_string(),
        },
        Value::String(text) => text.clone(),
        _ => String::new(),
    }
}

pub fn to_path(value: &Value) -> Utf8PathBuf {
    clean_path(&to_text(value))
}

pub fn to_lines(value: &Value) -> Vec<String> {
    to_text(value).split('\n').map(str::to_owned).collect()
}
