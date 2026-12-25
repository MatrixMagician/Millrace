//! The program as a user runs it.

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use mr_config::{Settings, Value};
use mr_engine::AddParams;
use mr_swarm::{LIMITS, Seed, fixtures, free_port};
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use tempfile::TempDir;

const PATIENCE: Duration = Duration::from_secs(30);

/// A profile that only talks to this machine.
const SETTINGS: &str = "[Network]
PortForwardingEnabled=false

[BitTorrent]
Session\\InterfaceAddress=127.0.0.1
Session\\Port=0
Session\\DHTEnabled=false
Session\\LSDEnabled=false
Session\\MultiConnectionsPerIp=true
Session\\RefreshInterval=100
";

fn wait(what: &str, mut check: impl FnMut() -> bool) -> Result<()> {
    let deadline = Instant::now() + PATIENCE;
    while !check() {
        ensure!(Instant::now() < deadline, "no {what}");
        sleep(Duration::from_millis(10));
    }
    Ok(())
}

struct Rig {
    root: TempDir,
    web_port: u16,
}

/// Ends the program if a test fails halfway.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Running {
    fn signal(&self, signal: Signal) -> Result<()> {
        Ok(kill(Pid::from_raw(self.0.id().try_into()?), signal)?)
    }

    /// Asks the program to end and expects success.
    fn stop(mut self, signal: Signal) -> Result<()> {
        self.signal(signal)?;
        let status = self.0.wait()?;
        ensure!(status.success(), "{status}");
        Ok(())
    }
}

impl Rig {
    fn new(extra: &str) -> Result<Self> {
        let rig = Self { root: tempfile::tempdir()?, web_port: free_port()? };
        rig.write_settings(extra)?;
        Ok(rig)
    }

    fn write_settings(&self, extra: &str) -> Result<()> {
        fs::create_dir_all(self.path("millrace/config"))?;
        Ok(fs::write(self.path("millrace/config/millrace.conf"), format!("{SETTINGS}{extra}"))?)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn command(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_millrace-nox"));
        command.arg(format!("--profile={}", self.root.path().display())).args(arguments).stdin(Stdio::null());
        command.env("QBT_WEBUI_PORT", self.web_port.to_string());
        command
    }

    fn start(&self, arguments: &[&str]) -> Result<Running> {
        Ok(Running(self.command(arguments).stdout(Stdio::null()).spawn()?))
    }

    fn output(&self, arguments: &[&str]) -> Result<Output> {
        Ok(self.command(arguments).output()?)
    }

    /// With the parts that were set aside when the file grew too large.
    fn log(&self) -> String {
        let Ok(entries) = fs::read_dir(self.path("millrace/data/logs")) else { return String::new() };
        let mut files: Vec<_> = entries.filter_map(|entry| Some(entry.ok()?.path())).collect();
        // `millrace.log` holds the newest lines.
        files.sort_by_key(|file| (file.extension().is_some_and(|extension| extension == "log"), file.clone()));
        files.iter().filter_map(|file| fs::read_to_string(file).ok()).collect()
    }

    /// Waits for the `count`th line that contains `text`.
    fn wait_for_log(&self, text: &str, count: usize) -> Result<()> {
        wait(text, || self.log().matches(text).count() >= count).with_context(|| self.log())
    }

    fn write_torrent(&self, name: &str) -> Result<PathBuf> {
        let fixture = fixtures().find(|fixture| fixture.name == name).context("unknown fixture")?;
        let path = self.path(&format!("{name}.torrent"));
        fs::write(&path, fixture.create(&self.path("content"), "http://127.0.0.1:9/announce", None)?)?;
        Ok(path)
    }

    fn saved_torrents(&self) -> Vec<PathBuf> {
        let Ok(entries) = fs::read_dir(self.path("millrace/data/BT_backup")) else { return Vec::new() };
        let paths = entries.filter_map(|entry| Some(entry.ok()?.path()));
        paths.filter(|path| path.extension().is_some_and(|extension| extension == "fastresume")).collect()
    }

    /// Sends a form to the Web API. The settings have to let this machine in without a login.
    fn post(&self, endpoint: &str, form: &str) -> Result<()> {
        let mut stream = TcpStream::connect(("127.0.0.1", self.web_port))?;
        write!(
            stream,
            "POST /api/v2/{endpoint} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\
            Content-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\n\r\n{form}",
            self.web_port,
            form.len()
        )?;
        let mut answer = String::new();
        stream.read_to_string(&mut answer)?;
        ensure!(answer.starts_with("HTTP/1.1 2"), "{answer}");
        Ok(())
    }
}

fn copy(from: &Path, to: &Path) -> Result<()> {
    if from.is_dir() {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)? {
            let name = entry?.file_name();
            copy(&from.join(&name), &to.join(name))?;
        }
    } else {
        fs::copy(from, to)?;
    }
    Ok(())
}

