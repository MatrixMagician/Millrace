//! One parser per checklist. A parser fails when its anchor is gone, never returns a silent blank.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use quick_xml::events::{BytesStart, Event};
use regex::Regex;
use walkdir::WalkDir;

use super::Item;
use crate::preprocess;

pub struct Source<'a> {
    pub root: &'a Path,
    pub libtorrent: i64,
}

impl Source<'_> {
    fn raw(&self, path: &str) -> Result<String> {
        fs::read_to_string(self.root.join(path)).with_context(|| format!("reading {path}"))
    }

    fn code(&self, path: &str) -> Result<String> {
        self.code_for(path, true)
    }

    fn code_for(&self, path: &str, gui: bool) -> Result<String> {
        preprocess::linux(&self.raw(path)?, self.libtorrent, gui).with_context(|| path.to_owned())
    }

    /// Paths below `directory` with `extension`, relative to the tree and sorted.
    fn files(&self, directory: &str, extension: &str) -> Result<Vec<String>> {
        let mut paths = Vec::new();
        for entry in WalkDir::new(self.root.join(directory)).sort_by_file_name() {
            let entry = entry?;
            if entry
                .path()
                .extension()
                .is_some_and(|found| found == extension)
            {
                let path = entry.path().strip_prefix(self.root)?;
                paths.push(path.to_str().context("non-UTF-8 path")?.to_owned());
            }
        }
        Ok(paths)
    }
}

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("literal pattern")
}

/// First capture group of every match, in order, without repeats.
fn captures(pattern: &str, text: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for capture in regex(pattern).captures_iter(text) {
        if !found.iter().any(|known| *known == capture[1]) {
            found.push(capture[1].to_owned());
        }
    }
    found
}

fn between<'t>(text: &'t str, start: &str, end: &str) -> Result<&'t str> {
    let from = text
        .find(start)
        .with_context(|| format!("{start:?} not found"))?;
    let rest = &text[from + start.len()..];
    let to = rest
        .find(end)
        .with_context(|| format!("{end:?} not found after {start:?}"))?;
    Ok(&rest[..to])
}

