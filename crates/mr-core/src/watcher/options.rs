//! The options of watched folders and of RSS rules as JSON. Ported from upstream's `addtorrentparams.cpp`.

use mr_config::{Utf8PathBuf, clean_path};
use serde_json::{Value, json};

use crate::category::json_number;
use crate::{
    AddOptions, ContentLayout, OperatingMode, ShareLimitAction, ShareLimits, ShareLimitsMode, SslParameters,
    StopCondition, Tag,
};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct WatchedFolderOptions {
    /// How to add what the folder holds.
    pub add: AddOptions,
    /// Whether subfolders count too.
    pub recursive: bool,
}

impl WatchedFolderOptions {
    /// Turns automatic management off, so that the path has an effect.
    pub fn save_to(&mut self, path: Utf8PathBuf) {
        self.add.save_path = path;
        self.add.auto_tmm = Some(false);
    }

    /// What is missing or has another type gets its default.
    pub(super) fn from_json(json: &Value) -> Self {
        Self {
            add: AddOptions::from_json(&json["add_torrent_params"]),
            recursive: json["recursive"].as_bool().unwrap_or_default(),
        }
    }

    pub(super) fn to_json(&self) -> Value {
        json!({"add_torrent_params": self.add.to_json(), "recursive": self.recursive})
    }
}

impl AddOptions {
    /// What is missing or has another type gets its default.
    pub fn from_json(json: &Value) -> Self {
        let text = |key: &str| json[key].as_str().unwrap_or_default();
        let given = |key: &str| Some(&json[key]).filter(|value| !value.is_null());
        let flag = |key: &str| given(key).map(|value| value.as_bool().unwrap_or_default());
        let name = |key: &str| given(key).map(|value| value.as_str().unwrap_or_default());
        // Qt reads a number as an int only if it has no fraction and fits.
        let int = |key: &str, default: i32| {
            let number = json[key].as_f64().filter(|number| number.fract() == 0.0);
            number.and_then(|number| i32::try_from(number as i64).ok()).unwrap_or(default)
        };
        let tags = json["tags"].as_array().into_iter().flatten();
        AddOptions {
            category: text("category").to_owned(),
            tags: tags.filter_map(|tag| Tag::new(tag.as_str()?)).collect(),
            save_path: clean_path(text("save_path")),
            use_download_path: flag("use_download_path"),
            download_path: clean_path(text("download_path")),
            forced: text("operating_mode") == "Forced",
            to_queue_top: flag("add_to_top_of_queue"),
            stopped: flag("stopped"),
            stop_condition: name("stop_condition").map(|name| StopCondition::parse(name).unwrap_or_default()),
            // `skip_checking` is the older name.
            seed_mode: json["seed_mode"].as_bool().or(json["skip_checking"].as_bool()).unwrap_or_default(),
            content_layout: name("content_layout").map(|name| ContentLayout::parse(name).unwrap_or_default()),
            auto_tmm: flag("use_auto_tmm"),
            upload_limit: Some(int("upload_limit", -1)).filter(|limit| *limit != -1),
            download_limit: Some(int("download_limit", -1)).filter(|limit| *limit != -1),
            share_limits: ShareLimits {
                ratio: json["ratio_limit"].as_f64().unwrap_or(ShareLimits::INHERIT.into()),
                seeding_minutes: int("seeding_time_limit", ShareLimits::INHERIT),
                inactive_seeding_minutes: int("inactive_seeding_time_limit", ShareLimits::INHERIT),
                mode: ShareLimitsMode::parse(text("share_limits_mode")).unwrap_or_default(),
                action: ShareLimitAction::parse(text("share_limit_action")).unwrap_or_default(),
            },
            ssl: SslParameters {
                certificate: to_latin1(text("ssl_certificate")),
                private_key: to_latin1(text("ssl_private_key")),
                dh_params: to_latin1(text("ssl_dh_params")),
            },
            ..AddOptions::default()
        }
    }

    pub fn to_json(&self) -> Value {
        let options = self;
        let mode = if options.forced { OperatingMode::Forced } else { OperatingMode::AutoManaged };
        let mut json = json!({
            "category": options.category,
            "tags": options.tags.iter().map(Tag::as_str).collect::<Vec<_>>(),
            "save_path": options.save_path.as_str(),
            "download_path": options.download_path.as_str(),
            "operating_mode": format!("{mode:?}"),
            "seed_mode": options.seed_mode,
            "upload_limit": options.upload_limit.unwrap_or(-1),
            "download_limit": options.download_limit.unwrap_or(-1),
            "ratio_limit": json_number(options.share_limits.ratio),
            "seeding_time_limit": options.share_limits.seeding_minutes,
            "inactive_seeding_time_limit": options.share_limits.inactive_seeding_minutes,
            "share_limit_action": options.share_limits.action.as_str(),
            "share_limits_mode": options.share_limits.mode.as_str(),
            "ssl_certificate": from_latin1(&options.ssl.certificate),
            "ssl_private_key": from_latin1(&options.ssl.private_key),
            "ssl_dh_params": from_latin1(&options.ssl.dh_params),
        });
        let optional: [(&str, Option<Value>); 6] = [
            ("add_to_top_of_queue", options.to_queue_top.map(Value::from)),
            ("stopped", options.stopped.map(Value::from)),
            ("stop_condition", options.stop_condition.map(|condition| condition.as_str().into())),
            ("content_layout", options.content_layout.map(|layout| layout.as_str().into())),
            ("use_auto_tmm", options.auto_tmm.map(Value::from)),
            ("use_download_path", options.use_download_path.map(Value::from)),
        ];
        for (key, value) in optional {
            if let Some(value) = value {
                json[key] = value;
            }
        }
        json
    }
}

fn to_latin1(text: &str) -> Vec<u8> {
    text.chars().map(|c| u8::try_from(c).unwrap_or(b'?')).collect()
}

pub(super) fn from_latin1(bytes: &[u8]) -> String {
    bytes.iter().copied().map(char::from).collect()
}
