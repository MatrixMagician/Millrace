//! Which country an address is in. Ported from upstream's `src/base/net/geoipmanager.cpp`.

use std::fs::File;
use std::io::{self, Read};
use std::net::IpAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use flate2::read::GzDecoder;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ZonedDateTime};
use mr_config::{SettingsStore, Utf8PathBuf, write_atomic};
use tokio::task::spawn_blocking;

use crate::country_database::{Database, MAX_SIZE};
use crate::{Downloaded, Downloader, Reporter, Severity};

/// Holds the database while the settings ask for countries. Cheap to clone.
#[derive(Clone)]
pub struct Countries(Arc<Inner>);

struct Inner {
    settings: Arc<SettingsStore>,
    downloader: Downloader,
    reporter: Reporter,
    /// The folder on the server with a file for each month.
    site: String,
    path: Utf8PathBuf,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    is_enabled: bool,
    database: Option<Database>,
}

impl Countries {
    /// `data` is the data folder of the profile.
    pub(crate) fn new(
        settings: Arc<SettingsStore>,
        downloader: Downloader,
        reporter: Reporter,
        site: String,
        data: Utf8PathBuf,
    ) -> Self {
        let path = data.join("GeoDB/dbip-country-lite.mmdb");
        Self(Arc::new(Inner { settings, downloader, reporter, site, path, state: Mutex::default() }))
    }

    /// The ISO 3166-1 code, or an empty text. `country_name` has the name.
    pub fn lookup(&self, address: IpAddr) -> String {
        let state = self.0.state();
        let database = state.database.as_ref().filter(|_| state.is_enabled);
        database.and_then(|database| database.country(address)).unwrap_or_default()
    }

    /// Loads the database when the settings switch it on, and begins to download one that is missing or of
    /// an earlier month.
    pub(crate) async fn configure(&self) {
        let is_enabled = self.0.settings.get("Preferences/Connection/ResolvePeerCountries", false);
        {
            let mut state = self.0.state();
            if state.is_enabled == is_enabled {
                return;
            }
            state.is_enabled = is_enabled;
            if !is_enabled {
                state.database = None;
            }
            // A download that ended after the switch was turned off may have left one.
            if !is_enabled || state.database.is_some() {
                return;
            }
        }
        let inner = Arc::clone(&self.0);
        let is_current = spawn_blocking(move || inner.load()).await.unwrap_or(false);
        if !is_current {
            tokio::spawn(Arc::clone(&self.0).update());
        }
    }
}

impl Inner {
    // Every change is complete before the lock is released.
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn warn(&self, text: String) {
        self.reporter.add(Severity::Warning, text);
    }

    fn cannot_load(&self, reason: &str) {
        self.warn(format!("Couldn't load IP geolocation database. Reason: {reason}"));
    }

    fn put(&self, database: Database) {
        let time = time_of(&database).strftime("%a %b %-d %H:%M:%S %Y").to_string();
        let text = format!("IP geolocation database loaded. Type: {}. Build time: {time}.", database.kind);
        self.state().database = Some(database);
        self.reporter.add(Severity::Info, text);
    }

    fn load(&self) -> bool {
        match self.read().and_then(Database::parse) {
            Ok(database) => {
                let is_current = !is_expired(time_of(&database).date(), utc_now().date());
                self.put(database);
                is_current
            }
            Err(reason) => {
                self.cannot_load(&reason);
                false
            }
        }
    }

    fn read(&self) -> Result<Vec<u8>, String> {
        let path = &self.path;
        let open = |error| format!("File open error. File: \"{path}\". Error: \"{}\"", describe(&error));
        let mut file = File::open(path).map_err(open)?;
        let size = file.metadata().map_err(open)?.len();
        if size > MAX_SIZE as u64 {
            return Err(format!(
                "File size exceeds limit. File: \"{path}\". File size: {size}. Size limit: {MAX_SIZE}"
            ));
        }
        let mut data = Vec::new();
        let read = |error| format!("File read error. File: \"{path}\". Error: \"{}\"", describe(&error));
        file.read_to_end(&mut data).map_err(read)?;
        Ok(data)
    }

