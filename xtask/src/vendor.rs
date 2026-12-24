//! Copies upstream assets into the repository unmodified.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Result, ensure};
use walkdir::WalkDir;

use crate::upstream::repo_root;

/// Upstream directories and files the build consumes. `src/lang` (38 MB) joins when `mr-i18n` needs it.
const ASSETS: &[&str] = &[
    "src/icons",
    "src/webui/www",
    "src/searchengine/nova3",
    "test/testdata",
    "src/gui/thanks.html",
    "src/gui/translators.html",
];

type Files = BTreeMap<PathBuf, Vec<u8>>;

pub fn run(upstream: &Path, check: bool) -> Result<()> {
    let vendor = repo_root().join("vendor/upstream");
    let mut total = 0;
    for asset in ASSETS {
        let wanted = read_dir(&upstream.join(asset))?;
        ensure!(!wanted.is_empty(), "upstream has no files under {asset}");
        total += wanted.len();
        let target = vendor.join(asset);
        if check {
            let present = read_dir(&target)?;
            let differing: Vec<_> =
                wanted.keys().chain(present.keys()).filter(|path| wanted.get(*path) != present.get(*path)).collect();
            ensure!(differing.is_empty(), "{asset} differs from upstream: {differing:?}");
            continue;
        }
        if target.is_dir() {
            fs::remove_dir_all(&target)?;
        }
        for (path, bytes) in wanted {
            // The path of a single file is empty, and joining that would add a slash.
            let path = if path.as_os_str().is_empty() { target.clone() } else { target.join(path) };
            fs::create_dir_all(path.parent().expect("vendored files have a parent"))?;
            fs::write(path, bytes)?;
        }
    }
    println!("{total} files {}", if check { "match upstream" } else { "vendored" });
    Ok(())
}

fn read_dir(root: &Path) -> Result<Files> {
    let mut files = Files::new();
    if root.exists() {
        for entry in WalkDir::new(root) {
            let entry = entry?;
            if entry.file_type().is_file() {
                let path = entry.path().strip_prefix(root)?.to_owned();
                files.insert(path, fs::read(entry.path())?);
            }
        }
    }
    Ok(files)
}
