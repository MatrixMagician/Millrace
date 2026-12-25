//! The log on disk. Ported from upstream's `filelogger.cpp`.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use jiff::{Timestamp, ToSpan, ZonedDateTime, tz::TimeZone};
use mr_config::{Profile, SettingsStore, Utf8PathBuf};
use mr_core::{Log, LogKind, LogMessage};

const FILE_NAME: &str = "millrace.log";

/// Follows the settings of the log file while the program runs.
pub struct LogFile {
    settings: Arc<SettingsStore>,
    data_folder: Utf8PathBuf,
    current: Mutex<Current>,
}

#[derive(Default)]
struct Current {
    /// `None` while the settings turn the file off.
    folder: Option<Utf8PathBuf>,
    /// Also `None` if the file could not be opened. It is tried again with another folder.
    file: Option<OpenFile>,
    /// Messages up to this one were written when the file was switched on.
    caught_up_to: Option<u64>,
}

struct OpenFile {
    path: Utf8PathBuf,
    file: File,
    size: u64,
    /// `None` lets the file grow.
    max_size: Option<u64>,
}

impl LogFile {
    pub fn new(settings: Arc<SettingsStore>, profile: &Profile) -> Self {
        Self { settings, data_folder: profile.directories.data.clone(), current: Mutex::default() }
    }

    fn lock(&self) -> MutexGuard<'_, Current> {
        self.current.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn write(&self, message: &LogMessage) {
        let mut current = self.lock();
        if current.caught_up_to.is_some_and(|last| message.id <= last) {
            return;
        }
        if let Some(file) = &mut current.file
            && let Err(error) = file.write(message)
        {
            eprintln!("cannot write the log file: {error}");
        }
    }

    /// Takes over what the settings say now.
    pub fn apply_settings(&self, log: &Log) {
        // The log calls `write`, so the lock has to be free again by then.
        if let Err(error) = self.update(log) {
            let text = format!(
                "An error occurred while trying to open the log file. Logging to file is disabled. Error: \"{error}\"."
            );
            log.add(LogKind::Critical, text);
        }
    }

    fn update(&self, log: &Log) -> io::Result<()> {
        let settings = &self.settings;
        let key = |name| format!("Application/FileLogger/{name}");
        let mut current = self.lock();
        if !settings.get(&key("Enabled"), true) {
            *current = Current::default();
            return Ok(());
        }
        let folder = self.data_folder.join(settings.get(&key("Path"), Utf8PathBuf::from("logs")));
        let was_off = current.folder.is_none();
        if current.folder.as_ref() != Some(&folder) {
            current.file = None;
            current.folder = Some(folder.clone());
            current.file = Some(OpenFile::open(&folder)?);
        }
        let Some(file) = &mut current.file else { return Ok(()) };
        let max_size = settings.get(&key("MaxSizeBytes"), 65 * 1024).clamp(1024, 1000 * 1024 * 1024);
        file.max_size = settings.get(&key("Backup"), true).then_some(i64::unsigned_abs(max_size));
        if was_off {
            let messages = log.since(None);
            for message in &messages {
                file.write(message)?;
            }
            current.caught_up_to = messages.last().map(|message| message.id);
        }
        if settings.get(&key("DeleteOld"), true) {
            let age: i64 = settings.get(&key("Age"), 1);
            delete_old(&folder, age.clamp(1, 365), settings.get(&key("AgeType"), 1))?;
        }
        Ok(())
    }
}

impl OpenFile {
    fn open(folder: &Utf8PathBuf) -> io::Result<Self> {
        fs::create_dir_all(folder)?;
        let path = folder.join(FILE_NAME);
        let file = append_to(&path)?;
        let size = file.metadata()?.len();
        Ok(Self { path, file, size, max_size: None })
    }

    fn write(&mut self, message: &LogMessage) -> io::Result<()> {
        let mark = match message.kind {
            LogKind::Normal => 'N',
            LogKind::Info => 'I',
            LogKind::Warning => 'W',
            LogKind::Critical => 'C',
        };
        let seconds = i64::try_from(message.unix_seconds).unwrap_or(i64::MAX);
        let time = Timestamp::from_second(seconds).unwrap_or(Timestamp::MAX).to_zoned_datetime(TimeZone::system());
        let line = format!("({mark}) {} - {}\n", time.strftime("%Y-%m-%dT%H:%M:%S"), message.text);
        self.file.write_all(line.as_bytes())?;
        self.size += line.len() as u64;
        if self.max_size.is_some_and(|max| self.size >= max) {
            let names = std::iter::once(String::new()).chain((1..).map(|number: u32| number.to_string()));
            let mut backups = names.map(|suffix| Utf8PathBuf::from(format!("{}.bak{suffix}", self.path)));
            let backup = backups.find(|backup| !backup.exists()).expect("the numbers do not end");
            fs::rename(&self.path, backup)?;
            self.file = append_to(&self.path)?;
            self.size = 0;
        }
        Ok(())
    }
}

fn append_to(path: &Utf8PathBuf) -> io::Result<File> {
    OpenOptions::new().create(true).append(true).mode(0o600).open(path)
}

/// Unit 0 is days, 1 is months and 2 is years.
fn delete_old(folder: &Utf8PathBuf, age: i64, unit: i32) -> io::Result<()> {
    let span = match unit {
        0 => age.days(),
        1 => age.months(),
        _ => age.years(),
    };
    let oldest = ZonedDateTime::now().checked_sub(span).map_err(io::Error::other)?;
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let is_backup = entry.file_name().to_str().is_some_and(|name| name.starts_with("millrace.log.bak"));
        if is_backup && Timestamp::try_from(entry.metadata()?.modified()?).is_ok_and(|time| time < oldest.timestamp()) {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}