    async fn update(self: Arc<Self>) {
        let url = format!("{}/dbip-country-lite-{}.mmdb.gz", self.site, utc_now().strftime("%Y-%m"));
        let reason = match self.downloader.download(&url, 0).await {
            Ok(Downloaded::Data(packed)) => return drop(spawn_blocking(move || self.take_update(&packed)).await),
            Ok(Downloaded::Magnet(_)) => "Redirected to magnet URI".to_owned(),
            Err(error) => error.to_string(),
        };
        self.warn(format!("Couldn't download IP geolocation database file. Reason: {reason}"));
    }

    fn take_update(&self, packed: &[u8]) {
        let mut data = Vec::new();
        // One byte more than the parser accepts is enough for its refusal.
        if GzDecoder::new(packed).take(MAX_SIZE as u64 + 1).read_to_end(&mut data).is_err() {
            return self.warn("Could not decompress IP geolocation database file.".to_owned());
        }
        let database = match Database::parse(data.clone()) {
            Ok(database) => database,
            Err(reason) => return self.cannot_load(&reason),
        };
        if self.state().database.as_ref().is_some_and(|known| known.build_time >= database.build_time) {
            return;
        }
        self.put(database);
        match write_atomic(&self.path, &data) {
            Ok(()) => self.reporter.add(Severity::Info, "Successfully updated IP geolocation database."),
            Err(error) => self
                .warn(format!("Couldn't save downloaded IP geolocation database file. Reason: {}", describe(&error))),
        }
    }
}

fn describe(error: &io::Error) -> String {
    error.to_string().split(" (os error").next().unwrap_or_default().to_owned()
}

fn utc_now() -> ZonedDateTime {
    Timestamp::now().to_zoned_datetime(TimeZone::UTC)
}

/// In the time zone of the computer, as upstream.
fn time_of(database: &Database) -> ZonedDateTime {
    let seconds = i64::try_from(database.build_time).unwrap_or(i64::MAX);
    Timestamp::from_second(seconds).unwrap_or(Timestamp::MAX).to_zoned_datetime(TimeZone::system())
}

