//! Runs the graphical program with mock services of the desktop.

mod rig;

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use futures_util::StreamExt;
use mr_swarm::fixtures;
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use rig::{Rig, Running};
use zbus::connection::Builder;
use zbus::message::Type;
use zbus::{Connection, Message, MessageStream, OwnedVariant};

/// The program looks at its torrents once a minute.
const PATIENCE: Duration = Duration::from_secs(90);
/// Long enough for something that should not come.
const QUIET: Duration = Duration::from_millis(700);

type Calls = Arc<Mutex<Vec<String>>>;

/// A private bus with services that write down their calls.
struct Bus {
    _daemon: Running,
    address: String,
    calls: Calls,
}

impl Bus {
    fn start(rig: &Rig, name: &str) -> Result<Self> {
        let config = rig.path(&format!("{name}.conf"));
        let text = r#"<busconfig><listen>unix:tmpdir=/tmp</listen><policy context="default"><allow send_destination="*"/>
            <allow receive_sender="*"/><allow own="*"/></policy></busconfig>"#;
        fs::write(&config, text)?;
        let mut daemon = Command::new("dbus-daemon");
        daemon.arg("--nofork").arg("--print-address").arg("--config-file").arg(config).stdout(Stdio::piped());
        let mut daemon = Running(daemon.spawn()?);
        let mut address = String::new();
        BufReader::new(daemon.0.stdout.take().context("no output")?).read_line(&mut address)?;
        Ok(Self { _daemon: daemon, address: address.trim().to_owned(), calls: Calls::default() })
    }

    async fn serve(&self, names: &[&'static str]) -> Result<()> {
        let bus = Builder::address(self.address.as_str()).build().await?;
        let mut messages = MessageStream::from(&bus);
        let (calls, own) = (Arc::clone(&self.calls), bus.clone());
        tokio::spawn(async move {
            while let Some(Ok(message)) = messages.next().await {
                if message.message_type() == Type::MethodCall {
                    // An error shows as a call that is missing.
                    let _ = answer(&own, &message, &calls).await;
                }
            }
        });
        for name in names {
            bus.request_name(*name).await?;
        }
        Ok(())
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    fn wait_for(&self, call: &str, rig: &Rig) -> Result<()> {
        let end = Instant::now() + PATIENCE;
        while !self.calls().iter().any(|known| known == call) {
            ensure!(Instant::now() < end, "no {call:?} in {:?}. Log:\n{}", self.calls(), rig.log());
            sleep(Duration::from_millis(10));
        }
        Ok(())
    }
}

async fn answer(bus: &Connection, call: &Message, calls: &Calls) -> zbus::Result<()> {
    type Notice<'a> = (&'a str, u32, &'a str, &'a str, &'a str, Vec<&'a str>, HashMap<String, OwnedVariant>, i32);
    let (header, body) = (call.header(), call.body());
    let method = header.member().map(ToString::to_string).unwrap_or_default();
    let note = |text: String| calls.lock().unwrap().push(text);
    match method.as_str() {
        "Notify" => {
            let (_, _, _, title, text, _, _, timeout): Notice = body.deserialize()?;
            note(format!("{title}|{text}|{timeout}"));
            bus.reply(&header, &1_u32).await
        }
        "Inhibit" => {
            note(method);
            bus.reply(&header, &7_u32).await
        }
        _ => {
            note(method);
            // Whoever waits for this has not done anything else in the meantime.
            tokio::time::sleep(Duration::from_millis(300)).await;
            if header.member().is_some_and(|member| member.as_str() == "Uninhibit") {
                note("Uninhibit is done".to_owned());
            }
            bus.reply(&header, &()).await
        }
    }
}

#[test]
fn the_desktop_hears_of_downloads_and_goes_to_sleep() -> Result<()> {
    const SETTINGS: &str = "Session\\RefreshInterval=100\n\n[GUI]\nNotifications\\TorrentAdded=true\nNotifications\\Timeout=5000\n\n\
        [Preferences]\nDownloads\\AutoSuspendOnCompletion=true\nGeneral\\PreventFromSuspendWhenSeeding=true\n";
    let rig = Rig::with_settings(SETTINGS)?;
    let (session, system) = (Bus::start(&rig, "session")?, Bus::start(&rig, "system")?);
    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(session.serve(&["org.freedesktop.Notifications", "org.gnome.SessionManager"]))?;
    runtime.block_on(system.serve(&["org.freedesktop.login1"]))?;
    let start = |arguments: &[&str]| {
        let mut command = rig.command(arguments);
        command.env("DBUS_SESSION_BUS_ADDRESS", &session.address).env("DBUS_SYSTEM_BUS_ADDRESS", &system.address);
        command.spawn().map(Running)
    };

    let (content, torrent, broken) = (rig.path("content"), rig.path("v1.torrent"), rig.path("broken.torrent"));
    let fixture = fixtures().find(|fixture| fixture.name == "v1").context("no fixture")?;
    fs::write(&torrent, fixture.create(&content, "http://127.0.0.1:9/announce", None)?)?;
    fs::write(&broken, "nothing")?;
    let [content, torrent, broken] = [&content, &torrent, &broken].map(|path| path.display().to_string());
    let mut program = start(&["--confirm-legal-notice", "--skip-dialog=true", &broken])?;
    rig.wait_for_log("interface. Interface: org.gnome.SessionManager")?;
    let is_refusal = |call: &String| {
        call.starts_with(&format!("Add torrent failed|Couldn't add torrent '{broken}', reason: "))
            && call.ends_with(".|5000")
    };
    let end = Instant::now() + PATIENCE;
    while !session.calls().iter().any(is_refusal) {
        ensure!(Instant::now() < end, "{:?}", session.calls());
        sleep(Duration::from_millis(10));
    }
    ensure!(rig.command(&["--skip-dialog=true", &format!("--save-path={content}"), &torrent]).status()?.success());
    session.wait_for("Torrent added|'single.bin' was added.|5000", &rig)?;
    session.wait_for("Download completed|'single.bin' has finished downloading.|5000", &rig)?;

    // Nobody answers the question. The computer sleeps once the program has saved everything.
    ensure!(system.calls().is_empty(), "{:?}", system.calls());
    system.wait_for("Suspend", &rig)?;
    ensure!(rig.log().contains("Millrace is now ready to exit"), "{}", rig.log());
    ensure!(program.0.wait()?.success());
    let settings = rig.path("config/millrace.conf");
    let saved = fs::read_to_string(&settings)?;
    ensure!(saved.contains("AutoSuspendOnCompletion=false"), "{saved}");

    // The torrent comes back complete, which is no news but keeps the computer awake.
    fs::write(&settings, saved.replace("[GUI]\n", "[GUI]\nNotifications\\Enabled=false\n"))?;
    session.calls.lock().unwrap().clear();
    let mut program = start(&["--skip-dialog=true", &broken])?;
    session.wait_for("Inhibit", &rig)?;
    let refusals = rig.log().matches("Failed to add torrent. Source").count();
    ensure!(refusals == 2, "{}", rig.log());
    sleep(QUIET);
    ensure!(session.calls() == ["Inhibit"], "{:?}", session.calls());
    kill(Pid::from_raw(program.0.id().try_into()?), Signal::SIGTERM)?;
    ensure!(program.0.wait()?.success());
    // The program waits for the answer. Otherwise the computer could not sleep right after it.
    ensure!(session.calls() == ["Inhibit", "Uninhibit", "Uninhibit is done"], "{:?}", session.calls());
    ensure!(system.calls() == ["Suspend"], "{:?}", system.calls());
    Ok(())
}
