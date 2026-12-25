//! Keeps searches on the disk. Ported from upstream's `src/webui/searchjobmanager.cpp`.

use std::fs::{self, File};
use std::io::{self, ErrorKind, Read};

use mr_config::{Utf8Path, Utf8PathBuf, write_atomic};
use serde::Serialize;
use serde_json::ser::{PrettyFormatter, Serializer};
use serde_json::{Value, json};

use crate::jobs::SearchJob;
use crate::result::SearchResult;

const SESSION: &str = "Session.json";
const SESSION_LIMIT: u64 = 1024 * 1024;
const RESULTS_LIMIT: u64 = 10 * 1024 * 1024;

/// The folder with one file for the list of searches and one for the results of each.
#[derive(Clone)]
pub struct Store(Utf8PathBuf);

impl Store {
    /// `data` is the data folder of the profile.
    pub fn new(data: &Utf8Path) -> Self {
        Self(data.join("WebUI/Search"))
    }

    fn results_path(&self, id: i32) -> Utf8PathBuf {
        self.0.join(format!("{id:04}.json"))
    }

    /// The error is for the log.
    pub fn load(&self, with_results: bool) -> Result<Vec<SearchJob>, String> {
        let path = self.0.join(SESSION);
        let content = match read(&path, SESSION_LIMIT) {
            Ok(content) => content,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => {
                return Err(format!("Failed to load WebUI search session. File: \"{path}\". Error: \"{error}\""));
            }
        };
        let session: Value = serde_json::from_slice(&content)
            .map_err(|error| format!("Failed to parse WebUI search session. File: \"{path}\". Error: \"{error}\""))?;
        let mut jobs: Vec<SearchJob> = Vec::new();
        for job in session["Jobs"].as_array().into_iter().flatten().filter_map(read_job) {
            if jobs.iter().all(|known| known.id != job.id) {
                let results = if with_results { self.load_results(job.id) } else { Vec::new() };
                jobs.push(SearchJob { results: results.into(), ..job });
            }
        }
        Ok(jobs)
    }

    fn load_results(&self, id: i32) -> Vec<SearchResult> {
        let content = read(&self.results_path(id), RESULTS_LIMIT).unwrap_or_default();
        let results: Value = serde_json::from_slice(&content).unwrap_or_default();
        results.as_array().into_iter().flatten().map(read_result).collect()
    }

    pub fn save(&self, jobs: &[SearchJob]) -> Result<(), String> {
        let job = |job: &SearchJob| json!({"Category": job.category, "ID": job.id, "Plugins": job.plugins, "SearchPattern": job.pattern});
        let path = self.0.join(SESSION);
        write(&path, &json!({"Jobs": jobs.iter().map(job).collect::<Value>()}))
            .map_err(|error| format!("Failed to save WebUI search session. File: \"{path}\". Error: \"{error}\""))
    }

    pub fn save_results(&self, job: &SearchJob) -> Result<(), String> {
        let path = self.results_path(job.id);
        write(&path, &job.results.iter().map(|result| describe_result(result, 0)).collect())
            .map_err(|error| format!("Failed to save WebUI search results. File: \"{path}\". Error: \"{error}\""))
    }

    // What cannot be removed stays, as in upstream.

    pub fn remove_results(&self, id: i32) {
        let _ = fs::remove_file(self.results_path(id));
    }

    pub fn remove_all_results(&self) {
        for entry in self.0.read_dir_utf8().into_iter().flatten().flatten() {
            if entry.path().extension() == Some("json") && entry.file_name() != SESSION {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    pub fn remove_all(&self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// `no_date` stands for a date that is not known.
pub fn describe_result(result: &SearchResult, no_date: i64) -> Value {
    json!({
        "DescrLink": result.description_url,
        "EngineName": result.engine,
        "FileName": result.file_name,
        "FileSize": result.file_size,
        "FileURL": result.file_url,
        "LeechersCount": result.leechers,
        "PubDate": result.published.unwrap_or(no_date),
        "SeedersCount": result.seeders,
        "SiteURL": result.site_url,
    })
}

pub fn read(path: &Utf8Path, limit: u64) -> io::Result<Vec<u8>> {
    let mut content = Vec::new();
    File::open(path)?.take(limit + 1).read_to_end(&mut content)?;
    if content.len() as u64 > limit {
        return Err(io::Error::other(format!("File size exceeds limit. File: \"{path}\". Size limit: {limit}")));
    }
    Ok(content)
}

fn write(path: &Utf8Path, value: &Value) -> io::Result<()> {
    let mut text = Vec::new();
    value.serialize(&mut Serializer::with_formatter(&mut text, PrettyFormatter::with_indent(b"    ")))?;
    text.push(b'\n');
    write_atomic(path, &text)
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn read_job(value: &Value) -> Option<SearchJob> {
    let id = value["ID"].as_i64().and_then(|id| i32::try_from(id).ok()).filter(|id| *id > 0)?;
    let pattern = Some(text(&value["SearchPattern"])).filter(|pattern| !pattern.is_empty())?;
    let plugins = value["Plugins"].as_array().into_iter().flatten().map(text).collect();
    Some(SearchJob { id, pattern, category: text(&value["Category"]), plugins, ..SearchJob::default() })
}

fn read_result(value: &Value) -> SearchResult {
    let number = |name: &str| value[name].as_i64().unwrap_or(0);
    SearchResult {
        file_name: text(&value["FileName"]),
        file_url: text(&value["FileURL"]),
        file_size: number("FileSize"),
        seeders: number("SeedersCount"),
        leechers: number("LeechersCount"),
        engine: text(&value["EngineName"]),
        site_url: text(&value["SiteURL"]),
        description_url: text(&value["DescrLink"]),
        // As in upstream, a result without a date comes back with that of 1970.
        published: Some(number("PubDate")),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use mr_config::Utf8PathBuf;

    use super::Store;

    #[test]
    fn a_damaged_session() {
        let directory = tempfile::tempdir().unwrap();
        let data = Utf8PathBuf::from_path_buf(directory.path().to_owned()).unwrap();
        let store = Store::new(&data);
        let ids = |text: &str| {
            fs::create_dir_all(&store.0).unwrap();
            fs::write(store.0.join("Session.json"), text).unwrap();
            store.load(true).map(|jobs| jobs.iter().map(|job| job.id).collect::<Vec<_>>())
        };
        assert_eq!(store.load(true), Ok(Vec::new()));
        for text in ["[]", "{}", r#"{"Jobs": 5}"#] {
            assert_eq!(ids(text), Ok(Vec::new()), "{text}");
        }
        let some = r#"{"Jobs": [{"ID": 0, "SearchPattern": "a"}, {"ID": 3}, 7, {"ID": 4, "SearchPattern": "b"}]}"#;
        assert_eq!(ids(some), Ok(vec![4]));
        let path = store.0.join("Session.json");
        let failure = |what: &str| format!("Failed to {what} WebUI search session. File: \"{path}\". Error: ");
        assert!(ids("{").unwrap_err().starts_with(&failure("parse")));
        assert!(ids(&" ".repeat(1024 * 1024 + 1)).unwrap_err().starts_with(&failure("load")));
    }
}
