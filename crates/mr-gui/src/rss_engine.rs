//! What the RSS tab needs from the rest of the program, and the cache of the images in articles.

use std::collections::HashSet;
use std::io;
use std::sync::{Arc, Mutex, PoisonError};

use gtk4::glib;
use mr_config::{Utf8Path, Utf8PathBuf, write_atomic};
use mr_core::Log;
use mr_net::{Downloaded, Downloader};
use mr_rss::Rss;
use tokio::runtime::Handle;

use crate::favicons::Fetched;

/// In bytes, as in upstream.
const LARGEST_CACHE: u64 = 50 << 20;
/// Upstream has no limit, but any feed can name what it likes.
const LARGEST_IMAGE: u64 = 10 << 20;

#[derive(Clone)]
pub struct RssEngine {
    pub rss: Rss,
    pub images: Arc<Images>,
    pub log: Arc<Log>,
    pub runtime: Handle,
}

impl RssEngine {
    /// Many calls start work on the runtime, which the thread of the window is not part of.
    pub fn with<T>(&self, work: impl FnOnce(&Rss) -> T) -> T {
        let _guard = self.runtime.enter();
        work(&self.rss)
    }

    pub fn image(&self, url: String) -> Fetched {
        let images = Arc::clone(&self.images);
        let image = self.runtime.spawn(async move { images.get(url).await });
        Box::pin(async move { image.await.ok().flatten() })
    }
}

pub struct Images {
    folder: Utf8PathBuf,
    downloader: Downloader,
    /// Those that failed. They are not asked for again until the next start.
    failed: Mutex<HashSet<String>>,
}

impl Images {
    /// `cache` is the cache folder of the profile.
    pub fn new(cache: &Utf8Path, downloader: Downloader) -> Self {
        Self { folder: cache.join("rss"), downloader, failed: Mutex::default() }
    }

    async fn get(&self, url: String) -> Option<Vec<u8>> {
        let name = glib::compute_checksum_for_string(glib::ChecksumType::Sha256, &url)?;
        let file = self.folder.join(name.as_str());
        if let Ok(image) = tokio::fs::read(&file).await {
            return Some(image);
        }
        if self.failed.lock().unwrap_or_else(PoisonError::into_inner).contains(&url) {
            return None;
        }
        let Ok(Downloaded::Data(image)) = self.downloader.download_image(&url, LARGEST_IMAGE).await else {
            self.failed.lock().unwrap_or_else(PoisonError::into_inner).insert(url);
            return None;
        };
        let (folder, saved) = (self.folder.clone(), image.clone());
        let save = move || {
            std::fs::create_dir_all(&folder)?;
            write_atomic(&file, &saved)?;
            trim(&folder, LARGEST_CACHE)
        };
        // Without the cache, the image only has to be downloaded again.
        let _ = tokio::task::spawn_blocking(save).await;
        Some(image)
    }
}

/// Removes the oldest files until the others fit.
fn trim(folder: &Utf8Path, most: u64) -> io::Result<()> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        let data = entry.metadata()?;
        files.push((data.modified()?, data.len(), entry.path()));
    }
    files.sort();
    let mut size: u64 = files.iter().map(|(_, size, _)| size).sum();
    for (_, length, path) in files {
        if size <= most {
            break;
        }
        std::fs::remove_file(path)?;
        size -= length;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs::{self, File};
    use std::time::{Duration, SystemTime};

    use super::*;

    #[test]
    fn the_oldest_images_go_first() {
        let folder = tempfile::tempdir().unwrap();
        let folder = Utf8Path::from_path(folder.path()).unwrap();
        for (name, age) in [("old", 30), ("new", 10), ("older", 40)] {
            fs::write(folder.join(name), [0; 10]).unwrap();
            let file = File::options().write(true).open(folder.join(name)).unwrap();
            file.set_modified(SystemTime::now() - Duration::from_secs(age)).unwrap();
        }
        let exist = || ["older", "old", "new"].map(|name| folder.join(name).exists());
        trim(folder, 30).unwrap();
        assert_eq!(exist(), [true, true, true]);
        trim(folder, 15).unwrap();
        assert_eq!(exist(), [false, false, true]);
    }
}
