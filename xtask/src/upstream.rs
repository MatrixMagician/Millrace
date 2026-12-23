//! The pinned upstream tree. `MR_UPSTREAM_DIR` points at an existing clone.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, ensure};

pub const REPOSITORY: &str = "https://github.com/qbittorrent/qBittorrent";
pub const TAG: &str = "release-5.3.1";
pub const COMMIT: &str = "f3cfbccd42dc07e7aa174b525f6d6dfd2d0595a0";

pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask sits one level below the repository root")
        .to_owned()
}

/// Returns a clean upstream tree at `COMMIT`, cloning it on first use.
pub fn tree() -> Result<PathBuf> {
    let dir = match std::env::var_os("MR_UPSTREAM_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => repo_root().join("target/upstream").join(TAG),
    };
    if !dir.exists() {
        let status = Command::new("git")
            .args([
                "clone", "--quiet", "--depth", "1", "--branch", TAG, REPOSITORY,
            ])
            .arg(&dir)
            .status()
            .context("running git clone")?;
        ensure!(status.success(), "git clone of {REPOSITORY} failed");
    }
    let head = git(&dir, &["rev-parse", "HEAD"])?;
    ensure!(
        head.trim() == COMMIT,
        "{} is at {}, expected {COMMIT}",
        dir.display(),
        head.trim()
    );
    let changes = git(&dir, &["status", "--porcelain"])?;
    ensure!(
        changes.is_empty(),
        "{} has local changes:\n{changes}",
        dir.display()
    );
    Ok(dir)
}

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git").arg("-C").arg(dir).args(args).output()?;
    ensure!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?)
}
