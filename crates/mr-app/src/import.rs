//! `--import-profile`: copies a qBittorrent profile into a new Millrace profile.

use std::fs;
use std::path::absolute;
use std::sync::Arc;

use anyhow::{Context, Result, bail, ensure};
use mr_config::{
    Directories, Profile, Setting, Settings, SettingsStore, Utf8Path, Utf8PathBuf, Value, clean_path, newest_settings,
    write_atomic,
};
use mr_core::{SessionSettings, adopt_torrents};
use nix::errno::Errno;
use nix::sys::signal::kill;
use nix::unistd::{Pid, gethostname};

use crate::upgrade;

const UPSTREAM: &str = "qBittorrent";
/// Exists while a profile is only partly copied.
const MARKER: &str = "import-unfinished";

struct Source {
    config: Utf8PathBuf,
    data: Utf8PathBuf,
    /// What `--relative-fastresume` made saved paths relative to.
    base: Utf8PathBuf,
    /// The default save path that upstream uses for this profile.
    downloads: Option<Utf8PathBuf>,
}

impl Source {
    /// `directory` is what `--profile` was, the folder inside it, or a home directory.
    fn find(directory: &Utf8Path) -> Result<Self> {
        // The settings will name folders below it, wherever the program starts from.
        let directory = absolute(directory)?;
        let directory = clean_path(directory.to_str().context("the path is not UTF-8")?);
        let has_settings = |config: &Utf8Path| Ok::<_, anyhow::Error>(settings_file(config, "")?.is_some());
        for base in [directory.join(UPSTREAM), directory.clone()] {
            if has_settings(&base.join("config"))? {
                let downloads = Some(base.join("downloads"));
                return Ok(Self { config: base.join("config"), data: base.join("data"), base, downloads });
            }
        }
        let config = directory.join(".config").join(UPSTREAM);
        if has_settings(&config)? {
            let data = directory.join(".local/share").join(UPSTREAM);
            return Ok(Self { config, data, base: directory, downloads: None });
        }
        bail!("no qBittorrent profile in {directory}")
    }

    /// The lock file names a process, its program and its computer, as `QLockFile` writes them.
    fn check_not_running(&self) -> Result<()> {
        let path = self.config.join("lockfile");
        let Ok(lock) = fs::read_to_string(&path) else { return Ok(()) };
        let mut lines = lock.lines();
        let owner = lines.next().and_then(|line| line.trim().parse().ok()).filter(|pid| *pid > 0);
        let host = lines.nth(1).unwrap_or_default();
        let is_here = host.is_empty() || gethostname().is_ok_and(|name| name.to_str() == Some(host));
        // Sending no signal only asks whether the process exists. It may belong to another user.
        let is_gone = owner.is_none_or(|pid| kill(Pid::from_raw(pid), None) == Err(Errno::ESRCH));
        ensure!(
            is_here && is_gone,
            "qBittorrent may be running on this profile. Close it, or delete {path} if it does not run"
        );
        Ok(())
    }
}

/// The settings file whose name ends in `suffix`.
fn settings_file(config: &Utf8Path, suffix: &str) -> Result<Option<Utf8PathBuf>> {
    let path = config.join(format!("{UPSTREAM}{suffix}.conf"));
    newest_settings(&path).with_context(|| format!("reading {path}"))
}

/// Fails if an earlier import stopped halfway.
pub fn check_finished(profile: &Profile) -> Result<()> {
    let is_finished = !profile.directories.config.join(MARKER).exists();
    ensure!(is_finished, "an import into this profile did not finish. Run it again with --import-profile");
    Ok(())
}

