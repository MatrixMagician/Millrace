use mr_config::{Utf8PathBuf, clean_path};
use serde_json::{Map, Value, json};

use crate::{ShareLimitAction, ShareLimits, ShareLimitsMode};

/// Where incomplete torrents of a category go. An empty path means a path derived from the category.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DownloadPathOption {
    Disabled,
    Enabled(Utf8PathBuf),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CategoryOptions {
    pub save_path: Utf8PathBuf,
    /// `None` follows the parent category, then the session.
    pub download_path: Option<DownloadPathOption>,
    pub share_limits: ShareLimits,
}

impl CategoryOptions {
    pub fn from_json(json: &Map<String, Value>) -> Self {
        let text = |key| json.get(key).and_then(Value::as_str).unwrap_or_default();
        let defaults = ShareLimits::default();
        // Qt reads a number as an int only if it has no fraction and fits.
        let minutes = |key| {
            let number = json.get(key).and_then(Value::as_f64).filter(|number| number.fract() == 0.0);
            number.and_then(|number| i32::try_from(number as i64).ok()).unwrap_or(ShareLimits::INHERIT)
        };
        Self {
            save_path: clean_path(text("save_path")),
            download_path: match json.get("download_path") {
                Some(Value::Bool(false)) => Some(DownloadPathOption::Disabled),
                Some(Value::Bool(true)) => Some(DownloadPathOption::Enabled(Utf8PathBuf::new())),
                Some(Value::String(path)) => Some(DownloadPathOption::Enabled(clean_path(path))),
                _ => None,
            },
            share_limits: ShareLimits {
                ratio: json.get("ratio_limit").and_then(Value::as_f64).unwrap_or(defaults.ratio),
                seeding_minutes: minutes("seeding_time_limit"),
                inactive_seeding_minutes: minutes("inactive_seeding_time_limit"),
                mode: ShareLimitsMode::parse(text("share_limits_mode")).unwrap_or_default(),
                action: ShareLimitAction::parse(text("share_limit_action")).unwrap_or_default(),
            },
        }
    }

    pub fn to_json(&self) -> Value {
        let download_path = match &self.download_path {
            None => Value::Null,
            Some(DownloadPathOption::Disabled) => Value::Bool(false),
            Some(DownloadPathOption::Enabled(path)) => Value::String(path.to_string()),
        };
        // In key order, as Qt writes every object.
        json!({
            "download_path": download_path,
            "inactive_seeding_time_limit": self.share_limits.inactive_seeding_minutes,
            "ratio_limit": json_number(self.share_limits.ratio),
            "save_path": self.save_path.as_str(),
            "seeding_time_limit": self.share_limits.seeding_minutes,
            "share_limit_action": self.share_limits.action.as_str(),
            "share_limits_mode": self.share_limits.mode.as_str(),
        })
    }
}

/// Qt writes a double without a fraction as an integer.
pub(crate) fn json_number(number: f64) -> Value {
    if number.fract() == 0.0 && number.abs() < 9e15 { json!(number as i64) } else { json!(number) }
}
