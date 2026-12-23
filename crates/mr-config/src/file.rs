use std::fs::{self, OpenOptions, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

use camino::Utf8Path;

/// Replaces `path` in one step, so a crash leaves either the old content or the new. A new file is
/// for its owner only, because settings hold passwords. An old one keeps its permissions.
pub fn write_atomic(path: &Utf8Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temporary =
        Utf8Path::new(path.as_str()).with_file_name(format!("{}.new", path.file_name().unwrap_or_default()));
    let mode = fs::metadata(path).map_or(0o600, |metadata| metadata.permissions().mode() & 0o777);
    let mut options = OpenOptions::new();
    let created = options.create(true).write(true).truncate(true).mode(0o600).open(&temporary);
    let written = created.and_then(|mut file| {
        file.set_permissions(Permissions::from_mode(mode))?;
        file.write_all(bytes)?;
        file.sync_all()
    });
    written.and_then(|()| fs::rename(&temporary, path)).inspect_err(|_| {
        let _ = fs::remove_file(&temporary);
    })
}