/// Returns the number of torrents copied. The caller holds the lock of `target`.
pub fn import(directory: &Utf8Path, target: &Profile) -> Result<usize> {
    let source = Source::find(directory)?;
    source.check_not_running()?;
    let path = settings_file(&source.config, "")?.context("the settings are gone")?;
    let settings = Settings::parse(&fs::read(&path).with_context(|| format!("reading {path}"))?);
    let settings = convert(settings, source.downloads.as_deref())?;

    let Directories { config, data, .. } = &target.directories;
    let marker = config.join(MARKER);
    if marker.exists() {
        // Everything here is a copy that the last import made.
        clear(config)?;
        clear(data)?;
    }
    for existing in [config, data] {
        let is_empty = entries(existing)?.iter().all(|path| path.ends_with(MARKER));
        ensure!(is_empty, "{existing} is not empty. Import needs a new profile");
    }
    write_atomic(&marker, b"")?;

    for name in ["categories.json", "watched_folders.json", "plugins.json", "rss"] {
        copy(&source.config.join(name), &config.join(name))?;
    }
    // Upstream leaves the other two files of a database behind if it crashed.
    for name in ["torrents.db", "torrents.db-wal", "torrents.db-shm"] {
        copy(&source.data.join(name), &data.join(name))?;
    }
    // `backup` has the torrent files that the database next to it lists.
    for name in
        ["BT_backup", "BackupTorrentFiles.db", "backup", "GeoDB", "nova3", "plugins", "rss", "web_clientdata.json"]
    {
        copy(&source.data.join(name), &data.join(name))?;
    }
    for suffix in ["-data", "-rss"] {
        if let Some(path) = settings_file(&source.config, suffix)? {
            copy(&path, &target.named_settings_path(suffix))?;
        }
    }
    write_atomic(&target.settings_path(), &settings.to_bytes())?;
    let settings = SettingsStore::open(target.settings_path())?;
    let limits = SessionSettings::new(Arc::new(settings), target.directories.downloads.clone()).load_limits();
    let torrents = adopt_torrents(target, &source.base, limits).context("reading the saved torrents")?;
    fs::remove_file(marker)?;
    Ok(torrents)
}

/// What is in a profile directory, apart from the lock that this program holds.
fn entries(directory: &Utf8Path) -> Result<Vec<Utf8PathBuf>> {
    let mut found = Vec::new();
    for entry in directory.read_dir_utf8()? {
        let entry = entry?;
        if entry.file_name() != crate::instance::LOCK_FILE {
            found.push(entry.into_path());
        }
    }
    Ok(found)
}

/// Keeps the marker, so that another interruption is noticed too.
fn clear(directory: &Utf8Path) -> Result<()> {
    for path in entries(directory)?.into_iter().filter(|path| !path.ends_with(MARKER)) {
        let removed = if path.is_dir() { fs::remove_dir_all(&path) } else { fs::remove_file(&path) };
        removed.with_context(|| format!("removing {path}"))?;
    }
    Ok(())
}

/// Leaves out what only Qt can use, which are window sizes, positions and column layouts.
fn convert(mut settings: Settings, downloads: Option<&Utf8Path>) -> Result<Settings> {
    // Older settings are brought up to date when the program first starts on them.
    let version = settings.0.get(upgrade::VERSION_KEY).and_then(i32::from_value).unwrap_or(0);
    ensure!(version <= upgrade::VERSION, "the profile is from a newer qBittorrent than {}", crate::UPSTREAM_VERSION);
    const GEOMETRY: [&str; 3] = ["@Size", "@Point", "@Rect"];
    const LAYOUT: [&str; 5] = ["HeaderState", "SplitterState", "SplitterSizes", "ViewState", "geometrySize"];
    settings.0.retain(|key, value| {
        let is_geometry = matches!(value, Value::Opaque(text) if GEOMETRY.iter().any(|tag| text.starts_with(tag)));
        !is_geometry && !key.starts_with("GUI/Qt6/") && !LAYOUT.iter().any(|end| key.ends_with(end))
    });
    // Without this, torrents that follow the default would move to Millrace's own.
    if let Some(downloads) = downloads {
        let default = || downloads.to_owned().to_value();
        settings.0.entry("BitTorrent/Session/DefaultSavePath".to_owned()).or_insert_with(default);
    }
    Ok(settings)
}

/// Copies a file or a folder. A missing source is no error, because most parts are optional.
fn copy(from: &Utf8Path, to: &Utf8Path) -> Result<()> {
    if from.is_dir() {
        fs::create_dir_all(to)?;
        for entry in from.read_dir_utf8()? {
            let entry = entry?;
            copy(entry.path(), &to.join(entry.file_name()))?;
        }
    } else if from.exists() {
        fs::copy(from, to).with_context(|| format!("copying {from}"))?;
    }
    Ok(())
}
