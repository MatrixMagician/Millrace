//! Generates the section 7 checklists. Each file is a pure function of the upstream tree and
//! docs/parity/coverage.toml, so `--check` can prove that it is current.

mod extract;

use std::collections::BTreeSet;
use std::fmt::Write;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;

use crate::upstream::{TAG, repo_root};

/// The oldest and newest libtorrent the inventory compares. Debian trixie ships 2.0.11.
const LIBTORRENT_2_0: i64 = 20011;
const LIBTORRENT_2_1: i64 = 20103;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    pub detail: String,
}

impl Item {
    fn new(id: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            detail: detail.into(),
        }
    }
}

struct Checklist {
    number: &'static str,
    slug: &'static str,
    title: &'static str,
    extract: fn(&extract::Source) -> Result<Vec<Item>>,
}

const CHECKLISTS: &[Checklist] = &[
    Checklist {
        number: "7.1",
        slug: "web-api",
        title: "Web API actions and parameters",
        extract: extract::web_api,
    },
    Checklist {
        number: "7.2",
        slug: "preferences",
        title: "Preference keys",
        extract: extract::preferences,
    },
    Checklist {
        number: "7.3",
        slug: "session-settings",
        title: "Session settings and settings_pack fields",
        extract: extract::session_settings,
    },
    Checklist {
        number: "7.4",
        slug: "command-line",
        title: "Command-line options and environment variables",
        extract: extract::command_line,
    },
    Checklist {
        number: "7.5",
        slug: "profile",
        title: "Profile files and keys",
        extract: extract::profile,
    },
    Checklist {
        number: "7.6",
        slug: "signals-and-lua",
        title: "Session signals and Lua API",
        extract: extract::signals_and_lua,
    },
    Checklist {
        number: "7.7",
        slug: "rss-and-search",
        title: "RSS rule fields and search plugin files",
        extract: extract::rss_and_search,
    },
    Checklist {
        number: "7.8",
        slug: "changelog",
        title: "Changelog features since 5.0",
        extract: extract::changelog,
    },
    Checklist {
        number: "7.9",
        slug: "gui",
        title: "GUI widgets, actions and columns",
        extract: extract::gui,
    },
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Coverage {
    #[serde(default)]
    covered: Vec<Covered>,
    #[serde(default)]
    excluded: Vec<Excluded>,
}

/// `items` is `<checklist>/<item id>`, with an optional trailing `*`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Covered {
    items: String,
    by: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Excluded {
    items: String,
    deviation: String,
}

enum Status<'a> {
    Open,
    Covered(&'a str),
    Excluded(&'a str),
}

impl Coverage {
    fn status(&self, key: &str) -> Status<'_> {
        if let Some(rule) = self.excluded.iter().find(|rule| matches(&rule.items, key)) {
            return Status::Excluded(&rule.deviation);
        }
        match self.covered.iter().find(|rule| matches(&rule.items, key)) {
            Some(rule) => Status::Covered(&rule.by),
            None => Status::Open,
        }
    }

    fn patterns(&self) -> impl Iterator<Item = &str> {
        let covered = self.covered.iter().map(|rule| rule.items.as_str());
        covered.chain(self.excluded.iter().map(|rule| rule.items.as_str()))
    }
}

fn matches(pattern: &str, key: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(prefix) => key.starts_with(prefix),
        None => pattern == key,
    }
}

pub fn run(upstream: &Path, check: bool) -> Result<()> {
    let directory = repo_root().join("docs/parity");
    let coverage = fs::read_to_string(directory.join("coverage.toml"))
        .context("reading docs/parity/coverage.toml")?;
    let coverage: Coverage = toml::from_str(&coverage)?;

    let mut keys = BTreeSet::new();
    let mut files = Vec::new();
    let mut summary =
        String::from("| Checklist | Items | Covered | Excluded | Open |\n|---|---|---|---|---|\n");
    for list in CHECKLISTS {
        let items = items(list, upstream)?;
        let name = format!("{}-{}.md", list.number, list.slug);
        let (mut covered, mut excluded) = (0, 0);
        let mut lines = String::new();
        for item in &items {
            let key = format!("{}/{}", list.number, item.id);
            let (mark, status) = match coverage.status(&key) {
                Status::Open => (" ", String::new()),
                Status::Covered(by) => {
                    covered += 1;
                    ("x", format!(" Covered by {by}."))
                }
                Status::Excluded(deviation) => {
                    excluded += 1;
                    ("x", format!(" Excluded by {deviation}."))
                }
            };
            let detail = if item.detail.is_empty() {
                String::new()
            } else {
                format!(" {}.", item.detail)
            };
            writeln!(lines, "- [{mark}] `{}`{detail}{status}", item.id)?;
            ensure!(keys.insert(key), "{} lists {} twice", list.number, item.id);
        }
        let total = items.len();
        let open = total - covered - excluded;
        writeln!(
            summary,
            "| [{} {}]({name}) | {total} | {covered} | {excluded} | {open} |",
            list.number, list.title
        )?;
        files.push((
            name,
            format!("# {} {}\n\nGenerated by `cargo xtask inventory` from upstream `{TAG}`. Do not edit.\n\n{total} items, {covered} covered, {excluded} excluded, {open} open.\n\n{lines}", list.number, list.title),
        ));
    }
    if let Some(pattern) = coverage
        .patterns()
        .find(|pattern| !keys.iter().any(|key| matches(pattern, key)))
    {
        bail!("coverage.toml pattern {pattern:?} matches no item");
    }
    files.push((
        "README.md".to_owned(),
        format!("# Parity checklists\n\nGenerated by `cargo xtask inventory` from upstream `{TAG}`. Do not edit. Record tests and exclusions in `coverage.toml`.\n\n{summary}"),
    ));

    for (name, text) in files {
        let path = directory.join(&name);
        if check {
            ensure!(
                fs::read_to_string(&path).unwrap_or_default() == text,
                "docs/parity/{name} is out of date, run `cargo xtask inventory`"
            );
        } else {
            fs::write(path, text)?;
        }
    }
    print!("{summary}");
    Ok(())
}

/// Items on either libtorrent line, with the ones that need 2.1 marked.
fn items(list: &Checklist, upstream: &Path) -> Result<Vec<Item>> {
    let extract = |libtorrent| {
        (list.extract)(&extract::Source {
            root: upstream,
            libtorrent,
        })
        .with_context(|| format!("extracting checklist {}", list.number))
    };
    let old = extract(LIBTORRENT_2_0)?;
    let mut items = extract(LIBTORRENT_2_1)?;
    ensure!(!items.is_empty(), "checklist {} is empty", list.number);
    for item in &mut items {
        if !old.iter().any(|candidate| candidate.id == item.id) {
            let separator = if item.detail.is_empty() { "" } else { ", " };
            write!(item.detail, "{separator}not in libtorrent 2.0.11")?;
        }
    }
    let missing = old
        .iter()
        .find(|item| !items.iter().any(|other| other.id == item.id));
    ensure!(
        missing.is_none(),
        "{missing:?} exists only on libtorrent 2.0"
    );
    Ok(items)
}
