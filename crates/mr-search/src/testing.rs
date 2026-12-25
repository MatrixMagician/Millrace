//! Plugins on a data folder of their own.

use std::sync::Arc;

use mr_config::{SettingsStore, Utf8Path, Utf8PathBuf};
use mr_core::Log;
use mr_net::Downloader;

use crate::{SearchJobs, SearchPlugins};

pub struct Rig {
    pub root: Utf8PathBuf,
    pub settings: Arc<SettingsStore>,
    pub plugins: Arc<SearchPlugins>,
    log: Arc<Log>,
    _directory: tempfile::TempDir,
}

/// A file of the parity scenarios.
pub fn fixture(name: &str) -> Utf8PathBuf {
    Utf8Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/parity/fixtures/search").join(name)
}

fn names(folder: &Utf8Path) -> Vec<String> {
    let entries = folder.read_dir_utf8().into_iter().flatten().flatten();
    let mut names: Vec<_> = entries.map(|entry| entry.file_name().to_owned()).collect();
    names.retain(|name| name != "__pycache__");
    names.sort();
    names
}

impl Rig {
    pub fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let root = Utf8PathBuf::from_path_buf(directory.path().to_owned()).unwrap();
        let settings = Arc::new(SettingsStore::open(root.join("test.conf")).unwrap());
        let log = Arc::new(Log::default());
        let downloader = Downloader::new(Arc::clone(&settings));
        let plugins = SearchPlugins::new(Arc::clone(&settings), Arc::clone(&log), downloader, &root);
        Self { root, settings, plugins, log, _directory: directory }
    }

    pub fn log(&self) -> Vec<String> {
        self.log.since(None).into_iter().map(|message| message.text).collect()
    }

    /// What the next run of the program would have.
    pub fn restarted(&self) -> Arc<SearchPlugins> {
        let downloader = Downloader::new(Arc::clone(&self.settings));
        SearchPlugins::new(Arc::clone(&self.settings), Arc::clone(&self.log), downloader, &self.root)
    }

    pub fn jobs(&self) -> SearchJobs {
        let (settings, log) = (Arc::clone(&self.settings), Arc::clone(&self.log));
        SearchJobs::load(Arc::clone(&self.plugins), settings, log, &self.root)
    }

    pub fn engines(&self) -> Vec<String> {
        names(&self.root.join("nova3/engines"))
    }

    pub fn stored(&self) -> Vec<String> {
        names(&self.root.join("WebUI/Search"))
    }
}