fn text(path: &Path) -> Result<&str> {
    path.to_str().context("a UTF-8 path")
}

#[test]
fn a_torrent_from_the_command_line_downloads_and_survives() -> Result<()> {
    let seed = Seed::start("v1-multi", 0)?;
    let rig = Rig::new("")?;
    fs::write(rig.path("a.torrent"), &seed.torrent)?;
    // A relative path, as a shell would give it.
    let program = rig.command(&["a.torrent"]).current_dir(rig.root.path()).stdout(Stdio::null()).spawn()?;
    let program = Running(program);
    rig.wait_for_log("Torrent download finished. Torrent: \"multi\"", 1)?;
    seed.check_files(&rig.path("millrace/downloads"), str::to_owned)?;
    program.stop(Signal::SIGTERM)?;
    assert!(rig.log().contains("Millrace is now ready to exit"));

    let program = rig.start(&[])?;
    rig.wait_for_log("Restored torrent. Torrent: \"multi\"", 1)?;
    program.signal(Signal::SIGKILL)?;
    drop(program);

    let program = rig.start(&[])?;
    rig.wait_for_log("Restored torrent. Torrent: \"multi\"", 2)?;
    program.stop(Signal::SIGINT)?;
    assert_eq!(rig.log().matches("Torrent download finished").count(), 1);
    Ok(())
}

#[test]
fn the_profile_can_have_a_relative_path() -> Result<()> {
    let rig = Rig::new("")?;
    let folder = rig.path("elsewhere");
    fs::create_dir(&folder)?;
    let mut command = Command::new(env!("CARGO_BIN_EXE_millrace-nox"));
    command.arg("--profile=..").current_dir(&folder).env("QBT_WEBUI_PORT", rig.web_port.to_string());
    let program = Running(command.stdin(Stdio::null()).stdout(Stdio::null()).spawn()?);
    rig.wait_for_log("WebUI: Now listening", 1)?;
    program.stop(Signal::SIGTERM)?;
    assert_eq!(fs::read_dir(folder)?.count(), 0);
    Ok(())
}

#[test]
fn a_kill_at_any_moment_leaves_a_profile_that_loads() -> Result<()> {
    let rig = Rig::new("")?;
    let torrents: Vec<_> = fixtures().map(|fixture| rig.write_torrent(fixture.name)).collect::<Result<_>>()?;
    let content = format!("--save-path={}", rig.path("content").display());
    let mut arguments = vec![content.as_str()];
    for torrent in &torrents {
        arguments.push(text(torrent)?);
    }
    for round in 0..25 {
        let program = rig.start(&arguments)?;
        // The interesting part is the first half second.
        sleep(Duration::from_millis(20 * round));
        program.signal(Signal::SIGKILL)?;
        drop(program);
        for saved in rig.saved_torrents() {
            AddParams::from_resume_data(&fs::read(&saved)?, LIMITS)
                .with_context(|| text(&saved).map(str::to_owned).unwrap_or_default())?;
        }
        let settings = Settings::parse(&fs::read(rig.path("millrace/config/millrace.conf"))?);
        assert!(settings.0.contains_key("BitTorrent/Session/InterfaceAddress"));
    }
    let saved = rig.saved_torrents().len();
    ensure!(saved > 0, "the program was always killed before it saved anything");
    let before = rig.log().matches("Restored torrent.").count();
    let program = rig.start(&arguments)?;
    rig.wait_for_log("Restored torrent.", before + saved)?;
    wait("saved torrents", || rig.saved_torrents().len() == torrents.len()).with_context(|| rig.log())?;
    program.stop(Signal::SIGTERM)?;
    for failure in ["Failed to load torrent", "still restoring", "\n(C)"] {
        assert!(!rig.log().contains(failure), "{}", rig.log());
    }
    Ok(())
}

