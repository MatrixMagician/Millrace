//! `--import-profile`: copies a qBittorrent profile into a new Millrace profile.

use std::fs;

use anyhow::{Context, Result, bail, ensure};
use mr_config::{Directories, Profile, Setting, Settings, Utf8Path, Utf8PathBuf, Value, write_atomic};
use nix::sys::signal::kill;
use nix::unistd::Pid;

use crate::upgrade;

const UPSTREAM: &str = "qBittorrent";

struct Source {
    config: Utf8PathBuf,
    data: Utf8PathBuf,
    /// The default save path that upstream uses for this profile.
    downloads: Option<Utf8PathBuf>,
}

impl Source {
    /// `directory` is what `--profile` was, the folder inside it, or a home directory.
    fn find(directory: &Utf8Path) -> Result<Self> {
        for base in [directory.join(UPSTREAM), directory.to_owned()] {
            if base.join("config/qBittorrent.conf").exists() {
                let downloads = Some(base.join("downloads"));
                return Ok(Self { config: base.join("config"), data: base.join("data"), downloads });
            }
        }
        let config = directory.join(".config").join(UPSTREAM);
        if config.join("qBittorrent.conf").exists() {
            return Ok(Self { config, data: directory.join(".local/share").join(UPSTREAM), downloads: None });
        }
        bail!("no qBittorrent profile in {directory}")
    }

    fn check_not_running(&self) -> Result<()> {
        let Ok(lock) = fs::read_to_string(self.config.join("lockfile")) else { return Ok(()) };
        let owner = lock.lines().next().and_then(|line| line.trim().parse().ok()).filter(|pid| *pid > 0);
        // Sending no signal only asks whether the process exists.
        let is_running = owner.is_some_and(|pid| kill(Pid::from_raw(pid), None).is_ok());
        ensure!(!is_running, "qBittorrent is running on this profile. Close it first");
        Ok(())
    }
}

/// Returns the number of torrents copied.
pub fn import(directory: &Utf8Path, target: &Profile) -> Result<usize> {
    let source = Source::find(directory)?;
    source.check_not_running()?;
    let Directories { config, data, .. } = &target.directories;
    for existing in [config, data] {
        let mut entries = fs::read_dir(existing)?;
        ensure!(entries.next().is_none(), "{existing} is not empty. Import needs a new profile");
    }

    let path = source.config.join("qBittorrent.conf");
    let settings = Settings::parse(&fs::read(&path).with_context(|| format!("reading {path}"))?);
    let settings = convert(settings, source.downloads.as_deref())?;

    for name in ["categories.json", "watched_folders.json", "plugins.json", "web_clientdata.json", "rss"] {
        copy(&source.config.join(name), &config.join(name))?;
    }
    for name in ["BT_backup", "torrents.db", "GeoDB", "nova3", "plugins", "rss"] {
        copy(&source.data.join(name), &data.join(name))?;
    }
    copy(&source.config.join("qBittorrent-data.conf"), &target.named_settings_path("-data"))?;
    // Last, because a profile with settings counts as complete.
    write_atomic(&target.settings_path(), &settings.to_bytes())?;

    let Ok(backup) = fs::read_dir(data.join("BT_backup")) else { return Ok(0) };
    let is_torrent = |name: &str| name.ends_with(".fastresume");
    Ok(backup.filter_map(Result::ok).filter(|entry| entry.file_name().to_str().is_some_and(is_torrent)).count())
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
