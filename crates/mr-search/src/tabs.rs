//! Keeps the tabs of the search window and what was searched for. Ported from `SearchWidget::DataStorage` in upstream's
//! `searchwidget.cpp`.

use std::collections::HashSet;
use std::fs;
use std::io::{self, ErrorKind};
use std::sync::Arc;

use mr_config::{Utf8Path, Utf8PathBuf, write_atomic};
use mr_core::{Log, LogKind};
use serde_json::{Value, json};

use crate::result::SearchResult;
use crate::store::{describe_result, read};

const HISTORY: &str = "History.txt";
const SESSION: &str = "Session.json";
/// For each file.
const LIMIT: u64 = 10 * 1024 * 1024;
/// Stands for a result without a date.
const NO_DATE: i64 = -1;
const INVALID: &str = "Invalid data format.";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SavedTab {
    pub id: String,
    pub pattern: String,
    pub results: Vec<SearchResult>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SavedTabs {
    pub tabs: Vec<SavedTab>,
    /// The ID of the tab that shows.
    pub current: String,
}

/// The files of the search window. The log tells what goes wrong with them.
pub struct TabStore {
    folder: Utf8PathBuf,
    log: Arc<Log>,
}

impl TabStore {
    /// `data` is the data folder of the profile.
    pub fn new(data: &Utf8Path, log: Arc<Log>) -> Self {
        Self { folder: data.join("SearchUI"), log }
    }

    fn results_path(&self, id: &str) -> Utf8PathBuf {
        self.folder.join(format!("{id}.json"))
    }

    fn warn(&self, text: String) {
        self.log.add(LogKind::Warning, text);
    }

    pub fn load(&self, with_results: bool) -> SavedTabs {
        let path = self.folder.join(SESSION);
        let mut session = load_or_default(&path, read_session).unwrap_or_else(|error| {
            self.warn(format!("Failed to load Search UI saved state data. File: \"{path}\". Error: \"{error}\""));
            SavedTabs::default()
        });
        for tab in session.tabs.iter_mut().filter(|_| with_results) {
            let path = self.results_path(&tab.id);
            tab.results = load_or_default(&path, read_results).unwrap_or_else(|error| {
                let pattern = &tab.pattern;
                self.warn(format!(
                    "Failed to load saved search results. Tab: \"{pattern}\". File: \"{path}\". Error: \"{error}\""
                ));
                Vec::new()
            });
        }
        session
    }

    /// Saves which tabs there are, without their results.
    pub fn save(&self, session: &SavedTabs) {
        let tab = |tab: &SavedTab| json!({"ID": tab.id, "SearchPattern": tab.pattern});
        let tabs: Value = session.tabs.iter().map(tab).collect();
        let path = self.folder.join(SESSION);
        let text = json!({"CurrentTab": session.current, "Tabs": tabs}).to_string();
        if let Err(error) = write_atomic(&path, text.as_bytes()) {
            self.warn(format!("Failed to save Search UI state. File: \"{path}\". Error: \"{error}\""));
        }
    }

    pub fn save_results(&self, id: &str, results: &[SearchResult]) {
        let results: Value = results.iter().map(|result| describe_result(result, NO_DATE)).collect();
        let path = self.results_path(id);
        if let Err(error) = write_atomic(&path, results.to_string().as_bytes()) {
            self.warn(format!("Failed to save search results. Tab: \"{id}\". File: \"{path}\". Error: \"{error}\""));
        }
    }

    /// The oldest first.
    pub fn load_history(&self) -> Vec<String> {
        let path = self.folder.join(HISTORY);
        let lines = |content: &[u8]| {
            let text = String::from_utf8_lossy(content);
            Ok(text.split('\n').filter(|line| !line.is_empty()).map(str::to_owned).collect())
        };
        load_or_default(&path, lines).unwrap_or_else(|error| {
            self.warn(format!("Failed to load Search UI history. File: \"{path}\". Error: \"{error}\""));
            Vec::new()
        })
    }

    pub fn save_history(&self, patterns: &[String]) {
        let path = self.folder.join(HISTORY);
        if let Err(error) = write_atomic(&path, patterns.join("\n").as_bytes()) {
            self.warn(format!("Failed to save search history. File: \"{path}\". Error: \"{error}\""));
        }
    }

    // What cannot be removed stays, as in upstream.

    pub fn remove(&self) {
        let _ = fs::remove_file(self.folder.join(SESSION));
    }

    pub fn remove_results(&self, id: &str) {
        let _ = fs::remove_file(self.results_path(id));
    }

    pub fn remove_history(&self) {
        let _ = fs::remove_file(self.folder.join(HISTORY));
    }
}

/// A file that does not exist is no error.
fn load_or_default<T: Default>(path: &Utf8Path, parse: impl Fn(&[u8]) -> Result<T, String>) -> Result<T, String> {
    let read: io::Result<Vec<u8>> = read(path, LIMIT);
    match read {
        Ok(content) => parse(&content),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(T::default()),
        Err(error) => Err(error.to_string()),
    }
}

/// One wrong value makes the whole file invalid.
fn read_session(content: &[u8]) -> Result<SavedTabs, String> {
    let session: Value = serde_json::from_slice(content).map_err(|error| error.to_string())?;
    let text = |value: &Value| value.as_str().map(str::to_owned);
    let read = || {
        let tab = |tab: &Value| {
            // The ID is part of a file name.
            let id = text(&tab["ID"]).filter(|id| !id.contains('/'))?;
            Some(SavedTab { id, pattern: text(&tab["SearchPattern"])?, results: Vec::new() })
        };
        let tabs = session["Tabs"].as_array()?.iter().map(tab).collect::<Option<Vec<_>>>()?;
        let mut ids = HashSet::new();
        tabs.iter().all(|tab| ids.insert(&tab.id)).then_some(())?;
        Some(SavedTabs { tabs, current: text(&session["CurrentTab"])? })
    };
    read().ok_or_else(|| INVALID.to_owned())
}

fn read_results(content: &[u8]) -> Result<Vec<SearchResult>, String> {
    let results: Value = serde_json::from_slice(content).map_err(|error| error.to_string())?;
    let result = |value: &Value| {
        let text = |name: &str| value[name].as_str().map(str::to_owned);
        let number = |name: &str| value[name].as_i64();
        Some(SearchResult {
            file_name: text("FileName")?,
            file_url: text("FileURL")?,
            file_size: number("FileSize")?,
            seeders: number("SeedersCount")?,
            leechers: number("LeechersCount")?,
            engine: text("EngineName")?,
            site_url: text("SiteURL")?,
            description_url: text("DescrLink")?,
            published: Some(number("PubDate")?).filter(|date| *date != NO_DATE),
        })
    };
    let results = results.as_array().and_then(|results| results.iter().map(result).collect());
    results.ok_or_else(|| INVALID.to_owned())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Arc;

    use mr_config::Utf8PathBuf;
    use mr_core::Log;

    use super::{SavedTab, SavedTabs, TabStore};
    use crate::SearchResult;

    fn store() -> (tempfile::TempDir, Utf8PathBuf, Arc<Log>, TabStore) {
        let directory = tempfile::tempdir().unwrap();
        let data = Utf8PathBuf::from_path_buf(directory.path().to_owned()).unwrap();
        let log = Arc::new(Log::default());
        let store = TabStore::new(&data, Arc::clone(&log));
        (directory, data.join("SearchUI"), log, store)
    }

    #[test]
    fn tabs_come_back() {
        let (_directory, folder, log, store) = store();
        assert_eq!((store.load(true), store.load_history()), Default::default());
        let result = SearchResult { file_name: "é".to_owned(), file_size: 5, seeders: -1, ..SearchResult::default() };
        let results = vec![result.clone(), SearchResult { published: Some(17), ..result }];
        let tab = |id: &str, results| SavedTab { id: id.to_owned(), pattern: "a \"b\"".to_owned(), results };
        let session = SavedTabs { tabs: vec![tab("7", results), tab("8", Vec::new())], current: "8".to_owned() };
        store.save(&session);
        store.save_results("7", &session.tabs[0].results);
        assert_eq!(store.load(true), session);
        assert!(store.load(false).tabs.iter().all(|tab| tab.results.is_empty()));
        // The layout that `QJsonDocument::Compact` gives.
        let text =
            r#"{"CurrentTab":"8","Tabs":[{"ID":"7","SearchPattern":"a \"b\""},{"ID":"8","SearchPattern":"a \"b\""}]}"#;
        assert_eq!(fs::read_to_string(folder.join("Session.json")).unwrap(), text);
        let history = ["b".to_owned(), "a c".to_owned()];
        store.save_history(&history);
        assert_eq!(fs::read_to_string(folder.join("History.txt")).unwrap(), "b\na c");
        assert_eq!(store.load_history(), history);
        store.remove();
        store.remove_results("7");
        store.remove_history();
        assert_eq!(fs::read_dir(folder).unwrap().count(), 0);
        assert!(log.since(None).is_empty());
    }

    #[test]
    fn damaged_files() {
        let (_directory, folder, log, store) = store();
        fs::create_dir_all(&folder).unwrap();
        for text in [
            "{",
            "[]",
            r#"{"Tabs":[]}"#,
            r#"{"CurrentTab":"","Tabs":[{"ID":1,"SearchPattern":"a"}]}"#,
            r#"{"CurrentTab":"","Tabs":[{"ID":"../1","SearchPattern":"a"}]}"#,
            r#"{"CurrentTab":"","Tabs":[{"ID":"1","SearchPattern":"a"},{"ID":"1","SearchPattern":"b"}]}"#,
        ] {
            let before = log.since(None).len();
            fs::write(folder.join("Session.json"), text).unwrap();
            assert_eq!(store.load(true), SavedTabs::default(), "{text}");
            let messages = log.since(None);
            assert_eq!(messages.len(), before + 1, "{text}");
            assert!(messages[before].text.starts_with("Failed to load Search UI saved state data. File: \""));
        }
        // The tab stays, without its results.
        fs::write(folder.join("Session.json"), r#"{"CurrentTab":"1","Tabs":[{"ID":"1","SearchPattern":"a"}]}"#)
            .unwrap();
        fs::write(folder.join("1.json"), r#"[{"FileName":"a"}]"#).unwrap();
        assert_eq!(store.load(true).tabs.len(), 1);
        let path = folder.join("1.json");
        let expected = format!(
            "Failed to load saved search results. Tab: \"a\". File: \"{path}\". Error: \"Invalid data format.\""
        );
        assert_eq!(log.since(None).last().unwrap().text, expected);
    }
}