#[test]
fn a_second_instance_hands_over_its_torrents() -> Result<()> {
    // Deeper than a socket path can be.
    let mut rig = Rig::new("")?;
    let deep = rig.path(&"d".repeat(120));
    fs::create_dir(&deep)?;
    rig.root = tempfile::tempdir_in(deep)?;
    rig.write_settings("")?;
    let torrent = rig.write_torrent("v1")?;
    let program = rig.start(&[])?;
    rig.wait_for_log("started. Process ID", 1)?;

    // The first instance may still be starting. The torrent has to wait for it.
    let content = format!("--save-path={}", rig.path("content").display());
    let second = rig.output(&[&content, "--add-stopped=true", "--category=films", text(&torrent)?])?;
    assert!(second.status.success(), "{second:?}");
    rig.wait_for_log("Added new torrent. Torrent: \"single.bin\"", 1)?;
    wait("saved torrent", || !rig.saved_torrents().is_empty())?;
    let saved = AddParams::from_resume_data(&fs::read(&rig.saved_torrents()[0])?, LIMITS)?;
    assert_eq!(saved.fields().save_path, text(&rig.path("content"))?);
    let categories = fs::read_to_string(rig.path("millrace/config/categories.json"))?;
    assert!(categories.contains("films"), "{categories}");

    let daemon = rig.output(&["--daemon"])?;
    assert_eq!(daemon.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&daemon.stderr).contains("already running"), "{daemon:?}");
    program.stop(Signal::SIGTERM)?;
    Ok(())
}

#[test]
fn it_runs_in_the_background() -> Result<()> {
    let rig = Rig::new("")?;
    let output = rig.output(&["--daemon", "--confirm-legal-notice"])?;
    assert!(output.status.success() && output.stdout.is_empty(), "{output:?}");
    let lock = rig.path("millrace/config/lockfile");
    let owner = || fs::read_to_string(&lock).ok().and_then(|text| text.trim().parse().ok()).map(Pid::from_raw);
    wait("process ID", || owner().is_some())?;
    let owner = owner().context("no process ID")?;
    rig.wait_for_log(&format!("Process ID: {owner}"), 1)?;
    kill(owner, Signal::SIGTERM)?;
    rig.wait_for_log("ready to exit", 1)
}

#[test]
fn the_command_line_is_checked_first() -> Result<()> {
    let rig = Rig::new("")?;
    let mistake = rig.output(&["--nope"])?;
    assert_eq!(mistake.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&mistake.stderr).contains("--nope is an unknown command line parameter."));
    let version = rig.output(&["--version"])?;
    assert_eq!(
        String::from_utf8(version.stdout)?,
        concat!("millrace-nox v", env!("CARGO_PKG_VERSION"), " (qBittorrent v5.3.1)\n")
    );
    assert!(String::from_utf8(rig.output(&["-h"])?.stdout)?.contains("--relative-fastresume"));
    assert!(!rig.path("millrace/data").exists());
    Ok(())
}

#[test]
fn an_added_file_is_deleted_if_the_settings_say_so() -> Result<()> {
    let rig = Rig::new("\n[Core]\nAutoDeleteAddedTorrentFile=IfAdded\n")?;
    let torrent = rig.write_torrent("v1")?;
    let broken = rig.path("broken.torrent");
    fs::write(&broken, "no torrent")?;
    let program =
        rig.start(&["--add-stopped=true", text(&broken)?, text(&torrent)?, "http://127.0.0.1:9/a.torrent"])?;
    wait("deletion", || !torrent.exists()).with_context(|| rig.log())?;
    assert!(broken.exists());
    rig.wait_for_log("Failed to add torrent. Source: ", 2)?;
    program.stop(Signal::SIGTERM)
}