pub fn web_api(source: &Source) -> Result<Vec<Item>> {
    let table = source.code("src/webui/webapplication.h")?;
    let table = between(&table, "m_allowedMethod =", "};")?;
    let mut post: Vec<String> =
        regex(r#"\{\{u"(\w+)"_s, u"(\w+)"_s\}, Http::HEADER_REQUEST_METHOD_POST\}"#)
            .captures_iter(table)
            .map(|capture| format!("{}/{}", &capture[1], &capture[2]))
            .collect();
    ensure!(
        post.len() == table.matches("HEADER_REQUEST_METHOD_").count(),
        "unparsed m_allowedMethod rows"
    );

    let mut items = Vec::new();
    for header in source.files("src/webui/api", "h")? {
        let Some(name) = header
            .strip_prefix("src/webui/api/")
            .and_then(|name| name.strip_suffix("controller.h"))
        else {
            continue;
        };
        let actions = captures(r"void (\w+)Action\(\);", &source.code(&header)?);
        let code = inline_constants(&source.code(&header.replace(".h", ".cpp"))?);
        let helpers = parameter_helpers(&code)?;
        for action in actions {
            let start = code
                .find(&format!("::{action}Action()"))
                .with_context(|| format!("{name}/{action} has no body"))?;
            let body = &code[start..];
            let body = &body[..body.find("\n}\n").context("unterminated action body")?];
            let id = format!("{name}/{action}");
            let method = if post.contains(&id) {
                "`POST` only"
            } else {
                "Any method"
            };
            post.retain(|known| *known != id);
            items.push(Item::new(&id, method));
            let required: Vec<String> = regex(r"requireParams\(\{([^}]*)\}")
                .captures_iter(body)
                .flat_map(|capture| captures(r#"u"(\w+)"_s"#, &capture[1]))
                .collect();
            for parameter in &required {
                items.push(Item::new(format!("{id}?{parameter}"), "Required"));
            }
            let mut read = captures(r#"params\(\)(?:\[|\.\w+\(|, )u"(\w+)"_s"#, body);
            for (helper, parameters) in &helpers {
                if body.contains(&format!("{helper}(")) {
                    read.extend(parameters.iter().cloned());
                }
            }
            for parameter in read {
                if !required.contains(&parameter) {
                    items.push(Item::new(format!("{id}?{parameter}"), "Optional"));
                }
            }
        }
    }
    ensure!(
        post.is_empty(),
        "m_allowedMethod names unknown actions: {post:?}"
    );
    Ok(items)
}

/// Replaces `KEY_X` and `PARAM_X` with the literal each one names.
fn inline_constants(code: &str) -> String {
    let literals: BTreeMap<String, String> =
        regex(r#"const QString ((?:KEY|PARAM)_\w+) = (u"[^"]*"_s);"#)
            .captures_iter(code)
            .map(|capture| (capture[1].to_owned(), capture[2].to_owned()))
            .collect();
    regex(r"\b(?:KEY|PARAM)_\w+")
        .replace_all(code, |capture: &regex::Captures| {
            literals
                .get(&capture[0])
                .cloned()
                .unwrap_or_else(|| capture[0].to_owned())
        })
        .into_owned()
}

/// Request parameters read by each file-local function that takes the whole parameter map.
fn parameter_helpers(code: &str) -> Result<Vec<(String, Vec<String>)>> {
    let mut helpers = Vec::new();
    for capture in regex(r"(\w+)\([^()]*const StringMap &params\)\n    \{").captures_iter(code) {
        let whole = capture.get(0).context("group 0 always exists")?;
        let body = &code[whole.end()..];
        let body = &body[..body.find("\n    }\n").context("unterminated helper body")?];
        helpers.push((
            capture[1].to_owned(),
            captures(r#"\(params, u"(\w+)"_s"#, body),
        ));
    }
    Ok(helpers)
}

pub fn preferences(source: &Source) -> Result<Vec<Item>> {
    let code = inline_constants(&source.code("src/webui/api/appcontroller.cpp")?);
    let read = captures(
        r#"data\[u"(\w+)"_s\]"#,
        between(&code, "::preferencesAction()", "\n}\n")?,
    );
    let written = captures(
        r#"(?:hasKey\(|m\.\w+\(|m\[)u"(\w+)"_s"#,
        between(&code, "::setPreferencesAction()", "\n}\n")?,
    );
    let mut items: Vec<Item> = read
        .iter()
        .map(|key| {
            Item::new(
                key,
                if written.contains(key) {
                    "Read and write"
                } else {
                    "Read only"
                },
            )
        })
        .collect();
    items.extend(
        written
            .iter()
            .filter(|key| !read.contains(key))
            .map(|key| Item::new(key, "Write only")),
    );
    Ok(items)
}

pub fn session_settings(source: &Source) -> Result<Vec<Item>> {
    let code = source.code("src/base/bittorrent/sessionimpl.cpp")?;
    let settings = regex(r#"BITTORRENT_(SESSION_)?KEY\(u"(\w+)"_s\)"#);
    let mut keys = Vec::new();
    for capture in settings.captures_iter(&code) {
        let prefix = if capture.get(1).is_some() {
            "BitTorrent/Session/"
        } else {
            "BitTorrent/"
        };
        let key = format!("{prefix}{}", &capture[2]);
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    let mut items: Vec<Item> = keys
        .into_iter()
        .map(|key| Item::new(key, "Stored setting"))
        .collect();
    items.extend(
        captures(
            r"\.set_(?:int|bool|str)\(\s*lt::settings_pack::(\w+)",
            &code,
        )
        .into_iter()
        .map(|name| Item::new(format!("settings_pack::{name}"), "libtorrent setting")),
    );
    Ok(items)
}

pub fn command_line(source: &Source) -> Result<Vec<Item>> {
    let option = regex(r#"constexpr const (\w+)Option \w+ \{u"([\w-]+)"(?:, u'(\w)')?"#);
    let mut builds: BTreeMap<String, (String, Vec<&str>)> = BTreeMap::new();
    for (build, gui) in [("`millrace`", true), ("`millrace-nox`", false)] {
        for capture in option.captures_iter(&source.code_for("src/app/cmdoptions.cpp", gui)?) {
            let short = capture
                .get(3)
                .map(|short| format!(", short `-{}`", short.as_str()))
                .unwrap_or_default();
            let variable = capture[2].to_uppercase().replace('-', "_");
            let detail = format!(
                "{} option{short}, environment `QBT_{variable}`",
                &capture[1]
            );
            builds
                .entry(capture[2].to_owned())
                .or_insert((detail, Vec::new()))
                .1
                .push(build);
        }
    }
    Ok(builds
        .into_iter()
        .map(|(name, (detail, builds))| {
            Item::new(
                format!("--{name}"),
                format!("{detail}, in {}", builds.join(" and ")),
            )
        })
        .collect())
}

pub fn profile(source: &Source) -> Result<Vec<Item>> {
    const FILES: &str =
        r#"u"([\w.-]+\.(?:json|conf|db|mmdb|lock)|BT_backup|queue|qBittorrent-\w+)"_s"#;
    let mut items: Vec<Item> = Vec::new();
    let mut push = |id: String, detail: &str| {
        if !items.iter().any(|item| item.id == id) {
            items.push(Item::new(id, detail));
        }
    };
    for name in captures(
        r#"u"/(lockfile|ipc-socket)""#,
        &source.code("src/app/localpeer.cpp")?,
    ) {
        push(format!("file:{name}"), "Profile file");
    }
    let mut keys = Vec::new();
    for directory in ["src/app", "src/base", "src/gui", "src/webui"] {
        for path in source.files(directory, "cpp")? {
            let code = source.code(&path)?;
            for name in captures(FILES, &code) {
                push(format!("file:{name}"), "Profile file");
            }
            // sessionimpl.cpp belongs to checklist 7.3 and upgrade.cpp names retired keys.
            if path.ends_with("sessionimpl.cpp") || path.ends_with("upgrade.cpp") {
                continue;
            }
            for capture in
                regex(r#"#define (\w*KEY\w*)\(name\) u?"([^"]+)" name"#).captures_iter(&code)
            {
                let uses = captures(&format!(r#"{}\(u?"([^"]+)""#, &capture[1]), &code);
                keys.extend(uses.into_iter().map(|key| format!("{}{key}", &capture[2])));
            }
        }
    }
    keys.extend(captures(
        r#"u"(\w+(?:/\w+)+)"_s"#,
        &source.code("src/base/preferences.cpp")?,
    ));
    for key in keys {
        push(format!("key:{key}"), "Settings key");
    }
    let resume = source.code("src/base/bittorrent/bencoderesumedatastorage.cpp")?;
    for key in captures(r#""(qBt-\w+)""#, &resume) {
        push(format!("resume:{key}"), "Resume data key");
    }
    let database = source.code("src/base/bittorrent/dbresumedatastorage.cpp")?;
    for column in captures(r#"DB_COLUMN_\w+ = makeColumn\(u?"(\w+)""#, &database) {
        push(format!("torrents.db:{column}"), "Database column");
    }
    Ok(items)
}

pub fn signals_and_lua(source: &Source) -> Result<Vec<Item>> {
    let session = source.code("src/base/bittorrent/session.h")?;
    let signals = captures(r"void (\w+)\(", between(&session, "signals:", "};")?);
    let mut items: Vec<Item> = signals
        .into_iter()
        .map(|name| Item::new(format!("signal:{name}"), "Session signal"))
        .collect();
    let engine = source.code("src/base/plugins/pluginsengine.cpp")?;
    items.extend(
        captures(r#""(on[A-Z]\w+)""#, &engine)
            .into_iter()
            .map(|name| Item::new(format!("lua:{name}"), "Event handler")),
    );

    let member = regex(
        r#"\.(beginNamespace|beginClass<\w+>|addProperty|addFunction)\("(\w+)"(?:, &\w+::\w+, &(\w+::set\w+))?"#,
    );
    for path in [
        "src/base/plugins/luaclasses.cpp",
        "src/base/plugins/plugin.cpp",
    ] {
        let mut scope = String::new();
        for capture in member.captures_iter(&source.code(path)?) {
            let name = &capture[2];
            match &capture[1] {
                "addProperty" if capture.get(3).is_some() => items.push(Item::new(
                    format!("lua:{scope}{name}"),
                    "Read-write property",
                )),
                "addProperty" => items.push(Item::new(format!("lua:{scope}{name}"), "Property")),
                "addFunction" => items.push(Item::new(format!("lua:{scope}{name}"), "Function")),
                _ => scope = format!("{name}."),
            }
        }
    }
    Ok(items)
}

pub fn rss_and_search(source: &Source) -> Result<Vec<Item>> {
    let rule = source.code("src/base/rss/rss_autodownloadrule.cpp")?;
    let mut items: Vec<Item> = captures(r#"const QString S_\w+ = u"(\w+)"_s"#, &rule)
        .into_iter()
        .map(|field| Item::new(format!("rule:{field}"), "Rule field"))
        .collect();
    for path in source.files("src/searchengine/nova3", "py")? {
        let name = path.trim_start_matches("src/searchengine/").to_owned();
        items.push(Item::new(name, "Vendored unmodified"));
    }
    Ok(items)
}

pub fn changelog(source: &Source) -> Result<Vec<Item>> {
    let text = source.raw("Changelog")?;
    let release = regex(r"^\w{3} \w{3} .* - v(\d+)\.([\d.]+)$");
    let entry = regex(r"^    - ([\w/]+): (.*?)(?: \(([^()]*)\))?((?: #\d+)*)$");
    let mut version = None;
    let mut items: Vec<Item> = Vec::new();
    for line in text.lines() {
        if let Some(capture) = release.captures(line) {
            version = (capture[1].parse::<u32>()? >= 5)
                .then(|| format!("{}.{}", &capture[1], &capture[2]));
            continue;
        }
        let (Some(version), Some(capture)) = (&version, entry.captures(line)) else {
            continue;
        };
        if ["BUGFIX", "COSMETIC", "WINDOWS", "MACOS"].contains(&&capture[1]) {
            continue;
        }
        let number = capture[4].trim().replace(' ', "");
        let mut id = format!("{version}{number}");
        let repeats = items
            .iter()
            .filter(|item| item.id == id || item.id.starts_with(&format!("{id}:")))
            .count();
        if number.is_empty() || repeats > 0 {
            id = format!("{id}:{}", repeats + 1);
        }
        items.push(Item::new(id, format!("{}: {}", &capture[1], &capture[2])));
    }
    Ok(items)
}

pub fn gui(source: &Source) -> Result<Vec<Item>> {
    let mut items = Vec::new();
    for path in source.files("src/gui", "ui")? {
        let name = path
            .trim_start_matches("src/gui/")
            .trim_end_matches(".ui")
            .to_owned();
        items.push(Item::new(&name, "Window or widget"));
        for (class, object) in ui_objects(&source.raw(&path)?).with_context(|| path.clone())? {
            items.push(Item::new(format!("{name}/{object}"), class));
        }
    }
    for path in source.files("src/gui", "h")? {
        let name = path
            .trim_start_matches("src/gui/")
            .trim_end_matches(".h")
            .to_owned();
        let code = source.code(&path)?;
        for capture in regex(r"enum (\w*Column\w*)\s*\{([^}]*)\}").captures_iter(&code) {
            for column in enumerators(&capture[2]) {
                items.push(Item::new(format!("{name}:{column}"), "Column"));
            }
        }
    }
    let advanced = source.code("src/gui/advancedsettings.cpp")?;
    for row in enumerators(between(&advanced, "enum AdvSettingsRows", "};")?) {
        if !row.ends_with("_HEADER") {
            items.push(Item::new(
                format!("advancedsettings:{row}"),
                "Advanced option",
            ));
        }
    }
    Ok(items)
}

fn enumerators(body: &str) -> Vec<String> {
    captures(r"(?m)^\s*(\w+)\s*(?:=[^,]*)?,?\s*(?://.*)?$", body)
        .into_iter()
        .filter(|name| !["NB_COLUMNS", "NB_COL", "COL_COUNT", "ROW_COUNT"].contains(&name.as_str()))
        .collect()
}

/// `(class, name)` of every action and of every widget a user can operate.
fn ui_objects(xml: &str) -> Result<Vec<(String, String)>> {
    /// Containers and decoration. A class missing here counts as operable, which errs on listing it.
    const PASSIVE: &[&str] = &[
        "Line",
        "QDialog",
        "QFrame",
        "QLabel",
        "QMainWindow",
        "QScrollArea",
        "QSplitter",
        "QStackedWidget",
        "QStatusBar",
        "QWidget",
    ];
    let attribute = |tag: &BytesStart, name: &str| -> Result<String> {
        let value = tag
            .try_get_attribute(name)?
            .with_context(|| format!("missing {name}"))?;
        Ok(value.value.into_owned())
    };
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut objects: Vec<(String, String)> = Vec::new();
    // Group boxes are operable only when checkable, which a child property declares.
    let mut group_boxes: Vec<(String, bool)> = Vec::new();
    let mut in_checkable = false;
    loop {
        match reader.read_event()? {
            Event::Start(tag) => match tag.name().as_ref() {
                "action" => objects.push(("QAction".into(), attribute(&tag, "name")?)),
                "widget" => {
                    let (class, name) = (attribute(&tag, "class")?, attribute(&tag, "name")?);
                    if class == "QGroupBox" {
                        group_boxes.push((name, false));
                    } else if !PASSIVE.contains(&class.as_str()) {
                        objects.push((class, name));
                    }
                }
                "property" => in_checkable = attribute(&tag, "name")? == "checkable",
                _ => {}
            },
            Event::Text(text) if in_checkable => {
                if text.as_ref() == "true"
                    && let Some(group) = group_boxes.last_mut()
                {
                    group.1 = true;
                }
            }
            Event::End(tag) if tag.name().as_ref() == "property" => in_checkable = false,
            Event::Eof => break,
            _ => {}
        }
    }
    let checkable = group_boxes.into_iter().filter(|(_, checkable)| *checkable);
    objects.extend(checkable.map(|(name, _)| ("QGroupBox".to_owned(), name)));
    Ok(objects)
}
