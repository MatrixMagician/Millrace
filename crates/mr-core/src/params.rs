use std::collections::BTreeSet;

use mr_config::{Setting, Utf8PathBuf, Value};
use mr_engine::AddParams;

use crate::Tag;

/// Defines an enum that files and settings hold by the names Qt gives it.
macro_rules! named_enum {
    ($(#[$meta:meta])* $name:ident, default $default:ident: $($variant:ident = $value:literal),+ $(,)?) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum $name {
            $($variant = $value),+
        }

        impl $name {
            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => stringify!($variant)),+
                }
            }

            pub fn parse(text: &str) -> Option<Self> {
                match text {
                    $(stringify!($variant) => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::$default
            }
        }

        impl Setting for $name {
            fn from_value(value: &Value) -> Option<Self> {
                String::from_value(value).and_then(|text| Self::parse(&text))
            }

            fn to_value(&self) -> Value {
                Value::String(self.as_str().to_owned())
            }
        }
    };
}

named_enum! { ContentLayout, default Original: Original = 0, Subfolder = 1, NoSubfolder = 2 }
named_enum! {
    /// When to delete a torrent file that was added.
    AutoDelete, default Never: Never = 0, IfAdded = 1, Always = 2
}
named_enum! { StopCondition, default None: None = 0, MetadataReceived = 1, FilesChecked = 2 }
named_enum! { ShareLimitAction, default Default: Default = -1, Stop = 0, Remove = 1, EnableSuperSeeding = 2, RemoveWithContent = 3 }
named_enum! { ShareLimitsMode, default Default: Default = -1, MatchAny = 0, MatchAll = 1 }
named_enum! {
    /// When the schedule applies.
    ScheduleDays, default EveryDay:
        EveryDay = 0, Weekday = 1, Weekend = 2, Monday = 3, Tuesday = 4, Wednesday = 5, Thursday = 6, Friday = 7,
        Saturday = 8, Sunday = 9
}

/// Whether queueing limits apply to a torrent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OperatingMode {
    #[default]
    AutoManaged,
    Forced,
}

/// -1 means no limit and -2 means the limit of the category or of the session.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShareLimits {
    pub ratio: f64,
    pub seeding_minutes: i32,
    pub inactive_seeding_minutes: i32,
    pub mode: ShareLimitsMode,
    pub action: ShareLimitAction,
}

impl ShareLimits {
    pub const INHERIT: i32 = -2;
    pub const UNLIMITED: i32 = -1;

    /// Takes from `other` what these leave open.
    pub(crate) fn or(self, other: Self) -> Self {
        let pick = |own: i32, other: i32| if own == Self::INHERIT { other } else { own };
        Self {
            ratio: if self.ratio == f64::from(Self::INHERIT) { other.ratio } else { self.ratio },
            seeding_minutes: pick(self.seeding_minutes, other.seeding_minutes),
            inactive_seeding_minutes: pick(self.inactive_seeding_minutes, other.inactive_seeding_minutes),
            mode: if self.mode == ShareLimitsMode::Default { other.mode } else { self.mode },
            action: if self.action == ShareLimitAction::Default { other.action } else { self.action },
        }
    }
}

impl Default for ShareLimits {
    fn default() -> Self {
        Self {
            ratio: f64::from(Self::INHERIT),
            seeding_minutes: Self::INHERIT,
            inactive_seeding_minutes: Self::INHERIT,
            mode: ShareLimitsMode::Default,
            action: ShareLimitAction::Default,
        }
    }
}

/// PEM text, empty when unset.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SslParameters {
    pub certificate: Vec<u8>,
    pub private_key: Vec<u8>,
    pub dh_params: Vec<u8>,
}

impl SslParameters {
    pub(crate) fn is_complete(&self) -> bool {
        [&self.certificate, &self.private_key, &self.dh_params].iter().all(|text| !text.is_empty())
    }
}

/// Everything the session keeps about a torrent between runs.
#[derive(Clone)]
pub struct TorrentParams {
    pub engine: AddParams,
    pub name: String,
    pub category: String,
    pub tags: BTreeSet<Tag>,
    /// Empty paths follow the category. They are unused with `auto_tmm`.
    pub save_path: Utf8PathBuf,
    pub download_path: Utf8PathBuf,
    pub comment: String,
    pub content_layout: ContentLayout,
    pub operating_mode: OperatingMode,
    pub auto_tmm: bool,
    pub first_last_piece_priority: bool,
    /// The torrent was complete once, even if it is not now.
    pub finished: bool,
    pub stopped: bool,
    pub stop_condition: StopCondition,
    pub share_limits: ShareLimits,
    pub ssl: SslParameters,
}

impl TorrentParams {
    pub fn new(engine: AddParams) -> Self {
        Self {
            engine,
            name: String::new(),
            category: String::new(),
            tags: BTreeSet::new(),
            save_path: Utf8PathBuf::new(),
            download_path: Utf8PathBuf::new(),
            comment: String::new(),
            content_layout: ContentLayout::default(),
            operating_mode: OperatingMode::default(),
            auto_tmm: false,
            first_last_piece_priority: false,
            finished: false,
            stopped: false,
            stop_condition: StopCondition::default(),
            share_limits: ShareLimits::default(),
            ssl: SslParameters::default(),
        }
    }
}
