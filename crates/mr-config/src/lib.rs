//! The profile directory and the settings stored in it, in upstream's layout and formats.

mod date_time;
mod file;
mod ini;
mod path;
mod profile;
mod store;
mod value;
mod variant;

pub use camino::{Utf8Path, Utf8PathBuf};
pub use date_time::DateTime;
pub use file::write_atomic;
pub use ini::Settings;
pub use path::{clean_path, relative_path};
pub use profile::{Directories, Profile, ProfileOptions};
pub use store::{Setting, SettingsStore, newest_settings};
pub use value::Value;
pub use variant::{FileItem, HashItem, NestedHash, Variant};

/// The directory and settings file name.
pub const APP_NAME: &str = "millrace";
