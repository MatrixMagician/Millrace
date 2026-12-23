//! The log on disk. Ported from upstream's `filelogger.cpp`.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;

use jiff::{Timestamp, ToSpan, ZonedDateTime, tz::TimeZone};
use mr_config::{Profile, SettingsStore, Utf8PathBuf};
use mr_core::{LogKind, LogMessage};

const FILE_NAME: &str = "millrace.log";

pub struct FileLog {
    path: Utf8PathBuf,
    file: File,
    size: u64,
    /// `None` lets the file grow.
    max_size: Option<u64>,
}

impl FileLog {
    /// Returns `None` when the settings turn the file off.
    pub fn open(settings: &SettingsStore, profile: &Profile) -> io::Result<Option<Self>> {
        let key = |name| format!("Application/FileLogger/{name}");
        if !settings.get(&key("Enabled"), true) {
            return Ok(None);
        }
        let folder = profile.directories.data.join(settings.get(&key("Path"), Utf8PathBuf::from("logs")));
        fs::create_dir_all(&folder)?;
        let path = folder.join(FILE_NAME);
        if settings.get(&key("DeleteOld"), true) {
            let age: i64 = settings.get(&key("Age"), 1);
            delete_old(&folder, age.clamp(1, 365), settings.get(&key("AgeType"), 1))?;
        }
        let max_size = settings.get(&key("MaxSizeBytes"), 65 * 1024).clamp(1024, 1000 * 1024 * 1024);
        let file = append_to(&path)?;
        let size = file.metadata()?.len();
        let rotates = settings.get(&key("Backup"), true);
        Ok(Some(Self { path, file, size, max_size: rotates.then_some(i64::unsigned_abs(max_size)) }))
    }

    pub fn write(&mut self, message: &LogMessage) -> io::Result<()> {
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
