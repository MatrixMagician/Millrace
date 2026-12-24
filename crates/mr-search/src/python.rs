//! Finds the Python interpreter. Ported from upstream's `src/base/utils/foreignapps.cpp`.

use std::future::pending;
use std::sync::Arc;
use std::time::Duration;

use mr_config::{SettingsStore, Utf8PathBuf};
use mr_core::{Log, LogKind};
use tokio::process::Command;
use tokio::sync::Mutex;
use tokio::time::timeout;

use crate::process::Process;
use crate::version::Version;

const MINIMUM: Version = Version::new(3, 13, 0);
/// How long Qt waits for a process unless told otherwise.
pub const PATIENCE: Duration = Duration::from_secs(30);

#[derive(Clone)]
struct Found {
    path: Utf8PathBuf,
    version: Version,
}

/// Remembers the interpreter until the settings name another one.
pub struct Python {
    settings: Arc<SettingsStore>,
    log: Arc<Log>,
    found: Mutex<Option<Found>>,
}

impl Python {
    pub fn new(settings: Arc<SettingsStore>, log: Arc<Log>) -> Self {
        Self { settings, log, found: Mutex::default() }
    }

    /// A path, or a name for the search path. As in upstream, one that is too old is used all the same.
    pub async fn find(&self) -> Option<Utf8PathBuf> {
        let preferred = self.settings.get("Preferences/Search/pythonExecutablePath", Utf8PathBuf::new());
        let mut found = self.found.lock().await;
        if preferred.as_str().is_empty() {
            if found.is_none() {
                *found = self.search().await;
            }
        } else if found.as_ref().is_none_or(|found| found.path != preferred) {
            *found = self.test(preferred.clone()).await;
            match &*found {
                Some(found) => drop(self.is_supported(found, LogKind::Warning)),
                None => {
                    let text = format!("Failed to find Python executable. Path: \"{preferred}\".");
                    self.log.add(LogKind::Warning, text);
                }
            }
        }
        found.as_ref().map(|found| found.path.clone())
    }

    async fn search(&self) -> Option<Found> {
        let mut last = None;
        for name in ["python3", "python"] {
            last = self.test(name.into()).await;
            match &last {
                Some(found) if self.is_supported(found, LogKind::Info) => return last,
                Some(_) => {}
                None => {
                    let path = std::env::var("PATH").unwrap_or_default();
                    let text =
                        format!("Failed to find `{name}` executable in PATH environment variable. PATH: \"{path}\"");
                    self.log.add(LogKind::Info, text);
                }
            }
        }
        self.log.add(LogKind::Warning, "Failed to find Python executable");
        last
    }

    fn is_supported(&self, found: &Found, kind: LogKind) -> bool {
        let Found { path, version } = found;
        if *version < MINIMUM {
            let text = format!(
                "Python failed to meet minimum version requirement. Path: \"{path}\". Found version: \"{version}\". Minimum supported version: \"{MINIMUM}\"."
            );
            self.log.add(kind, text);
        }
        *version >= MINIMUM
    }

    async fn test(&self, path: Utf8PathBuf) -> Option<Found> {
        let mut output = Vec::new();
        let process = Process::start(Command::new(&path).arg("--version")).ok()?;
        let run = process.run(pending(), |part| output.extend_from_slice(part));
        let ended = timeout(PATIENCE, run).await.ok()?.ok()?;
        ended.status.code()?;
        let output = if output.is_empty() { ended.errors } else { String::from_utf8_lossy(&output).into_owned() };
        let version = read_version(&output)?;
        self.log.add(LogKind::Info, format!("Found Python executable. Name: \"{path}\". Version: \"{version}\""));
        Some(Found { path, version })
    }
}

/// From an answer such as `Python 3.4.3 :: Anaconda 2.3.0 (64-bit)` or `Python 3.6.6+`.
fn read_version(output: &str) -> Option<Version> {
    let word = output.split_ascii_whitespace().nth(1)?;
    Version::parse(word.split(|letter: char| letter != '.' && !letter.is_ascii_digit()).next()?)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use mr_config::Utf8PathBuf;

    use super::read_version;
    use crate::testing::Rig;

    #[test]
    fn versions() {
        let version = |output| read_version(output).map(|version| version.to_string());
        assert_eq!(version("Python 3.4.3 :: Anaconda 2.3.0 (64-bit)").as_deref(), Some("3.4.3"));
        assert_eq!(version("Python  3.6.6+\n").as_deref(), Some("3.6.6"));
        assert_eq!(version("Python 3.14.0rc1").as_deref(), Some("3.14"));
        for output in ["", "Python", "Python x", "3.13"] {
            assert_eq!(version(output), None, "{output:?}");
        }
    }

    #[tokio::test]
    async fn an_interpreter_that_answers_on_standard_error() {
        let rig = Rig::new();
        let path = rig.root.join("python");
        fs::write(&path, "#!/bin/sh\necho Python 3.13.1 >&2\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        rig.settings.set("Preferences/Search/pythonExecutablePath", &path);
        assert_eq!(rig.plugins.python().await, Some(path.clone()));
        assert_eq!(rig.log(), [format!("Found Python executable. Name: \"{path}\". Version: \"3.13.1\"")]);

        // It is not asked again, and stays when the settings name none.
        fs::remove_file(&path).unwrap();
        assert_eq!(rig.plugins.python().await, Some(path.clone()));
        rig.settings.set("Preferences/Search/pythonExecutablePath", &Utf8PathBuf::new());
        assert_eq!(rig.plugins.python().await, Some(path));
    }
}
