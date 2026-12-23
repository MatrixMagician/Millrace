use std::fs::{self, File};
use std::io::{self, Write};

use camino::Utf8Path;

/// Replaces `path` in one step, so a crash leaves either the old content or the new.
pub fn write_atomic(path: &Utf8Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temporary =
        Utf8Path::new(path.as_str()).with_file_name(format!("{}.new", path.file_name().unwrap_or_default()));
    let written = File::create(&temporary).and_then(|mut file| {
        file.write_all(bytes)?;
        file.sync_all()
    });
    written.and_then(|()| fs::rename(&temporary, path)).inspect_err(|_| {
        let _ = fs::remove_file(&temporary);
    })
}
