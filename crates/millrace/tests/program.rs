//! Runs the graphical program on a display of its own.

mod rig;

use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};
use std::{fs, thread};

use anyhow::{Context, Result, ensure};
use mr_swarm::{crash_main_thread, fixtures};
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use rig::{Rig, Running};
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{AtomEnum, ClientMessageEvent, ConnectionExt, EventMask, Window};
use x11rb::wrapper::ConnectionExt as _;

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

/// The window with this title on the display.
fn find_window(display: &impl Connection, title: &str) -> Result<Option<Window>> {
    let mut open: Vec<_> = display.setup().roots.iter().map(|screen| screen.root).collect();
    while let Some(window) = open.pop() {
        // A window may go away at any time.
        let Ok(tree) = display.query_tree(window)?.reply() else { continue };
        open.extend(tree.children);
        let name = display.get_property(false, window, AtomEnum::WM_NAME, AtomEnum::ANY, 0, 100)?.reply();
        if name.is_ok_and(|name| name.value == title.as_bytes()) {
            return Ok(Some(window));
        }
    }
    Ok(None)
}

#[test]
fn a_crash_shows_a_dialog() -> Result<()> {
    // The process that shows it finds the language of the user by itself.
    let rig = Rig::with_settings("\n[Preferences]\nGeneral\\Locale=de\n")?;
    let errors = rig.root.path().join("errors");
    let mut command = rig.command(&["--confirm-legal-notice"]);
    let mut program = Running(command.stderr(fs::File::create(&errors)?).spawn()?);
    rig.wait_for_log("Peer ID")?;
    let (display, _) = x11rb::connect(Some(&rig.display))?;
    ensure!(find_window(&display, "Absturzinformationen")?.is_none());
    crash_main_thread(program.0.id(), Signal::SIGSEGV)?;
    let end = Instant::now() + Duration::from_secs(30);
    let window = loop {
        if let Some(window) = find_window(&display, "Absturzinformationen")? {
            break window;
        }
        ensure!(Instant::now() < end, "no dialog:\n{}", fs::read_to_string(&errors)?);
        thread::sleep(Duration::from_millis(50));
    };
    // The report is complete by now, and the program waits for the user.
    let report = fs::read_to_string(&errors)?;
    ensure!(report.contains("Caught signal: SIGSEGV\n```\n 0# ") && report.contains("millrace::main"), "{report}");
    ensure!(program.0.try_wait()?.is_none(), "the program did not wait");

    // As the button of the window does.
    let atom = |name: &[u8]| anyhow::Ok(display.intern_atom(false, name)?.reply()?.atom);
    let close = [atom(b"WM_DELETE_WINDOW")?, x11rb::CURRENT_TIME, 0, 0, 0];
    let message = ClientMessageEvent::new(32, window, atom(b"WM_PROTOCOLS")?, close);
    display.send_event(false, window, EventMask::NO_EVENT, message)?;
    display.sync()?;
    let status = program.0.wait()?;
    ensure!(status.signal() == Some(Signal::SIGSEGV as i32), "{status}");
    Ok(())
}

#[test]
fn the_splash_screen_shows_only_if_wanted() -> Result<()> {
    let main_title = concat!("Millrace ", env!("CARGO_PKG_VERSION"));
    let wanted = "\n[Preferences]\nGeneral\\NoSplashScreen=false\n";
    // Without the setting it stays away, as in upstream.
    let cases = [
        (wanted, None, None, true),
        (wanted, Some("--no-splash"), None, false),
        (wanted, None, Some(("QBT_NO_SPLASH", "1")), false),
        ("", None, None, false),
    ];
    for (settings, argument, variable, expected) in cases {
        let rig = Rig::with_settings(settings)?;
        let (display, _) = x11rb::connect(Some(&rig.display))?;
        let mut command = rig.command(&["--confirm-legal-notice"]);
        let _program = Running(command.args(argument).envs(variable).spawn()?);
        let end = Instant::now() + Duration::from_secs(30);
        let (mut was_seen, mut main_since) = (false, None);
        // It comes with the window and stays for less than two seconds.
        while main_since.is_none_or(|since: Instant| since.elapsed() < Duration::from_secs(2)) {
            ensure!(Instant::now() < end, "no window:\n{}", rig.log());
            was_seen |= find_window(&display, "Millrace")?.is_some();
            if main_since.is_none() && find_window(&display, main_title)?.is_some() {
                main_since = Some(Instant::now());
            }
            thread::sleep(Duration::from_millis(20));
        }
        ensure!(was_seen == expected, "{argument:?} {variable:?} {settings:?}: {was_seen}");
        ensure!(find_window(&display, "Millrace")?.is_none(), "it stays");
    }
    Ok(())
}

