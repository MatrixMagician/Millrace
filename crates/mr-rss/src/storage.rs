//! Writes files in their order, away from those who wait for an answer. Ported from upstream's `asyncfilestorage.cpp`.

use std::fs;
use std::io;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};

use mr_config::{Utf8Path, Utf8PathBuf, write_atomic};
use mr_core::{Log, LogKind};
use tokio::sync::watch;
use tokio::task::{JoinHandle, spawn_blocking};

#[derive(Clone, Copy)]
pub(crate) enum Content {
    Feeds,
    Articles,
    Rules,
    Icon,
}

enum Job {
    Write(Content, Utf8PathBuf, Vec<u8>),
    Remove(Utf8PathBuf),
}

pub(crate) struct Storage {
    jobs: Mutex<Option<Sender<Job>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl Storage {
    /// `changes` hears of new icons, which are only of use as files.
    pub fn start(log: Arc<Log>, changes: watch::Sender<()>) -> Self {
        let (sender, jobs) = channel();
        let worker = spawn_blocking(move || {
            for job in jobs {
                match job {
                    Job::Write(content, path, bytes) => {
                        if let Err(error) = write(&path, &bytes) {
                            let (kind, text) = describe(content, &path, &error);
                            log.add(kind, text);
                        }
                        if matches!(content, Content::Icon) {
                            changes.send_replace(());
                        }
                    }
                    // It may not exist.
                    Job::Remove(path) => drop(fs::remove_file(path)),
                }
            }
        });
        Self { jobs: Mutex::new(Some(sender)), worker: Mutex::new(Some(worker)) }
    }

    pub fn write(&self, content: Content, path: Utf8PathBuf, bytes: Vec<u8>) {
        self.send(Job::Write(content, path, bytes));
    }

    pub fn remove(&self, path: Utf8PathBuf) {
        self.send(Job::Remove(path));
    }

    /// After the end, nothing is written any more.
    fn send(&self, job: Job) {
        if let Some(jobs) = &*self.jobs.lock().unwrap_or_else(PoisonError::into_inner) {
            let _ = jobs.send(job);
        }
    }

    /// Returns once everything is on disk.
    pub async fn stop(&self) {
        drop(self.jobs.lock().unwrap_or_else(PoisonError::into_inner).take());
        let worker = self.worker.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(worker) = worker {
            let _ = worker.await;
        }
    }
}

fn write(path: &Utf8Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    write_atomic(path, bytes)
}

fn describe(content: Content, path: &Utf8Path, error: &io::Error) -> (LogKind, String) {
    match content {
        Content::Feeds => {
            (LogKind::Warning, format!("Couldn't save RSS session configuration. File: \"{path}\". Error: \"{error}\""))
        }
        Content::Articles | Content::Icon => {
            (LogKind::Warning, format!("Failed to save RSS feed in '{path}', Reason: {error}"))
        }
        Content::Rules => {
            (LogKind::Critical, format!("Couldn't save RSS AutoDownloader data in {path}. Error: {error}"))
        }
    }
}
