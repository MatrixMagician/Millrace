use std::collections::BTreeMap;

use mr_config::{Utf8Path, Utf8PathBuf};
use serde_json::{Map, Value};

use crate::{CategoryOptions, DownloadPathOption, ShareLimits};

/// The paths torrents without a category use.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DefaultPaths {
    pub save: Utf8PathBuf,
    pub download: Utf8PathBuf,
    pub download_enabled: bool,
}

/// Categories by name. `a/b` is a subcategory of `a`, which always exists too.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Categories(BTreeMap<String, CategoryOptions>);

impl Categories {
    /// Not empty, no backslash and no empty part.
    pub fn is_valid_name(name: &str) -> bool {
        !name.is_empty() && !name.contains('\\') && name.split('/').all(|part| !part.is_empty())
    }

    pub fn from_json(json: &Map<String, Value>) -> Self {
        let mut categories = Self::default();
        for (name, options) in json {
            let options = options.as_object().map(CategoryOptions::from_json).unwrap_or_default();
            categories.insert_with_parents(name, options);
        }
        categories
    }

    pub fn from_save_paths(save_paths: Vec<(String, Utf8PathBuf)>) -> Self {
        let mut categories = Self::default();
        for (name, save_path) in save_paths {
            categories.insert_with_parents(&name, CategoryOptions { save_path, ..CategoryOptions::default() });
        }
        categories
    }

    pub fn to_json(&self) -> Value {
        self.0.iter().map(|(name, options)| (name.clone(), options.to_json())).collect()
    }

    pub fn contains(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }

    pub fn get(&self, name: &str) -> Option<&CategoryOptions> {
        self.0.get(name)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &CategoryOptions)> {
        self.0.iter()
    }

    /// Returns the names it created, parents first, or `None` for a bad or known name.
    pub fn add(&mut self, name: &str, options: CategoryOptions) -> Option<Vec<String>> {
        if !Self::is_valid_name(name) || self.contains(name) {
            return None;
        }
        Some(self.insert_with_parents(name, options))
    }

    fn insert_with_parents(&mut self, name: &str, options: CategoryOptions) -> Vec<String> {
        let mut created = Vec::new();
        for (slash, _) in name.match_indices('/') {
            let parent = &name[..slash];
            if !self.contains(parent) {
                self.0.insert(parent.to_owned(), CategoryOptions::default());
                created.push(parent.to_owned());
            }
        }
        self.0.insert(name.to_owned(), options);
        created.push(name.to_owned());
        created
    }

    /// Returns false for an unknown name.
    pub fn edit(&mut self, name: &str, options: CategoryOptions) -> bool {
        match self.0.get_mut(name) {
            Some(current) => {
                *current = options;
                true
            }
            None => false,
        }
    }

    /// Removes a category and its subcategories, and returns their names.
    pub fn remove(&mut self, name: &str) -> Vec<String> {
        let below = format!("{name}/");
        let removed: Vec<String> =
            self.0.keys().filter(|known| *known == name || known.starts_with(&below)).cloned().collect();
        for name in &removed {
            self.0.remove(name);
        }
        removed
    }

    pub fn save_path(&self, name: &str, defaults: &DefaultPaths) -> Utf8PathBuf {
        if name.is_empty() {
            return defaults.save.clone();
        }
        let configured = self.get(name).map(|options| options.save_path.as_path()).unwrap_or(Utf8Path::new(""));
        if configured.is_absolute() {
            configured.to_owned()
        } else if configured.as_str().is_empty() {
            let (parent, folder) = split(name);
            self.save_path(parent, defaults).join(folder)
        } else {
            defaults.save.join(configured)
        }
    }

    /// The limits of the category, with those of its parents and of the session for what it leaves open.
    pub fn share_limits(&self, name: &str, defaults: ShareLimits) -> ShareLimits {
        let names = std::iter::successors(Some(name), |name| name.rsplit_once('/').map(|(parent, _)| parent));
        let mut limits = ShareLimits::default();
        for options in names.filter_map(|name| self.get(name)) {
            limits = limits.or(options.share_limits);
        }
        limits.or(defaults)
    }

    /// Where incomplete torrents go, or `None` when they stay in the save path.
    pub fn download_path(&self, name: &str, defaults: &DefaultPaths) -> Option<Utf8PathBuf> {
        let option = self.inherited_download_path(name);
        let enabled = option.map_or(defaults.download_enabled, |option| *option != DownloadPathOption::Disabled);
        enabled.then(|| self.enabled_download_path(name, option, defaults))
    }

    /// The option of the category or of the nearest parent that has one.
    fn inherited_download_path(&self, name: &str) -> Option<&DownloadPathOption> {
        let own = self.get(name).and_then(|options| options.download_path.as_ref());
        own.or_else(|| if name.is_empty() { None } else { self.inherited_download_path(split(name).0) })
    }

    /// The path as if every category had its download path enabled. A parent counts with its own
    /// option only, not with one it inherits.
    fn enabled_download_path(
        &self,
        name: &str,
        option: Option<&DownloadPathOption>,
        defaults: &DefaultPaths,
    ) -> Utf8PathBuf {
        if name.is_empty() {
            return defaults.download.clone();
        }
        let (parent, folder) = split(name);
        let path = match option {
            Some(DownloadPathOption::Enabled(path)) if !path.as_str().is_empty() => path.clone(),
            _ => folder.into(),
        };
        if path.is_absolute() {
            return path;
        }
        let parent_option = self.get(parent).and_then(|options| options.download_path.as_ref());
        self.enabled_download_path(parent, parent_option, defaults).join(path)
    }
}