/// Opens a file and a link as a file manager and a browser do.
#[test]
fn the_desktop_entry_opens_torrents_and_magnet_links() -> Result<()> {
    const ENTRY: &str = include_str!("../../../dist/org.millrace.Millrace.desktop");
    let value = |key: &str| ENTRY.lines().find_map(|line| line.strip_prefix(key)?.strip_prefix('=')).context("no key");
    let rig = Rig::new()?;
    let applications = rig.path("share/applications");
    fs::create_dir_all(&applications)?;
    fs::write(applications.join("org.millrace.Millrace.desktop"), ENTRY)?;
    // `update-desktop-database` writes this when a package is installed.
    let types = value("MimeType")?.split_terminator(';').map(|kind| format!("{kind}=org.millrace.Millrace.desktop;\n"));
    fs::write(applications.join("mimeinfo.cache"), format!("[MIME Cache]\n{}", types.collect::<String>()))?;

    let binary = Path::new(env!("CARGO_BIN_EXE_millrace")).parent().context("no folder")?;
    let path = format!("{}:{}", binary.display(), std::env::var("PATH")?);
    let open = |what: &str| -> Result<()> {
        let mut command = Command::new("gio");
        let program = rig.command(&[]);
        command.envs(program.get_envs().filter_map(|(name, value)| Some((name, value?))));
        command.env_remove("WAYLAND_DISPLAY").env("PATH", &path);
        command.env("XDG_DATA_HOME", rig.path("share")).env("XDG_CONFIG_HOME", rig.path("no-config"));
        command.env("QBT_PROFILE", rig.root.path());
        command.envs([("QBT_CONFIRM_LEGAL_NOTICE", "1"), ("QBT_SKIP_DIALOG", "true")]);
        ensure!(command.args(["open", what]).status()?.success(), "{what} did not open");
        Ok(())
    };
    let fixture = fixtures().find(|fixture| fixture.name == "v1").context("no fixture")?;
    // A space shows that the name arrives whole.
    let torrent = rig.path("a file.torrent");
    fs::write(&torrent, fixture.create(&rig.path("content"), "http://127.0.0.1:9/announce", None)?)?;
    open(torrent.to_str().context("no UTF-8")?)?;
    rig.wait_for_log("Added new torrent. Torrent: \"single.bin\"")?;
    open(&format!("magnet:?xt=urn:btih:{}&dn=linked", "1".repeat(40)))?;
    rig.wait_for_log("Added new torrent. Torrent: \"linked\"")?;

    // The desktop finds the entry of a window by its class.
    let (display, _) = x11rb::connect(Some(&rig.display))?;
    let title = concat!("Millrace ", env!("CARGO_PKG_VERSION"));
    let window = find_window(&display, title)?.context("no window")?;
    let class = display.get_property(false, window, AtomEnum::WM_CLASS, AtomEnum::ANY, 0, 100)?.reply()?.value;
    let wanted = value("StartupWMClass")?;
    ensure!(class.split(|byte| *byte == 0).any(|name| name == wanted.as_bytes()), "{:?}", String::from_utf8(class));

    let log = rig.log();
    let id = log.split_once("Process ID: ").and_then(|(_, rest)| rest.lines().next()).context("no process")?;
    kill(Pid::from_raw(id.parse()?), Signal::SIGTERM)?;
    rig.wait_for_log("Millrace is now ready to exit")
}
