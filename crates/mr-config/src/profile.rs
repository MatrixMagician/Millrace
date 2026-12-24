use std::{env, fs, io};

use camino::{Utf8Path, Utf8PathBuf};

use crate::path::{clean_path, relative_path};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProfileOptions {
    /// `--profile`. Without it the profile follows the XDG base directories.
    pub root: Option<Utf8PathBuf>,
    /// `--configuration`. Appended to the application directory name.
    pub configuration: String,
    /// `--relative-fastresume`.
    pub relative_paths: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Directories {
    pub config: Utf8PathBuf,
    pub data: Utf8PathBuf,
    pub cache: Utf8PathBuf,
    pub downloads: Utf8PathBuf,
}

/// Where a program keeps its files. Ported from upstream's `profile_p.cpp`.
#[derive(Clone, Debug)]
pub struct Profile {
    pub directories: Directories,
    app_name: String,
    /// Saved paths are relative to this directory when set.
    portable_base: Option<Utf8PathBuf>,
}

impl Profile {
    /// Creates the directories that are missing.
    pub fn open(app_name: &str, options: &ProfileOptions) -> io::Result<Self> {
        let suffix =
            if options.configuration.is_empty() { String::new() } else { format!("_{}", options.configuration) };
        let name = format!("{app_name}{suffix}");
        let (base, directories) = match &options.root {
            Some(root) => {
                let base = absolute(root)?.join(name);
                let at = |directory| base.join(directory);
                let directories = Directories {
                    config: at("config"),
                    data: at("data"),
                    cache: at("cache"),
                    downloads: at("downloads"),
                };
                (base, directories)
            }
            None => {
                let home = env::home_dir().and_then(|home| Utf8PathBuf::from_path_buf(home).ok());
                let home = home.ok_or_else(|| io::Error::other("the home directory is unknown or not UTF-8"))?;
                let xdg = |variable, fallback| xdg_directory(variable).unwrap_or_else(|| home.join(fallback));
                let config = xdg("XDG_CONFIG_HOME", ".config");
                let directories = Directories {
                    downloads: download_directory(&config, &home).unwrap_or_else(|| home.join("Downloads")),
                    config: config.join(&name),
                    data: xdg("XDG_DATA_HOME", ".local/share").join(&name),
                    cache: xdg("XDG_CACHE_HOME", ".cache").join(&name),
                };
                (home, directories)
            }
        };
        for directory in [&directories.config, &directories.data, &directories.cache] {
            fs::create_dir_all(directory)?;
        }
        Ok(Self { directories, app_name: app_name.to_owned(), portable_base: options.relative_paths.then_some(base) })
    }

    /// The main settings file.
    pub fn settings_path(&self) -> Utf8PathBuf {
        self.named_settings_path("")
    }

    /// A second settings file, such as `-data` for the all-time totals.
    pub fn named_settings_path(&self, suffix: &str) -> Utf8PathBuf {
        self.directories.config.join(format!("{}{suffix}.conf", self.app_name))
    }

    /// The same directories, with every saved path taken as it is.
    pub fn with_absolute_paths(&self) -> Self {
        Self { portable_base: None, ..self.clone() }
    }

    pub fn to_portable(&self, path: &Utf8Path) -> Utf8PathBuf {
        match &self.portable_base {
            Some(base) if path.is_absolute() => relative_path(base, path),
            _ => path.to_owned(),
        }
    }

    pub fn from_portable(&self, path: &Utf8Path) -> Utf8PathBuf {
        match &self.portable_base {
            Some(base) if !path.as_str().is_empty() && path.is_relative() => clean_path(base.join(path).as_str()),
            _ => path.to_owned(),
        }
    }
}

fn absolute(path: &Utf8Path) -> io::Result<Utf8PathBuf> {
    let path = std::path::absolute(path)?;
    let path = Utf8PathBuf::from_path_buf(path).map_err(|_| io::Error::other("the profile path is not UTF-8"))?;
    Ok(clean_path(path.as_str()))
}

/// The base directory specification says to ignore relative values.
fn xdg_directory(variable: &str) -> Option<Utf8PathBuf> {
    env::var(variable).ok().map(Utf8PathBuf::from).filter(|path| path.is_absolute())
}

/// `XDG_DOWNLOAD_DIR` from `user-dirs.dirs`, which holds lines such as `XDG_DOWNLOAD_DIR="$HOME/Downloads"`.
fn download_directory(config: &Utf8Path, home: &Utf8Path) -> Option<Utf8PathBuf> {
    let text = fs::read_to_string(config.join("user-dirs.dirs")).ok()?;
    let value = text.lines().find_map(|line| line.trim().strip_prefix("XDG_DOWNLOAD_DIR="))?.trim_matches('"');
    let path = match value.strip_prefix("$HOME") {
        Some(rest) => home.join(rest.trim_start_matches('/')),
        None => value.into(),
    };
    path.is_absolute().then_some(path)
}
