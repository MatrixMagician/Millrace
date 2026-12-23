//! The program as a user runs it.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use mr_config::{Settings, Value};
use mr_engine::AddParams;
use mr_swarm::{LIMITS, Seed, fixtures};
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use tempfile::TempDir;

const PATIENCE: Duration = Duration::from_secs(30);

/// A profile that only talks to this machine.
const SETTINGS: &str = "[BitTorrent]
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
        let rig = Self { root: tempfile::tempdir()? };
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
        command
    }

    fn start(&self, arguments: &[&str]) -> Result<Running> {
        Ok(Running(self.command(arguments).stdout(Stdio::null()).spawn()?))
    }

    fn output(&self, arguments: &[&str]) -> Result<Output> {
        Ok(self.command(arguments).output()?)
    }

    fn log(&self) -> String {
        fs::read_to_string(self.path("millrace/data/logs/millrace.log")).unwrap_or_default()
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
    for failure in ["Failed to load torrent", "still restoring", "(C)"] {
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
    let rig = Rig { root: tempfile::tempdir()? };
    // A copy, because torrents that follow the default path go to the old profile's downloads.
    let old = rig.path("old/qBittorrent");
    copy(&corpus, &old)?;
    let import = format!("--import-profile={}", rig.path("old").display());
    let output = rig.output(&[&import])?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let count = rig.saved_torrents().len();
    assert_eq!(count, 13);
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
    assert!(!rig.log().contains("(C)"), "{}", rig.log());
    assert_eq!(rig.saved_torrents().len(), count);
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
    assert_eq!(run(&["--confirm-legal-notice"])?, "");
    assert_eq!(run(&[])?, "");
    Ok(())
}