#[test]
fn an_upstream_profile_can_be_imported() -> Result<()> {
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("../mr-core/tests/corpus/upstream-profile");
    let rig = Rig { root: tempfile::tempdir()?, web_port: free_port()? };
    // A copy, because torrents that follow the default path go to the old profile's downloads.
    let old = rig.path("old/qBittorrent");
    copy(&corpus, &old)?;
    fs::write(old.join("data/web_clientdata.json"), "{}")?;
    let import = format!("--import-profile={}", rig.path("old").display());
    let output = rig.output(&[&import])?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let count = rig.saved_torrents().len();
    assert_eq!(count, 13);
    assert!(rig.path("millrace/data/web_clientdata.json").exists());
    let settings = Settings::parse(&fs::read(rig.path("millrace/config/millrace.conf"))?);
    let default = settings.0.get("BitTorrent/Session/DefaultSavePath");
    assert_eq!(default, Some(&Value::String(text(&old.join("downloads"))?.to_owned())));
    let original = Settings::parse(&fs::read(corpus.join("config/qBittorrent.conf"))?);
    for (key, value) in &original.0 {
        assert_eq!(settings.0.get(key), Some(value), "{key}");
    }

    let again = rig.output(&[&import])?;
    assert_eq!(again.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&again.stderr).contains("not empty"), "{again:?}");

    let program = rig.start(&[])?;
    rig.wait_for_log("Restored torrent.", count)?;
    program.stop(Signal::SIGTERM)?;
    assert!(!rig.log().contains("\n(C)"), "{}", rig.log());
    assert_eq!(rig.saved_torrents().len(), count);
    Ok(())
}

/// The setting then moves the torrents to files, and back to a database.
#[test]
fn a_profile_with_a_database_can_be_imported() -> Result<()> {
    const STORAGE: &str = "Session\\ResumeDataStorageType=";
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("../mr-core/tests/corpus");
    let rig = Rig { root: tempfile::tempdir()?, web_port: free_port()? };
    let old = rig.path("old/qBittorrent");
    copy(&corpus.join("upstream-profile/config"), &old.join("config"))?;
    fs::create_dir_all(old.join("data"))?;
    fs::copy(corpus.join("torrents.db"), old.join("data/torrents.db"))?;
    let settings = old.join("config/qBittorrent.conf");
    // The other test with this profile listens on its port at the same time.
    let text = fs::read_to_string(&settings)?.replace("Port=26881", &format!("Port={}", free_port()?));
    fs::write(&settings, text.replacen("[BitTorrent]\n", &format!("[BitTorrent]\n{STORAGE}SQLite\n"), 1))?;
    let output = import(&rig)?;
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("Imported 13 torrents"), "{output:?}");

    let database = rig.path("millrace/data/torrents.db");
    let settings = rig.path("millrace/config/millrace.conf");
    for (run, (storage, files)) in [("SQLite", 0), ("Legacy", 13), ("SQLite", 13)].into_iter().enumerate() {
        let text = fs::read_to_string(&settings)?;
        let other = if storage == "SQLite" { "Legacy" } else { "SQLite" };
        fs::write(&settings, text.replace(&format!("{STORAGE}{other}"), &format!("{STORAGE}{storage}")))?;
        let program = rig.start(&[])?;
        rig.wait_for_log("Restored torrent.", 13 * (run + 1))?;
        program.stop(Signal::SIGTERM)?;
        assert_eq!(database.exists(), storage == "SQLite", "{run}");
        assert_eq!(rig.saved_torrents().len(), files, "{run}");
    }
    assert!(!rig.log().contains("\n(C)"), "{}", rig.log());
    Ok(())
}

