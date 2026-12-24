//! Runs the graphical program on a display of its own.

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use std::{fs, thread};

use anyhow::{Context, Result, ensure};
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;

/// Ends the process with the test.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Rig {
    root: tempfile::TempDir,
    display: String,
    _server: Running,
}

impl Rig {
    fn new() -> Result<Self> {
        let mut server = Command::new("Xvfb");
        server.args(["-displayfd", "1", "-screen", "0", "1280x800x24"]).stderr(Stdio::null());
        let mut server = Running(server.stdout(Stdio::piped()).spawn()?);
        let mut number = String::new();
        BufReader::new(server.0.stdout.take().context("no output")?).read_line(&mut number)?;
        let root = tempfile::tempdir()?;
        let rig = Self { root, display: format!(":{}", number.trim()), _server: server };
        fs::create_dir_all(rig.path("config"))?;
        let settings =
            "[BitTorrent]\nSession\\DHTEnabled=false\nSession\\LSDEnabled=false\nSession\\PeXEnabled=false\n";
        fs::write(rig.path("config/millrace.conf"), settings)?;
        Ok(rig)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join("millrace").join(name)
    }

    fn command(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_millrace"));
        command.arg(format!("--profile={}", self.root.path().display())).args(arguments).stdin(Stdio::null());
        command.env("DISPLAY", &self.display).env_remove("WAYLAND_DISPLAY");
        command.envs([("GDK_BACKEND", "x11"), ("GSK_RENDERER", "cairo"), ("GTK_A11Y", "none")]);
        command.env("GSETTINGS_BACKEND", "memory");
        command
    }

    fn log(&self) -> String {
        fs::read_to_string(self.path("data/logs/millrace.log")).unwrap_or_default()
    }

    fn wait_for_log(&self, text: &str) -> Result<()> {
        let end = Instant::now() + Duration::from_secs(30);
        while !self.log().contains(text) {
            ensure!(Instant::now() < end, "no {text:?} in the log:\n{}", self.log());
            thread::sleep(Duration::from_millis(50));
        }
        Ok(())
    }
}

#[test]
fn it_runs_until_it_is_told_to_end() -> Result<()> {
    let rig = Rig::new()?;
    let mut program = Running(rig.command(&["--confirm-legal-notice"]).spawn()?);
    rig.wait_for_log("Peer ID")?;
    thread::sleep(Duration::from_secs(1));
    ensure!(program.0.try_wait()?.is_none(), "the program ended by itself");
    // A second start only hands over its torrents.
    ensure!(rig.command(&[]).status()?.success());

    kill(Pid::from_raw(program.0.id().try_into()?), Signal::SIGTERM)?;
    ensure!(program.0.wait()?.success());
    ensure!(rig.log().contains("Millrace is now ready to exit"), "{}", rig.log());
    // Unlike the program without a window, this one leaves the WebUI off.
    ensure!(!rig.log().contains("WebUI: Now listening"), "{}", rig.log());
    Ok(())
}

#[test]
fn torrents_from_the_command_line_wait_for_the_dialog() -> Result<()> {
    let rig = Rig::new()?;
    let magnet = |digit: &str, name: &str| format!("magnet:?xt=urn:btih:{}&dn={name}", digit.repeat(40));
    let skipped = magnet("1", "skipped");
    let mut program = Running(rig.command(&["--confirm-legal-notice", "--skip-dialog=true", &skipped]).spawn()?);
    rig.wait_for_log("Added new torrent. Torrent: \"skipped\"")?;
    // One from another instance, and then one that shows that its turn has come.
    ensure!(rig.command(&[&magnet("2", "asked")]).status()?.success());
    ensure!(rig.command(&["--skip-dialog=true", &magnet("3", "last")]).status()?.success());
    rig.wait_for_log("Added new torrent. Torrent: \"last\"")?;
    ensure!(!rig.log().contains("Torrent: \"asked\""), "{}", rig.log());
    kill(Pid::from_raw(program.0.id().try_into()?), Signal::SIGTERM)?;
    // An open dialog does not keep the program.
    ensure!(program.0.wait()?.success());
    Ok(())
}

#[test]
fn without_a_display_it_says_so() -> Result<()> {
    let rig = Rig::new()?;
    let output = rig.command(&["--confirm-legal-notice"]).env("DISPLAY", ":none").output()?;
    ensure!(!output.status.success());
    let error = String::from_utf8(output.stderr)?;
    ensure!(error.contains("cannot open the graphical interface"), "{error}");
    // These need no display.
    for argument in ["--help", "--version"] {
        ensure!(rig.command(&[argument]).env("DISPLAY", ":none").output()?.status.success(), "{argument}");
    }
    Ok(())
}
