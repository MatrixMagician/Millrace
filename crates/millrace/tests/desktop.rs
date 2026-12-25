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
use zbus::{Connection, Message, MessageStream, OwnedVariant, Variant};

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
        // Of the notification area: an icon, and whether anything shows it.
        "RegisterStatusNotifierItem" => {
            note(body.deserialize::<String>()?);
            bus.reply(&header, &()).await
        }
        "Get" => bus.reply(&header, &Variant::from(true)).await,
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
    const SETTINGS: &str = "Session\\RefreshInterval=100\n\n\
        [Application]\nGUI\\Notifications\\TorrentAdded=true\n\n[GUI]\nNotifications\\Timeout=5000\n\n\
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

/// The icon of the program, as the notification area sees it.
struct Icon {
    runtime: tokio::runtime::Runtime,
    bus: Connection,
    name: String,
}

/// The width and the height of a picture.
type Size = (u32, u32);
/// An entry of a menu: the number, the properties and the entries below it.
type Entry = (i32, HashMap<String, OwnedVariant>, Vec<OwnedVariant>);

impl Icon {
    fn call<B, R>(&self, path: &str, interface: &str, method: &str, body: &B) -> Result<R>
    where
        B: serde::Serialize + zbus::DynamicType,
        R: serde::de::DeserializeOwned + zbus::Type,
    {
        let call = self.bus.call_method(Some(self.name.as_str()), path, Some(interface), method, body);
        Ok(self.runtime.block_on(call)?.body().deserialize()?)
    }

    fn property<R: TryFrom<OwnedVariant>>(&self, name: &str) -> Result<R> {
        let arguments = ("org.kde.StatusNotifierItem", name);
        let value: OwnedVariant =
            self.call("/StatusNotifierItem", "org.freedesktop.DBus.Properties", "Get", &arguments)?;
        value.try_into().map_err(|_| anyhow::anyhow!("another type of {name}"))
    }

    fn layout(&self) -> Result<Vec<Entry>> {
        let arguments = (0_i32, -1_i32, Vec::<String>::new());
        let (_, (_, _, entries)): (u32, Entry) =
            self.call("/MenuBar", "com.canonical.dbusmenu", "GetLayout", &arguments)?;
        entries.into_iter().map(|entry| Ok(Entry::try_from(entry)?)).collect()
    }

    /// The labels with the width and the height of the icon beside them. Separators are left out.
    fn menu_icons(&self) -> Result<Vec<(String, Option<Size>)>> {
        let mut icons = Vec::new();
        for (_, mut properties, _) in self.layout()? {
            let Some(label) = properties.remove("label") else { continue };
            let data = properties.remove("icon-data").map(Vec::<u8>::try_from).transpose()?;
            icons.push((String::try_from(label)?, data.map(|data| png_size(&data)).transpose()?));
        }
        Ok(icons)
    }

    /// The number, the label, whether it is enabled and whether it is checked. A separator has no label.
    fn entries(&self) -> Result<Vec<(i32, String, bool, bool)>> {
        let entry = |(id, mut properties, _): Entry| -> Result<_> {
            let label = properties.remove("label").map(String::try_from).transpose()?.unwrap_or_default();
            let is_enabled = properties.remove("enabled").map(bool::try_from).transpose()?.unwrap_or(true);
            let state = properties.remove("toggle-state").map(i32::try_from).transpose()?.unwrap_or(0);
            Ok((id, label, is_enabled, state == 1))
        };
        self.layout()?.into_iter().map(entry).collect()
    }

    fn labels(&self) -> Result<Vec<String>> {
        Ok(self.entries()?.into_iter().map(|(_, label, ..)| label).collect())
    }

    fn choose(&self, label: &str) -> Result<()> {
        let entries = self.entries()?;
        let (id, ..) = entries.iter().find(|(_, known, ..)| known == label).context("no such entry")?;
        self.call("/MenuBar", "com.canonical.dbusmenu", "Event", &(*id, "clicked", Variant::from(0_i32), 0_u32))
    }

    fn click(&self) -> Result<()> {
        self.call("/StatusNotifierItem", "org.kde.StatusNotifierItem", "Activate", &(0_i32, 0_i32))
    }

    fn wait_for(&self, what: &str, is_there: impl Fn(&[(i32, String, bool, bool)]) -> bool) -> Result<()> {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let entries = self.entries()?;
            if is_there(&entries) {
                return Ok(());
            }
            ensure!(Instant::now() < end, "no {what}: {entries:?}");
            sleep(Duration::from_millis(20));
        }
    }

    /// The first entry names what a click would do.
    fn wait_for_first(&self, label: &str) -> Result<()> {
        self.wait_for(label, |entries| entries.first().is_some_and(|(_, first, ..)| first == label))
    }
}