#[test]
fn options_also_come_from_the_environment() -> Result<()> {
    let rig = Rig::new("")?;
    fs::create_dir(rig.path("millrace_two"))?;
    copy(&rig.path("millrace/config"), &rig.path("millrace_two/config"))?;
    let run = |arguments: &[&str]| -> Result<String> {
        let mut command = rig.command(arguments);
        command.env("QBT_CONFIGURATION", "two").env("QBT_TORRENTING_PORT", "23456").stdout(Stdio::piped());
        let mut program = Running(command.spawn()?);
        let log = rig.path("millrace_two/data/logs/millrace.log");
        let listens = || fs::read_to_string(&log).is_ok_and(|text| text.contains("Port: \"TCP/23456\""));
        wait("listening", listens).with_context(|| fs::read_to_string(&log).unwrap_or_default())?;
        let mut output = program.0.stdout.take().context("the output is piped")?;
        program.stop(Signal::SIGTERM)?;
        fs::remove_file(log)?;
        let mut text = String::new();
        output.read_to_string(&mut text)?;
        Ok(text)
    };
    // Nobody can answer here, so the notice returns until the option confirms it.
    for _ in 0..2 {
        assert!(run(&[])?.contains("*** Legal Notice ***"));
    }
    // The system tells the language as long as the settings do not. The notice names this program.
    let mut german = rig.command(&["--configuration=three"]);
    let mut german = Running(german.env("LC_ALL", "de_DE.UTF-8").stdout(Stdio::piped()).spawn()?);
    let mut output = german.0.stdout.take().context("the output is piped")?;
    let log = rig.path("millrace_three/data/logs/millrace.log");
    wait("the start", || fs::read_to_string(&log).is_ok_and(|text| text.contains("Peer ID")))?;
    german.stop(Signal::SIGTERM)?;
    let mut text = String::new();
    output.read_to_string(&mut text)?;
    assert!(text.contains("*** Rechtshinweis ***\nMillrace ist ein Filesharing Programm."), "{text}");
    assert_eq!(run(&["--confirm-legal-notice"])?, "");
    let settings = fs::read_to_string(rig.path("millrace_two/config/millrace.conf"))?;
    assert!(settings.contains("[LegalNotice]\nAccepted=true\n"), "{settings}");
    assert_eq!(run(&[])?, "");
    Ok(())
}

/// Creates a small qBittorrent profile below `old` and returns its settings file.
fn old_profile(rig: &Rig, settings: &str) -> Result<PathBuf> {
    let backup = rig.path("old/qBittorrent/data/BT_backup");
    fs::create_dir_all(&backup)?;
    fs::create_dir_all(rig.path("old/qBittorrent/config"))?;
    fs::write(backup.join("a.fastresume"), "")?;
    let path = rig.path("old/qBittorrent/config/qBittorrent.conf");
    fs::write(&path, format!("{settings}\n[Meta]\nMigrationVersion=12\n"))?;
    Ok(path)
}

fn import(rig: &Rig) -> Result<Output> {
    // A relative path, which must not end up in the settings.
    Ok(rig.command(&["--import-profile=old"]).current_dir(rig.root.path()).output()?)
}

fn setting(rig: &Rig, key: &str) -> Result<Option<Value>> {
    Ok(Settings::parse(&fs::read(rig.path("millrace/config/millrace.conf"))?).0.remove(key))
}

#[test]
fn an_import_takes_the_newest_settings_and_absolute_paths() -> Result<()> {
    const DEFAULT: &str = "BitTorrent/Session/DefaultSavePath";
    let rig = Rig { root: tempfile::tempdir()?, web_port: free_port()? };
    let settings = old_profile(&rig, "")?;
    // Upstream crashed before it could rename the new file.
    fs::rename(&settings, settings.with_file_name("qBittorrent_new.conf"))?;
    let output = import(&rig)?;
    assert!(output.status.success(), "{output:?}");
    let downloads = rig.path("old/qBittorrent/downloads");
    assert_eq!(setting(&rig, DEFAULT)?, Some(Value::String(text(&downloads)?.to_owned())));
    let mode = fs::metadata(rig.path("millrace/config/millrace.conf"))?.permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    Ok(())
}

