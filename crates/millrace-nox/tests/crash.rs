//! What the program tells of a crash.

use std::fs;
use std::os::unix::process::ExitStatusExt;
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use mr_swarm::free_port;
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;

/// The errors that the program prints when it gets the signal.
fn crash(signal: Signal) -> Result<String> {
    let root = tempfile::tempdir()?;
    fs::create_dir_all(root.path().join("millrace/config"))?;
    let settings = "[BitTorrent]\nSession\\DHTEnabled=false\nSession\\LSDEnabled=false\nSession\\PeXEnabled=false\n";
    fs::write(root.path().join("millrace/config/millrace.conf"), settings)?;
    let errors = root.path().join("errors");
    let mut command = Command::new(env!("CARGO_BIN_EXE_millrace-nox"));
    command.arg(format!("--profile={}", root.path().display())).arg("--confirm-legal-notice");
    command.env("QBT_WEBUI_PORT", free_port()?.to_string()).stdin(Stdio::null()).stdout(Stdio::null());
    let mut program = command.stderr(fs::File::create(&errors)?).spawn()?;
    let log = root.path().join("millrace/data/logs/millrace.log");
    let end = Instant::now() + Duration::from_secs(30);
    while !fs::read_to_string(&log).unwrap_or_default().contains("Peer ID") {
        if Instant::now() > end {
            program.kill()?;
            anyhow::bail!("the program does not start");
        }
        sleep(Duration::from_millis(20));
    }
    kill(Pid::from_raw(program.id().try_into()?), signal)?;
    let status = program.wait()?;
    let errors = fs::read_to_string(errors)?;
    ensure!(status.signal() == Some(signal as i32), "{status}\n{errors}");
    Ok(errors)
}

#[test]
fn a_crash_is_reported() -> Result<()> {
    for signal in [Signal::SIGABRT, Signal::SIGSEGV] {
        let errors = crash(signal)?;
        let start = format!(
            "\n\n*************************************************************\n\
            Please file a bug report at https://github.com/MatrixMagician/Millrace/issues and provide the following \
            information:\n\nMillrace version: {} (qBittorrent 5.3.1)\n\nCaught signal: {}\n```\n 0# ",
            env!("CARGO_PKG_VERSION"),
            signal.as_str()
        );
        let trace = errors.strip_prefix(start.as_str()).with_context(|| errors.clone())?;
        let trace = trace.strip_suffix("\n```\n\n").with_context(|| errors.clone())?;
        // Functions of this program have a name and a place, and those of a library at least its file.
        let has = |parts: &[&str]| trace.lines().any(|line| parts.iter().all(|part| line.contains(part)));
        ensure!(has(&["mr_app::run::run", "crates/mr-app/src/run.rs:"]), "{trace}");
        ensure!(has(&["millrace_nox::main", "crates/millrace-nox/src/main.rs:2"]), "{trace}");
        ensure!(has(&[" in ", "/libc.so.6"]), "{trace}");
    }
    Ok(())
}