fn png_size(data: &[u8]) -> Result<Size> {
    ensure!(data.starts_with(b"\x89PNG\r\n\x1a\n"), "not a PNG picture");
    let number =
        |at: usize| Ok::<_, anyhow::Error>(u32::from_be_bytes(data.get(at..at + 4).context("cut off")?.try_into()?));
    Ok((number(16)?, number(20)?))
}

/// Starts the program on this bus, and waits for its icon if it has one.
fn start_with_icon(rig: &Rig, session: &Bus, arguments: &[&str]) -> Result<(Running, Icon)> {
    session.calls.lock().unwrap().clear();
    let mut command = rig.command(&[&["--confirm-legal-notice"], arguments].concat());
    command.env("DBUS_SESSION_BUS_ADDRESS", &session.address).env("DBUS_SYSTEM_BUS_ADDRESS", "unix:path=/nowhere");
    let program = Running(command.spawn()?);
    let end = Instant::now() + Duration::from_secs(30);
    let name = loop {
        if let Some(name) = session.calls().into_iter().find(|call| call.contains("StatusNotifierItem")) {
            break name;
        }
        ensure!(Instant::now() < end, "no icon in {:?}. Log:\n{}", session.calls(), rig.log());
        sleep(Duration::from_millis(10));
    };
    let runtime = tokio::runtime::Runtime::new()?;
    let bus = runtime.block_on(Builder::address(session.address.as_str()).build())?;
    Ok((program, Icon { runtime, bus, name }))
}

#[test]
fn an_icon_in_the_notification_area_controls_the_program() -> Result<()> {
    let rig = Rig::new()?;
    let session = Bus::start(&rig, "session")?;
    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(session.serve(&["org.kde.StatusNotifierWatcher"]))?;

    let (mut program, icon) = start_with_icon(&rig, &session, &[])?;
    icon.wait_for_first("Hide")?;
    let expected = [
        "Hide",
        "",
        "_Add Torrent File...",
        "Add Torrent _Link...",
        "",
        "Alternative Speed Limits",
        "Set Global Speed Limits...",
        "",
        "Pau_se Session",
        "",
        "E_xit",
    ];
    ensure!(icon.labels()? == expected, "{:?}", icon.labels()?);
    type Pictures = Vec<(i32, i32, Vec<u8>)>;
    let normal: Pictures = icon.property("IconPixmap")?;
    ensure!(
        normal.iter().map(|(width, height, _)| (*width, *height)).eq([16, 22, 32, 48, 64].map(|size| (size, size)))
    );
    // Something is drawn, and around it the picture is transparent.
    ensure!(normal.iter().all(|(width, _, argb)| {
        argb.len() == usize::try_from(width * width * 4).unwrap()
            && argb.chunks(4).any(|pixel| pixel[0] == 255)
            && argb[0] == 0
    }));
    let tooltip = || -> Result<String> {
        let (_, _, title, _): (String, Pictures, String, String) = icon.property("ToolTip")?;
        Ok(title.replace('\u{a0}', " "))
    };
    ensure!(tooltip()? == "DL speed: 0 B/s\nUP speed: 0 B/s", "{}", tooltip()?);

    // A click hides the window, the next one shows it, and so does another start of the program.
    icon.click()?;
    icon.wait_for_first("Show")?;
    icon.click()?;
    icon.wait_for_first("Hide")?;
    icon.choose("Hide")?;
    icon.wait_for_first("Show")?;
    ensure!(rig.command(&[]).status()?.success());
    icon.wait_for_first("Hide")?;

    icon.choose("Pau_se Session")?;
    icon.wait_for("a paused session", |entries| entries.iter().any(|(_, label, ..)| label == "R_esume Session"))?;
    ensure!(tooltip()? == "Paused", "{}", tooltip()?);
    icon.choose("Alternative Speed Limits")?;
    icon.wait_for("the other limits", |entries| entries[5].3)?;
    icon.choose("E_xit")?;
    ensure!(program.0.wait()?.success());

    // A locked window stays hidden, and its menu does nothing.
    let settings = rig.path("config/millrace.conf");
    let saved = fs::read_to_string(&settings)?;
    fs::write(&settings, format!("{saved}\n[Appearance]\nTrayIconStyle=Monochrome\n\n[Locking]\nlocked=true\n"))?;
    let (mut program, icon) = start_with_icon(&rig, &session, &[])?;
    icon.wait_for_first("Show")?;
    let entries = icon.entries()?;
    ensure!(entries.iter().all(|(_, label, is_enabled, _)| label.is_empty() || !is_enabled), "{entries:?}");
    ensure!(icon.property::<Pictures>("IconPixmap")? != normal);
    kill(Pid::from_raw(program.0.id().try_into()?), Signal::SIGTERM)?;
    ensure!(program.0.wait()?.success());

    // Without the option there is no icon, and nothing hides the window.
    fs::write(&settings, format!("{saved}\n[Preferences]\nGeneral\\SystrayEnabled=false\n"))?;
    session.calls.lock().unwrap().clear();
    let mut command = rig.command(&[]);
    let mut program = Running(command.env("DBUS_SESSION_BUS_ADDRESS", &session.address).spawn()?);
    let started = rig.log().matches("Peer ID").count();
    let end = Instant::now() + Duration::from_secs(30);
    while rig.log().matches("Peer ID").count() == started {
        ensure!(Instant::now() < end, "{}", rig.log());
        sleep(Duration::from_millis(10));
    }
    sleep(Duration::from_secs(1));
    ensure!(!session.calls().iter().any(|call| call.contains("StatusNotifierItem")), "{:?}", session.calls());
    kill(Pid::from_raw(program.0.id().try_into()?), Signal::SIGTERM)?;
    ensure!(program.0.wait()?.success());
    Ok(())
}