#[test]
fn an_import_refuses_what_it_cannot_do() -> Result<()> {
    let rig = Rig { root: tempfile::tempdir()?, web_port: free_port()? };
    let refusal = |expected: &str| -> Result<()> {
        let output = import(&rig)?;
        assert_eq!(output.status.code(), Some(1));
        let message = String::from_utf8_lossy(&output.stderr);
        ensure!(message.contains(expected), "{message}");
        Ok(())
    };
    refusal("no qBittorrent profile")?;
    old_profile(&rig, "")?;
    let lock = rig.path("old/qBittorrent/config/lockfile");
    fs::write(&lock, format!("{}\nqbittorrent\n", std::process::id()))?;
    refusal("may be running")?;
    fs::write(&lock, "1\nqbittorrent\nanother-computer\n")?;
    refusal("may be running")?;
    fs::remove_file(lock)?;
    rig.write_settings("")?;
    let program = rig.start(&[])?;
    wait("lock", || rig.path("millrace/config/ipc-socket").exists())?;
    refusal("while millrace-nox runs")?;
    program.stop(Signal::SIGTERM)
}

#[test]
fn an_interrupted_import_can_be_repeated() -> Result<()> {
    let rig = Rig { root: tempfile::tempdir()?, web_port: free_port()? };
    old_profile(&rig, "")?;
    // What an import leaves when it stops after the first files.
    fs::create_dir_all(rig.path("millrace/config"))?;
    fs::create_dir_all(rig.path("millrace/data/BT_backup"))?;
    fs::write(rig.path("millrace/config/import-unfinished"), "")?;
    fs::write(rig.path("millrace/data/BT_backup/stale.fastresume"), "")?;
    let start = rig.output(&[])?;
    assert_eq!(start.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&start.stderr).contains("did not finish"), "{start:?}");

    let output = import(&rig)?;
    assert!(output.status.success(), "{output:?}");
    assert_eq!(rig.saved_torrents(), [rig.path("millrace/data/BT_backup/a.fastresume")]);
    assert!(!rig.path("millrace/config/import-unfinished").exists());
    Ok(())
}

#[test]
fn deleted_files_go_to_the_trash_if_the_settings_say_so() -> Result<()> {
    const TRASH: &str = "Session\\TorrentContentRemoveOption=MoveToTrash\n\n[WebUI]\nLocalHostAuth=false\n";
    for has_trash in [true, false] {
        let rig = Rig::new(TRASH)?;
        let torrent = rig.write_torrent("v1-multi")?;
        let original = fs::read(rig.path("content/multi/a.bin"))?;
        let home = rig.path("home");
        if !has_trash {
            // A file in the place of the folder, because root may write to every folder.
            fs::write(&home, "")?;
        }
        let content = format!("--save-path={}", rig.path("content").display());
        let mut command = rig.command(&[&content, text(&torrent)?]);
        let program = Running(command.env("XDG_DATA_HOME", &home).stdout(Stdio::null()).spawn()?);
        rig.wait_for_log("Added new torrent. Torrent: \"multi\"", 1)?;
        rig.wait_for_log("WebUI: Now listening", 1)?;
        rig.post("torrents/delete", "hashes=all&deleteFiles=true")?;
        if has_trash {
            rig.wait_for_log("Torrent content removed. Torrent: \"multi\"", 1)?;
            assert!(!rig.path("content/multi").exists());
            assert_eq!(fs::read(home.join("Trash/files/a.bin"))?, original);
            let info = fs::read_to_string(home.join("Trash/info/a.bin.trashinfo"))?;
            assert!(info.contains("/content/multi/a.bin\n") && info.contains("\nDeletionDate="), "{info}");
        } else {
            rig.wait_for_log("Failed to remove torrent content. Torrent: \"multi\". Error: \"Not a directory", 1)?;
            assert_eq!(fs::read(rig.path("content/multi/a.bin"))?, original);
        }
        program.stop(Signal::SIGTERM)?;
    }
    Ok(())
}