fn is_expired(built: Date, today: Date) -> bool {
    today.day() > 1 && (built.year() < today.year() || built.month() < today.month())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Write;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use flate2::Compression;
    use flate2::write::GzEncoder;
    use jiff::civil::Date;
    use mr_config::Utf8PathBuf;

    use super::{Countries, is_expired, utc_now};
    use crate::country_database::tests::{COUNTRIES, with};
    use crate::tests::{Answer, Profile, Server, ok, path, reply, wait_until};
    use crate::{Reporter, Severity};

    const EPOCH: &[u8] = &1_764_590_400_u32.to_be_bytes();

    fn gzip(data: &[u8]) -> Vec<u8> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(data).unwrap();
        encoder.finish().unwrap()
    }

    /// The database as if it were built `days` ago.
    fn built(days: i64) -> Vec<u8> {
        let time = u32::try_from(utc_now().timestamp().as_second() - days * 86_400).unwrap();
        with(EPOCH, &time.to_be_bytes())
    }

    struct Rig {
        server: Server,
        profile: Profile,
        countries: Countries,
        file: Utf8PathBuf,
        log: Arc<Mutex<Vec<(Severity, String)>>>,
        _data: tempfile::TempDir,
    }

    impl Rig {
        async fn new(answer: impl Fn() -> Answer + Send + Sync + 'static) -> Self {
            let server = Server::start(move |_| answer()).await;
            let profile = Profile::new();
            let log = Arc::new(Mutex::new(Vec::new()));
            let lines = Arc::clone(&log);
            let reporter = Reporter::new(move |severity, text| lines.lock().unwrap().push((severity, text)));
            let directory = tempfile::tempdir().unwrap();
            let data = Utf8PathBuf::from_path_buf(directory.path().to_owned()).unwrap();
            let file = data.join("GeoDB/dbip-country-lite.mmdb");
            let (settings, downloader) = (Arc::clone(&profile.settings), profile.downloader());
            let countries = Countries::new(settings, downloader, reporter, server.url("/free"), data);
            Self { server, profile, countries, file, log, _data: directory }
        }

        fn write(&self, data: &[u8]) {
            fs::create_dir_all(self.file.parent().unwrap()).unwrap();
            fs::write(&self.file, data).unwrap();
        }

        /// The messages and how many requests the server got. Waits until there are as many as expected, and then a
        /// little for more.
        async fn switch(&self, on: bool, messages: usize, requests: usize) -> (Vec<String>, usize) {
            let known = self.server.requests().len();
            self.log.lock().unwrap().clear();
            self.profile.set("Preferences/Connection/ResolvePeerCountries", if on { "true" } else { "false" });
            self.countries.configure().await;
            wait_until(|| {
                self.server.requests().len() >= known + requests && self.log.lock().unwrap().len() >= messages
            })
            .await;
            tokio::time::sleep(Duration::from_millis(300)).await;
            let log = self.log.lock().unwrap().iter().map(|(_, text)| text.clone()).collect();
            (log, self.server.requests().len() - known)
        }

        fn lookup(&self) -> String {
            self.countries.lookup("127.0.0.1".parse().unwrap())
        }
    }

    #[tokio::test]
    async fn a_missing_database_is_downloaded_and_kept() {
        let rig = Rig::new(|| ok(&gzip(COUNTRIES))).await;
        assert_eq!(rig.switch(false, 0, 0).await, (vec![], 0));
        let (log, requests) = rig.switch(true, 3, 1).await;
        let missing = format!(
            "Couldn't load IP geolocation database. Reason: File open error. File: \"{}\". Error: \"No such file or directory\"",
            rig.file
        );
        assert_eq!((log.len(), requests, &log[0]), (3, 1, &missing), "{log:?}");
        assert!(log[1].starts_with("IP geolocation database loaded. Type: DBIP-Country-Lite. Build time: Mon Dec 1 "));
        assert!(log[1].ends_with(":00:00 2025."), "{log:?}");
        assert_eq!(log[2], "Successfully updated IP geolocation database.");
        let month = utc_now().strftime("%Y-%m").to_string();
        assert_eq!(path(&rig.server.requests()[0]), format!("/free/dbip-country-lite-{month}.mmdb.gz"));
        assert_eq!((rig.lookup().as_str(), fs::read(&rig.file).unwrap().as_slice()), ("DE", COUNTRIES));

        assert_eq!(rig.switch(false, 0, 0).await, (vec![], 0));
        assert_eq!(rig.lookup(), "");
    }

    #[tokio::test]
    async fn a_database_of_this_month_is_not_downloaded_again() {
        let rig = Rig::new(|| ok(b"")).await;
        rig.write(&built(0));
        let (log, requests) = rig.switch(true, 1, 0).await;
        assert_eq!((log.len(), requests, rig.lookup().as_str()), (1, 0, "DE"), "{log:?}");
        assert_eq!(rig.switch(true, 0, 0).await, (vec![], 0));
    }

    #[tokio::test]
    async fn a_download_that_is_of_no_use_leaves_the_database_alone() {
        let failed = "Couldn't download IP geolocation database file. Reason: The remote content was not found at the server (404)";
        let damaged = "Couldn't load IP geolocation database. Reason: Metadata error: 'binary_format_major_version' entry not found.";
        let cases = [
            (None, vec![failed]),
            (Some(b"junk".to_vec()), vec!["Could not decompress IP geolocation database file."]),
            (Some(gzip(b"junk")), vec![damaged]),
            (Some(gzip(&built(900))), vec![]),
        ];
        // On the first day of a month upstream waits for the next.
        let asks = utc_now().day() > 1;
        for (answer, expected) in cases {
            let rig = Rig::new(move || answer.as_ref().map_or_else(|| reply("404 X", &[], b""), |body| ok(body))).await;
            let old = built(400);
            rig.write(&old);
            let expected = if asks { expected } else { vec![] };
            let (log, requests) = rig.switch(true, 1 + expected.len(), usize::from(asks)).await;
            assert_eq!(requests, usize::from(asks));
            assert_eq!(log[1..], *expected);
            assert_eq!((rig.lookup().as_str(), fs::read(&rig.file).unwrap()), ("DE", old));
        }
    }

    #[test]
    fn a_database_lasts_until_the_second_day_of_the_next_month() {
        let expired =
            |built: &str, today: &str| is_expired(built.parse::<Date>().unwrap(), today.parse::<Date>().unwrap());
        assert!(!expired("2026-11-01", "2026-11-30") && !expired("2026-11-01", "2026-12-01"));
        assert!(expired("2026-11-01", "2026-12-02") && expired("2025-12-01", "2026-01-02"));
    }
}