#[test]
fn the_menu_of_the_icon_has_icons_too() -> Result<()> {
    let rig = Rig::new()?;
    let session = Bus::start(&rig, "session")?;
    let runtime = tokio::runtime::Runtime::new()?;
    runtime.block_on(session.serve(&["org.kde.StatusNotifierWatcher"]))?;
    let stop = |mut program: Running| -> Result<()> {
        kill(Pid::from_raw(program.0.id().try_into()?), Signal::SIGTERM)?;
        ensure!(program.0.wait()?.success());
        Ok(())
    };
    let expect = |icon: &Icon, session: &str, heights: [Option<u32>; 5]| -> Result<()> {
        let [open, link, limits, pause, exit] = heights.map(|height| height.map(|height| (16, height)));
        let expected = [
            ("Hide", None),
            ("_Add Torrent File...", open),
            ("Add Torrent _Link...", link),
            ("Alternative Speed Limits", None),
            ("Set Global Speed Limits...", limits),
            (session, pause),
            ("E_xit", exit),
        ];
        let shown = icon.menu_icons()?;
        ensure!(shown.iter().map(|(label, size)| (label.as_str(), *size)).eq(expected), "{shown:?}");
        Ok(())
    };

    let (program, icon) = start_with_icon(&rig, &session, &[])?;
    icon.wait_for_first("Hide")?;
    expect(&icon, "Pau_se Session", [Some(16); 5])?;
    stop(program)?;

    // Each icon of this theme has a height of its own, which tells them apart.
    let theme = rig.path("config/themes/default/icons/light");
    fs::create_dir_all(&theme)?;
    let names = ["list-add", "insert-link", "speedometer", "pause-session", "application-exit", "torrent-start"];
    for (name, height) in names.into_iter().zip(5..) {
        let picture = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"16\" height=\"{height}\"><path d=\"M0 0h16v{height}H0z\"/></svg>"
        );
        fs::write(theme.join(format!("{name}.svg")), picture)?;
    }
    let (program, icon) = start_with_icon(&rig, &session, &[])?;
    icon.wait_for_first("Hide")?;
    expect(&icon, "Pau_se Session", [5, 6, 7, 8, 9].map(Some))?;
    icon.choose("Pau_se Session")?;
    icon.wait_for("a paused session", |entries| entries.iter().any(|(_, label, ..)| label == "R_esume Session"))?;
    expect(&icon, "R_esume Session", [5, 6, 7, 10, 9].map(Some))?;
    icon.choose("R_esume Session")?;
    icon.wait_for("a running session", |entries| entries.iter().any(|(_, label, ..)| label == "Pau_se Session"))?;
    stop(program)?;

    let settings = rig.path("config/millrace.conf");
    let saved = fs::read_to_string(&settings)?;
    fs::write(&settings, format!("{saved}\n[Preferences]\nAdvanced\\EnableIconsInMenus=false\n"))?;
    let (program, icon) = start_with_icon(&rig, &session, &[])?;
    icon.wait_for_first("Hide")?;
    expect(&icon, "Pau_se Session", [None; 5])?;
    stop(program)
}
