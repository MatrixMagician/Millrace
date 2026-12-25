use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::{fs, io};

use camino::{Utf8Path, Utf8PathBuf};

use crate::ini::Settings;
use crate::value::Value;
use crate::variant::Variant;

/// One settings file. Changes stay in memory until `save`.
pub struct SettingsStore {
    path: Utf8PathBuf,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    values: BTreeMap<String, Value>,
    dirty: bool,
    revision: u64,
}

impl State {
    fn changed(&mut self) {
        self.dirty = true;
        self.revision += 1;
    }
}

impl SettingsStore {
    /// Reads the file. A missing file gives an empty store.
    pub fn open(path: Utf8PathBuf) -> io::Result<Self> {
        match newest_settings(&path)? {
            Some(newest) if newest != path => fs::rename(newest, &path)?,
            _ => {}
        }
        let state = State { values: read(&path)?, ..State::default() };
        Ok(Self { path, state: Mutex::new(state) })
    }

    /// Reads the file and leaves everything as it is, for a process beside the one that the file belongs to.
    pub fn peek(path: Utf8PathBuf) -> io::Result<Self> {
        let state = State { values: read(&path)?, ..State::default() };
        Ok(Self { path, state: Mutex::new(state) })
    }

    // Every change is a single map operation, so a panic elsewhere cannot leave it half done.
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The folder of the file, where themes are too.
    pub fn folder(&self) -> &Utf8Path {
        self.path.parent().unwrap_or(Utf8Path::new(""))
    }

    /// The stored value, or `default` when the key is missing or holds an unrelated type.
    pub fn get<T: Setting>(&self, key: &str, default: T) -> T {
        self.state().values.get(key).and_then(T::from_value).unwrap_or(default)
    }

    pub fn set<T: Setting>(&self, key: &str, value: &T) {
        let value = value.to_value();
        let mut state = self.state();
        if state.values.get(key) != Some(&value) {
            state.values.insert(key.to_owned(), value);
            state.changed();
        }
    }

    pub fn remove(&self, key: &str) {
        let mut state = self.state();
        if state.values.remove(key).is_some() {
            state.changed();
        }
    }

    /// Another number after every change, so that a reader can tell whether it has seen them all.
    pub fn revision(&self) -> u64 {
        self.state().revision
    }

    pub fn is_empty(&self) -> bool {
        self.state().values.is_empty()
    }

    pub fn contains(&self, key: &str) -> bool {
        self.state().values.contains_key(key)
    }

    /// Writes the file if anything changed. A file without write permission stays as it is.
    pub fn save(&self) -> io::Result<()> {
        let mut state = self.state();
        if !state.dirty {
            return Ok(());
        }
        let read_only = fs::metadata(&self.path).is_ok_and(|metadata| metadata.permissions().readonly());
        if !read_only {
            crate::write_atomic(&self.path, &Settings(state.values.clone()).to_bytes())?;
        }
        state.dirty = false;
        Ok(())
    }
}

/// Upstream writes `<name>_new` first. If it is still there, an earlier run stopped before the rename
/// and that file is the newer one. Returns `None` if there is neither.
pub fn newest_settings(path: &Utf8Path) -> io::Result<Option<Utf8PathBuf>> {
    let leftover = path.with_file_name(format!("{}_new.conf", path.file_stem().unwrap_or_default()));
    if !read(&leftover)?.is_empty() {
        return Ok(Some(leftover));
    }
    Ok(path.exists().then(|| path.to_owned()))
}

/// Upstream drops `@Invalid()` entries when it loads a file.
fn read(path: &Utf8Path) -> io::Result<BTreeMap<String, Value>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Settings::parse(&bytes).0.into_iter().filter(|(_, value)| *value != Value::Invalid).collect()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(error) => Err(error),
    }
}

/// A type that a setting can hold, converted the way `QVariant` converts it.
pub trait Setting: Sized {
    /// `None` when `QVariant::canConvert` would refuse.
    fn from_value(value: &Value) -> Option<Self>;
    fn to_value(&self) -> Value;
}

fn text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Bytes(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
        _ => None,
    }
}

/// The value as stored, for moving it to another key.
impl Setting for Value {
    fn from_value(value: &Value) -> Option<Self> {
        Some(value.clone())
    }

    fn to_value(&self) -> Value {
        self.clone()
    }
}

impl Setting for String {
    fn from_value(value: &Value) -> Option<Self> {
        text(value)
    }

    fn to_value(&self) -> Value {
        Value::String(self.clone())
    }
}

impl Setting for bool {
    fn from_value(value: &Value) -> Option<Self> {
        text(value).map(|text| !(text.is_empty() || text == "0" || text.eq_ignore_ascii_case("false")))
    }

    fn to_value(&self) -> Value {
        Value::String(self.to_string())
    }
}

macro_rules! number {
    ($($type:ty),*) => {
        $(impl Setting for $type {
            /// Text that is not a number becomes 0, as in Qt.
            fn from_value(value: &Value) -> Option<Self> {
                if let Value::Variant(Variant::UShort(number)) = value {
                    return Self::try_from(*number).ok();
                }
                text(value).map(|text| text.trim().parse().unwrap_or_default())
            }

            fn to_value(&self) -> Value {
                Value::String(self.to_string())
            }
        })*
    };
}

number!(i32, i64, u16, f64);

impl Setting for Vec<String> {
    fn from_value(value: &Value) -> Option<Self> {
        match value {
            Value::List(items) => Some(items.iter().filter_map(text).collect()),
            value => text(value).map(|text| vec![text]),
        }
    }

    fn to_value(&self) -> Value {
        match &self[..] {
            [] => Value::Invalid,
            [item] => Value::String(item.clone()),
            items => Value::List(items.iter().cloned().map(Value::String).collect()),
        }
    }
}

impl Setting for Vec<u8> {
    fn from_value(value: &Value) -> Option<Self> {
        match value {
            Value::Bytes(bytes) => Some(bytes.clone()),
            value => text(value).map(String::into_bytes),
        }
    }

    fn to_value(&self) -> Value {
        Value::Bytes(self.clone())
    }
}

impl Setting for Utf8PathBuf {
    fn from_value(value: &Value) -> Option<Self> {
        text(value).map(|text| crate::clean_path(&text))
    }

    fn to_value(&self) -> Value {
        Value::String(self.to_string())
    }
}
