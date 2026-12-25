//! The program on a display of its own.

use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use std::{fs, thread};

use anyhow::{Context, Result, ensure};

/// Ends the process with the test.
pub struct Running(pub Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub struct Rig {
    pub root: tempfile::TempDir,
    pub display: String,
    _server: Running,
}

impl Rig {
    #[allow(dead_code, reason = "not every test uses it")]
    pub fn new() -> Result<Self> {
        Self::with_settings("")
    }

    /// The settings go on in the section `BitTorrent`.
    pub fn with_settings(extra: &str) -> Result<Self> {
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
        fs::write(rig.path("config/millrace.conf"), format!("{settings}{extra}"))?;
        Ok(rig)
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.root.path().join("millrace").join(name)
    }

    pub fn command(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_millrace"));
        command.arg(format!("--profile={}", self.root.path().display())).args(arguments).stdin(Stdio::null());
        command.env("DISPLAY", &self.display).env_remove("WAYLAND_DISPLAY");
        command.envs([("GDK_BACKEND", "x11"), ("GSK_RENDERER", "cairo"), ("GTK_A11Y", "none")]);
        command.env("GSETTINGS_BACKEND", "memory");
        command
    }

    pub fn log(&self) -> String {
        fs::read_to_string(self.path("data/logs/millrace.log")).unwrap_or_default()
    }

    pub fn wait_for_log(&self, text: &str) -> Result<()> {
        let end = Instant::now() + Duration::from_secs(30);
        while !self.log().contains(text) {
            ensure!(Instant::now() < end, "no {text:?} in the log:\n{}", self.log());
            thread::sleep(Duration::from_millis(50));
        }
        Ok(())
    }
}
