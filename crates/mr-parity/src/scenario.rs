use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::str::FromStr;
use std::time::Duration;

use anyhow::{Context, Error, Result, bail};
use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    /// What the scenario shows.
    pub about: String,
    /// Settings besides those that every scenario has, for example `"WebUI/BanDuration": "2"`.
    #[serde(default)]
    pub settings: BTreeMap<String, String>,
    /// Further settings files by their suffix, such as `"-rss"`. The value is a file in `tests/parity/fixtures`.
    #[serde(default)]
    pub named_settings: BTreeMap<String, String>,
    /// Whether the client `main` logs in before the first step.
    #[serde(default = "yes")]
    pub login: bool,
    /// Another peer, which `{seeder}` names.
    pub seeder: Option<Seeder>,
    pub steps: Vec<Step>,
}

const fn yes() -> bool {
    true
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Seeder {
    /// A file in `tests/parity/fixtures/torrents`, without its extension.
    pub torrent: String,
    /// Bytes per second. 0 means no limit.
    #[serde(default)]
    pub rate: i32,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    #[serde(rename = "do")]
    pub action: Action,
    pub note: Option<String>,
    #[serde(default)]
    pub query: BTreeMap<String, String>,
    /// A value that is not a string is sent as JSON.
    #[serde(default)]
    pub form: BTreeMap<String, Value>,
    /// Uploads. The value is the content, usually `{torrent:v1}`.
    #[serde(default)]
    pub files: BTreeMap<String, String>,
    /// A body that is neither a form nor an upload.
    pub body: Option<String>,
    /// `null` leaves out a header that the client would send.
    #[serde(default)]
    pub headers: BTreeMap<String, Option<String>>,
    /// Every client has its own cookies.
    #[serde(default = "main_client")]
    pub client: String,
    /// Where the program listens, if that is not where it started.
    pub port: Option<String>,
    /// Repeats the request until the JSON pointers have these values.
    #[serde(default)]
    pub until: BTreeMap<String, Value>,
    /// Keeps parts of the answer for later steps. `-1` in a JSON pointer is the last item, and `header:` names a header.
    #[serde(default)]
    pub capture: BTreeMap<String, String>,
    /// Records only these fields of the objects in a list. For steps that show which objects an answer has.
    #[serde(default)]
    pub pick: Vec<String>,
    /// The answer is not recorded, only used.
    #[serde(default)]
    pub silent: bool,
    /// A transfer runs, so amounts are volatile as well.
    #[serde(default)]
    pub in_transit: bool,
}

fn main_client() -> String {
    "main".to_owned()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Action {
    /// A path that does not start with a slash is an action of the Web API.
    Request {
        method: String,
        path: String,
    },
    /// Sends the body as it is. The answers are as many as the number says.
    Raw(usize),
    Sleep(Duration),
    /// Waits until the program has ended, then starts it again.
    #[default]
    Restart,
}

impl FromStr for Action {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self> {
        let (word, rest) = text.split_once(' ').unwrap_or((text, ""));
        Ok(match word {
            "raw" => Self::Raw(if rest.is_empty() { 1 } else { rest.parse()? }),
            "sleep" => Self::Sleep(Duration::from_millis(rest.parse()?)),
            "restart" => Self::Restart,
            _ if rest.is_empty() => bail!("unknown action {text:?}"),
            _ => Self::Request { method: word.to_owned(), path: rest.to_owned() },
        })
    }
}

impl<'de> Deserialize<'de> for Action {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        String::deserialize(deserializer)?.parse().map_err(serde::de::Error::custom)
    }
}

impl std::fmt::Display for Action {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Request { method, path } => write!(formatter, "{method} {path}"),
            Self::Raw(_) => write!(formatter, "raw"),
            Self::Sleep(time) => write!(formatter, "sleep {}", time.as_millis()),
            Self::Restart => write!(formatter, "restart"),
        }
    }
}

impl Action {
    /// The `controller/action` that a request goes to.
    pub fn endpoint(&self) -> Option<&str> {
        let Self::Request { path, .. } = self else { return None };
        let path = path.split('?').next().unwrap_or_default();
        path.strip_prefix("/api/v2/").or_else(|| (!path.starts_with('/')).then_some(path))
    }
}

impl Scenario {
    pub fn load(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path).with_context(|| path.display().to_string())?;
        serde_json::from_str(&text).with_context(|| path.display().to_string())
    }
}
