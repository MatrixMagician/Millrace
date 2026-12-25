//! Runs the graphical program on a display of its own.

mod rig;

use std::thread;
use std::time::Duration;

use anyhow::{Result, ensure};
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use rig::{Rig, Running};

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
