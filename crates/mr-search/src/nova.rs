//! The files of nova3 in the data folder. Ported from `updateNova`, `getPluginVersion` and
//! `clearPythonCache` in upstream's `searchpluginmanager.cpp`.

use std::io;
use std::{fs, str};

use mr_config::{Utf8Path, write_atomic};
use mr_core::{Log, LogKind};

use crate::version::Version;

macro_rules! bundled {
    ($($name:literal),*) => {
        [$(($name, include_bytes!(concat!("../../../vendor/upstream/src/searchengine/nova3/", $name)))),*]
    };
}

/// Those that upstream lists in `searchengine.qrc`.
const BUNDLED: [(&str, &[u8]); 5] = bundled!["helpers.py", "nova2.py", "nova2dl.py", "novaprinter.py", "socks.py"];

/// Creates the folder, and replaces files that are older than ours.
pub fn update(folder: &Utf8Path, log: &Log) -> io::Result<()> {
    fs::create_dir_all(folder.join("engines"))?;
    for package in ["__init__.py", "engines/__init__.py"] {
        fs::write(folder.join(package), "")?;
    }
    for (name, content) in BUNDLED {
        let path = folder.join(name);
        if version_in(content).unwrap_or_default() > file_version(&path, log) {
            write_atomic(&path, content)?;
        }
    }
    Ok(())
}

/// 0 if the file is missing or names no version.
pub fn file_version(path: &Utf8Path, log: &Log) -> Version {
    let Ok(content) = fs::read(path) else { return Version::default() };
    version_in(&content).unwrap_or_else(|wrong| {
        if let Some(wrong) = wrong {
            let name = path.file_name().unwrap_or_default();
            log.add(LogKind::Warning, format!("Search plugin '{name}' contains invalid version string ('{wrong}')"));
        }
        Version::default()
    })
}

/// Finds a line such as `# VERSION: 1.2`. The error is the text of a version that is wrong.
fn version_in(content: &[u8]) -> Result<Version, Option<String>> {
    /// Upstream reads this much at a time, and takes the rest of a longer line for another one.
    const LINE: usize = 22;
    const MARK: &str = "#VERSION:";
    for line in content.split_inclusive(|byte| *byte == b'\n').flat_map(|line| line.chunks(LINE)) {
        let line = String::from_utf8_lossy(line).replace(' ', "").replace("\r\n", "\n");
        if let Some(version) = line.get(MARK.len()..).filter(|_| line[..MARK.len()].eq_ignore_ascii_case(MARK)) {
            return Version::parse(version).ok_or_else(|| Some(version.to_owned()));
        }
    }
    Err(None)
}

/// Python would otherwise go on with the old plugin if the new file has the same size and time.
pub fn clear_cache(folder: &Utf8Path) {
    for entry in folder.read_dir_utf8().into_iter().flatten().flatten() {
        let path = entry.path();
        // A link is not followed. What cannot be removed stays, as in upstream.
        let is_folder = entry.file_type().is_ok_and(|kind| kind.is_dir());
        if is_folder && entry.file_name() == "__pycache__" {
            let _ = fs::remove_dir_all(path);
        } else if is_folder {
            clear_cache(path);
        } else if path.extension() == Some("pyc") {
            let _ = fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use mr_config::Utf8PathBuf;
    use mr_core::Log;

    use super::{BUNDLED, clear_cache, update, version_in};

    /// The expected values are those that upstream shows for such files.
    #[test]
    fn versions() {
        let version = |text: &str| version_in(text.as_bytes()).map(|version| version.to_string());
        let wrong = |text: &str| Err(Some(text.to_owned()));
        assert_eq!(version("import os\n# VERSION: 1.10\n"), Ok("1.10".to_owned()));
        assert_eq!(version("#version:3\r\n"), Ok("3".to_owned()));
        assert_eq!(version("# VERSION: 1.x\n# VERSION: 2.0\n"), wrong("1.x\n"));
        assert_eq!(version("# VERSION:           12.3\n"), Ok("1".to_owned()));
        assert_eq!(version("# VERSION:            12.3\n"), wrong(""));
        assert_eq!(version("é = 1\nclass a:\n"), Err(None));
    }

    #[test]
    fn older_files_are_replaced() {
        let directory = tempfile::tempdir().unwrap();
        let folder = Utf8PathBuf::from_path_buf(directory.path().join("nova3")).unwrap();
        let log = Log::default();
        update(&folder, &log).unwrap();
        for (name, content) in BUNDLED {
            assert_eq!(fs::read(folder.join(name)).unwrap(), content, "{name}");
        }
        // Upstream's file is empty too.
        assert_eq!(fs::read(folder.join("__init__.py")).unwrap(), b"");
        // The versions of the vendored files are 1.59 and 1.54.
        fs::write(folder.join("helpers.py"), "# VERSION: 1.58\n").unwrap();
        fs::write(folder.join("nova2.py"), "# VERSION: 1.55\n").unwrap();
        fs::write(folder.join("socks.py"), "").unwrap();
        fs::write(folder.join("engines/mine.py"), "x").unwrap();
        update(&folder, &log).unwrap();
        assert_eq!(fs::read(folder.join("helpers.py")).unwrap(), BUNDLED[0].1);
        assert_eq!(fs::read_to_string(folder.join("nova2.py")).unwrap(), "# VERSION: 1.55\n");
        assert_eq!(fs::read(folder.join("socks.py")).unwrap(), BUNDLED[4].1);
        assert_eq!(fs::read_to_string(folder.join("engines/mine.py")).unwrap(), "x");
        assert!(log.since(None).is_empty());
    }

    #[test]
    fn only_the_cache_is_cleared() {
        let directory = tempfile::tempdir().unwrap();
        let folder = Utf8PathBuf::from_path_buf(directory.path().to_owned()).unwrap();
        fs::create_dir_all(folder.join("engines/__pycache__")).unwrap();
        for name in ["engines/__pycache__/a.pyc", "engines/a.pyc", "engines/a.py"] {
            fs::write(folder.join(name), "").unwrap();
        }
        clear_cache(&folder);
        let left: Vec<_> = folder.join("engines").read_dir_utf8().unwrap().flatten().collect();
        assert_eq!(left.iter().map(|entry| entry.file_name()).collect::<Vec<_>>(), ["a.py"]);
    }
}