/// The parent category and the folder name for the last part.
fn split(name: &str) -> (&str, String) {
    let (parent, last) = name.rsplit_once('/').unwrap_or(("", name));
    (parent, valid_file_name(last))
}

/// `Utils::Fs::toValidFileName` on Linux with a space as padding.
fn valid_file_name(name: &str) -> String {
    let name = name.trim();
    if matches!(name, "" | "." | "..") {
        return " ".to_owned();
    }
    let mut valid = String::with_capacity(name.len());
    for c in name.chars() {
        if c != '/' && !c.is_ascii_control() {
            valid.push(c);
        } else if !valid.ends_with(' ') {
            valid.push(' ');
        }
    }
    valid
}

#[cfg(test)]
mod tests {
    use super::{Categories, DefaultPaths};
    use crate::{CategoryOptions, DownloadPathOption, ShareLimitAction, ShareLimits, ShareLimitsMode};

    fn defaults() -> DefaultPaths {
        DefaultPaths { save: "/save".into(), download: "/part".into(), download_enabled: false }
    }

    fn options(save_path: &str, download_path: Option<DownloadPathOption>) -> CategoryOptions {
        CategoryOptions { save_path: save_path.into(), download_path, ..CategoryOptions::default() }
    }

    #[test]
    fn names_follow_upstreams_rules() {
        for (name, valid) in
            [("a", true), ("a/b c", true), ("", false), ("/a", false), ("a/", false), ("a//b", false), ("a\\b", false)]
        {
            assert_eq!(Categories::is_valid_name(name), valid, "{name}");
        }
    }

    #[test]
    fn parents_are_created_and_children_removed() {
        let mut categories = Categories::default();
        assert_eq!(categories.add("a/b/c", CategoryOptions::default()).unwrap(), ["a", "a/b", "a/b/c"]);
        categories.add("ab", CategoryOptions::default()).unwrap();
        assert!(categories.add("a/b", CategoryOptions::default()).is_none());
        assert_eq!(categories.remove("a"), ["a", "a/b", "a/b/c"]);
        assert!(categories.contains("ab"));
    }

    #[test]
    fn save_paths_nest_unless_configured() {
        let mut categories = Categories::default();
        categories.add("films", options("/films", None));
        categories.add("films/old", options("", None));
        categories.add("films/new", options("fresh", None));
        for (name, path) in [
            ("", "/save"),
            ("films", "/films"),
            ("films/old", "/films/old"),
            ("films/new", "/save/fresh"),
            // Only what a file name cannot have on Linux is replaced.
            ("films/a:b?\n\u{7f}c", "/films/a:b? c"),
            ("unknown", "/save/unknown"),
        ] {
            assert_eq!(categories.save_path(name, &defaults()), path, "{name}");
        }
    }

    #[test]
    fn share_limits_inherit_one_by_one() {
        let limits = |ratio, seeding_minutes| ShareLimits { ratio, seeding_minutes, ..ShareLimits::default() };
        let mut categories = Categories::default();
        let options = |share_limits| CategoryOptions { share_limits, ..CategoryOptions::default() };
        categories.add("a", options(limits(2.0, 30)));
        categories.add("a/b", options(limits(-1.0, -2)));
        let session = ShareLimits {
            ratio: 5.0,
            seeding_minutes: -1,
            inactive_seeding_minutes: 7,
            mode: ShareLimitsMode::MatchAny,
            action: ShareLimitAction::Stop,
        };
        assert_eq!(categories.share_limits("", session), session);
        assert_eq!(categories.share_limits("unknown", session), session);
        assert_eq!(categories.share_limits("a", session), ShareLimits { ratio: 2.0, seeding_minutes: 30, ..session });
        let inner = ShareLimits { ratio: -1.0, seeding_minutes: 30, ..session };
        assert_eq!(categories.share_limits("a/b", session), inner);
    }

    #[test]
    fn download_paths_inherit() {
        let enabled = |path: &str| Some(DownloadPathOption::Enabled(path.into()));
        let mut categories = Categories::default();
        categories.add("on", options("", enabled("")));
        categories.add("on/child", options("", None));
        categories.add("off", options("", Some(DownloadPathOption::Disabled)));
        categories.add("off/child", options("", enabled("")));
        categories.add("own", options("", enabled("/own")));
        categories.add("own/none", options("", None));
        categories.add("own/none/on", options("", enabled("")));
        for (name, path) in [
            ("", None),
            ("on", Some("/part/on")),
            ("on/child", Some("/part/on/child")),
            ("off", None),
            ("off/child", Some("/part/off/child")),
            ("own", Some("/own")),
            ("own/none", Some("/own")),
            ("own/none/on", Some("/own/none/on")),
        ] {
            assert_eq!(categories.download_path(name, &defaults()).as_deref().map(|p| p.as_str()), path, "{name}");
        }
        let on = DefaultPaths { download_enabled: true, ..defaults() };
        assert_eq!(categories.download_path("", &on).unwrap(), "/part");
        assert!(categories.download_path("off", &on).is_none());
    }
}