/// A change to the preference reaches the running watcher, and the file holds it for the next start.
#[test]
fn a_watched_folder_takes_effect_at_once_and_stays() -> Result<()> {
    let rig = Rig::new("Session\\AddTorrentStopped=true\n\n[WebUI]\nLocalHostAuth=false\n")?;
    let folder = rig.path("in");
    fs::create_dir(&folder)?;
    let program = rig.start(&[])?;
    rig.wait_for_log("WebUI: Now listening", 1)?;
    rig.post("app/setPreferences", &format!("json={{\"scan_dirs\":{{\"{}\":1}}}}", text(&folder)?))?;
    rig.wait_for_log(&format!("Watching folder: \"{}\"", text(&folder)?), 1)?;
    let drop_in = |name: &str| -> Result<PathBuf> {
        let file = folder.join(format!("{name}.torrent"));
        fs::rename(rig.write_torrent(name)?, &file)?;
        Ok(file)
    };
    let file = drop_in("v1")?;
    rig.wait_for_log("Added new torrent. Torrent: \"single.bin\"", 1)?;
    wait("deletion", || !file.exists())?;
    program.stop(Signal::SIGTERM)?;

    let program = rig.start(&[])?;
    let file = drop_in("v1-multi")?;
    rig.wait_for_log("Added new torrent. Torrent: \"multi\"", 1)?;
    wait("deletion", || !file.exists())?;
    rig.wait_for_log("WebUI: Now listening", 2)?;
    rig.post("app/setPreferences", "json={\"scan_dirs\":{}}")?;
    let file = drop_in("v2")?;
    sleep(Duration::from_secs(4));
    assert!(file.exists());
    assert_eq!(fs::read_to_string(rig.path("millrace/config/watched_folders.json"))?.trim(), "{}");
    program.stop(Signal::SIGTERM)
}

#[test]
fn it_ends_after_the_downloads_if_the_settings_say_so() -> Result<()> {
    let rig = Rig::new("\n[Preferences]\nDownloads\\AutoShutDownqBTOnCompletion=true\n")?;
    let torrent = rig.write_torrent("v1")?;
    let mut program = rig.start(&[&format!("--save-path={}", text(&rig.path("content"))?), text(&torrent)?])?;
    wait("the end of the program", || matches!(program.0.try_wait(), Ok(Some(_)))).with_context(|| rig.log())?;
    ensure!(program.0.wait()?.success(), "the program failed");
    rig.wait_for_log("Torrent download finished. Torrent: \"single.bin\"", 1)?;

    // The saved torrents come back finished, which is no reason to end.
    let mut program = rig.start(&[])?;
    rig.wait_for_log("Restored torrent. Torrent: \"single.bin\"", 1)?;
    sleep(Duration::from_millis(500));
    ensure!(program.0.try_wait()?.is_none(), "the program ended");
    program.stop(Signal::SIGTERM)
}

#[test]
fn programs_run_for_added_and_finished_torrents() -> Result<()> {
    let rig = Rig::new("\n[WebUI]\nLocalHostAuth=false\n")?;
    let script = rig.path("a script");
    // `ls` itself opens the folder that it lists. Both events can run the script at the same time.
    let code = "#!/bin/sh\n(printf '%s\\n' \"$@\"; ls /proc/self/fd) >\"$0.$1.new\"\nmv \"$0.$1.new\" \"$0.$1\"\n";
    fs::write(&script, code)?;
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755))?;
    let torrent = rig.write_torrent("v1-multi")?;
    let content = rig.path("content");
    let program = rig.start(&[])?;
    rig.wait_for_log("WebUI: Now listening", 1)?;
    let script = text(&script)?;
    let settings = serde_json::json!({
        "autorun_on_torrent_added_enabled": true,
        "autorun_on_torrent_added_program": format!("\"{script}\" added \"%N; %L\" %G %C %Z \"%M\""),
        "autorun_enabled": true,
        "autorun_program": format!("\"{script}\" finished \"%F\" \"%D\" \"%J\" %%N"),
    });
    let set = |settings: &serde_json::Value| {
        let encoded = settings.to_string().replace('%', "%25").replace('&', "%26").replace('+', "%2B");
        rig.post("app/setPreferences", &format!("json={encoded}"))
    };
    set(&settings)?;
    rig.post("torrents/createCategory", "category=films")?;
    let add = [&format!("--save-path={}", text(&content)?), "--category=films", text(&torrent)?];
    ensure!(rig.output(&add)?.status.success(), "the second instance failed");

    let noted = |event: &str| -> Result<Vec<String>> {
        let file = rig.path(&format!("a script.{event}"));
        wait(event, || file.exists()).with_context(|| rig.log())?;
        Ok(fs::read_to_string(file)?.lines().map(str::to_owned).collect())
    };
    let descriptors = ["0", "1", "2", "3"];
    // Without tags the program still gets an argument for them.
    let added = ["added", "multi; films", "", "5", "1040002", "v1-multi"];
    assert_eq!(noted("added")?, [&added[..], &descriptors].concat());
    let folder = content.join("multi");
    let finished = ["finished", text(&folder)?, text(&content)?, "-", "%multi"];
    assert_eq!(noted("finished")?, [&finished[..], &descriptors].concat());
    rig.wait_for_log(
        &format!("Running external program. Torrent: \"multi\". Command: `\"{script}\" added \"multi; films\""),
        1,
    )?;

    set(&serde_json::json!({"autorun_on_torrent_added_program": "/nowhere/program %N"}))?;
    ensure!(rig.output(&[text(&rig.write_torrent("v1")?)?])?.status.success(), "the second instance failed");
    rig.wait_for_log(
        "Failed to run external program. Torrent: \"single.bin\". Command: `/nowhere/program single.bin`",
        1,
    )?;
    program.stop(Signal::SIGTERM)?;

    let known = rig.log().matches("external program").count();
    let program = rig.start(&[])?;
    rig.wait_for_log("WebUI: Now listening", 2)?;
    sleep(Duration::from_millis(500));
    assert_eq!(rig.log().matches("external program").count(), known);
    program.stop(Signal::SIGTERM)
}

/// Old kernels do not have this call, and some sandboxes refuse it.
#[test]
fn it_runs_without_getrandom() -> Result<()> {
    const SOURCE: &str = "#include <errno.h>
#include <stddef.h>
#include <unistd.h>
long getrandom(void *buffer, size_t size, unsigned flags) {
    (void)buffer, (void)size, (void)flags;
    write(2, \"refused\\n\", 8);
    errno = ENOSYS;
    return -1;
}
";
    let rig = Rig::new("")?;
    let (source, library) = (rig.path("refuse.c"), rig.path("refuse.so"));
    fs::write(&source, SOURCE)?;
    let compiled = Command::new("cc").args(["-shared", "-fPIC", "-o"]).arg(&library).arg(&source).status()?;
    ensure!(compiled.success(), "{compiled}");
    let mut program = Running(rig.command(&[]).env("LD_PRELOAD", &library).stderr(Stdio::piped()).spawn()?);
    let mut errors = program.0.stderr.take().context("the errors are piped")?;
    // It makes a password for the Web UI and an ID for the session on the way.
    rig.wait_for_log("Peer ID", 1)?;
    program.stop(Signal::SIGTERM)?;
    let mut text = String::new();
    errors.read_to_string(&mut text)?;
    ensure!(text.contains("refused"), "nothing asked for random numbers: {text}");
    Ok(())
}

#[test]
fn it_runs_on_without_the_web_ui() -> Result<()> {
    let rig = Rig::new("")?;
    let _busy = TcpListener::bind(("::", rig.web_port))?;
    let errors = rig.path("errors");
    let mut command = rig.command(&[]);
    let program = Running(command.stdout(Stdio::null()).stderr(fs::File::create(&errors)?).spawn()?);
    let reason = format!("Unable to bind to IP: *, port: {}. Reason: ", rig.web_port);
    rig.wait_for_log(&format!("WebUI: {reason}"), 1)?;
    // The user of a terminal hears of it too.
    let failure = format!("WebUI configuration failed. Reason: {reason}");
    wait("error", || fs::read_to_string(&errors).is_ok_and(|errors| errors.contains(&failure)))?;

    let second = rig.output(&["--add-stopped=true", text(&rig.write_torrent("v1")?)?])?;
    assert!(second.status.success(), "{second:?}");
    rig.wait_for_log("Added new torrent. Torrent: \"single.bin\"", 1)?;
    program.stop(Signal::SIGTERM)
}
