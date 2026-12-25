//! Every call, against mock services on private buses.

use std::collections::HashMap;
use std::fmt::Debug;
use std::fs;
use std::io::{BufRead, BufReader, Read, pipe};
use std::os::fd::OwnedFd;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use mr_config::Utf8Path;
use mr_core::{Log, LogKind};
use mr_desktop::{Desktop, Notifier, PowerAction, SleepInhibitor};
use tempfile::TempDir;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tokio::task::spawn_blocking;
use tokio::time::{sleep, timeout};
use zbus::connection::Builder;
use zbus::message::Type;
use zbus::{Connection, Message, MessageStream, OwnedVariant};

const PATIENCE: Duration = Duration::from_secs(20);
/// Long enough for a call that should not come.
const QUIET: Duration = Duration::from_millis(300);

const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
const GNOME: &str = "org.gnome.SessionManager";
const LOGIND: &str = "org.freedesktop.login1";
const FREEDESKTOP: &str = "org.freedesktop.PowerManagement";
const FILE_MANAGER: &str = "org.freedesktop.FileManager1";

const REASON: &str = "Active torrents are currently present";

/// A private `dbus-daemon`.
struct Bus {
    daemon: Child,
    address: String,
}

impl Bus {
    /// `services` is the folder with the services that the bus can start.
    fn start(root: &TempDir, name: &str) -> Self {
        let services = root.path().join(name);
        fs::create_dir(&services).unwrap();
        let config = root.path().join(format!("{name}.conf"));
        let text = format!(
            r#"<busconfig>
                <listen>unix:tmpdir=/tmp</listen>
                <servicedir>{}</servicedir>
                <policy context="default"><allow send_destination="*"/><allow receive_sender="*"/><allow own="*"/></policy>
            </busconfig>"#,
            services.display()
        );
        fs::write(&config, text).unwrap();
        let mut daemon = Command::new("dbus-daemon");
        daemon.arg("--nofork").arg("--print-address").arg("--config-file").arg(config).stdout(Stdio::piped());
        let mut daemon = daemon.spawn().expect("the tests need dbus-daemon");
        let mut address = String::new();
        BufReader::new(daemon.stdout.take().unwrap()).read_line(&mut address).unwrap();
        Self { daemon, address: address.trim().to_owned() }
    }

    async fn connect(&self) -> Connection {
        Builder::address(self.address.as_str()).method_timeout(PATIENCE).build().await.unwrap()
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

struct Rig {
    session: Bus,
    system: Bus,
    // After the buses, which watch their folders in it.
    root: TempDir,
    desktop: Desktop,
    log: Arc<Log>,
}

impl Rig {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let (session, system) = (Bus::start(&root, "session"), Bus::start(&root, "system"));
        // Stands in for the programs of the desktop, and tells how it was called.
        let opener = root.path().join("xdg-open");
        let told = root.path().join("told");
        let script =
            format!("#!/bin/sh\nprintf '%s|' \"${{0##*/}}\" \"$@\" >'{0}.new'\nmv '{0}.new' '{0}'\n", told.display());
        fs::write(&opener, script).unwrap();
        fs::set_permissions(&opener, fs::Permissions::from_mode(0o755)).unwrap();
        let desktop = Desktop::at(&session.address, &system.address, root.path());
        Self { session, system, root, desktop, log: Arc::default() }
    }

    fn inhibitor(&self) -> SleepInhibitor {
        SleepInhibitor::new(&self.desktop, Arc::clone(&self.log))
    }

    /// Waits for this many messages.
    async fn logged(&self, count: usize) -> Vec<(LogKind, String)> {
        let logged = async {
            while self.log.since(None).len() < count {
                sleep(Duration::from_millis(10)).await;
            }
        };
        timeout(PATIENCE, logged).await.expect("a message is missing");
        self.log.since(None).into_iter().map(|message| (message.kind, message.text)).collect()
    }

    async fn opened(&self) -> String {
        let told = self.root.path().join("told");
        let opened = async {
            loop {
                match fs::read_to_string(&told) {
                    Ok(text) => return text,
                    Err(_) => sleep(Duration::from_millis(10)).await,
                }
            }
        };
        timeout(PATIENCE, opened).await.expect("nothing was opened")
    }
}

/// A service that shows its calls to the test, which answers them.
struct Mock {
    bus: Connection,
    calls: UnboundedReceiver<Message>,
}

impl Mock {
    async fn start(bus: &Bus, name: &'static str) -> Self {
        let bus = bus.connect().await;
        let mut messages = MessageStream::from(&bus);
        let (sender, calls) = unbounded_channel();
        tokio::spawn(async move {
            while let Some(Ok(message)) = messages.next().await {
                if message.message_type() == Type::MethodCall && sender.send(message).is_err() {
                    return;
                }
            }
        });
        bus.request_name(name).await.unwrap();
        Self { bus, calls }
    }

    /// Checks the path, the interface, the method and the signature of the next call.
    async fn expect(&mut self, path: &str, interface: &str, method: &str, signature: &str) -> Message {
        let call = timeout(PATIENCE, self.calls.recv()).await.expect("a call is missing").unwrap();
        let header = call.header();
        assert_eq!(header.path().unwrap().as_str(), path);
        assert_eq!(header.interface().unwrap().as_str(), interface);
        assert_eq!(header.member().unwrap().as_str(), method);
        assert_eq!(call.body().signature().to_string_no_parens(), signature);
        call
    }

    async fn expect_nothing(&mut self) {
        let call = timeout(QUIET, self.calls.recv()).await;
        assert!(call.is_err(), "unexpected: {call:?}");
    }

    async fn reply<B: serde::Serialize + zbus::DynamicType>(&self, call: &Message, body: &B) {
        self.bus.reply(&call.header(), body).await.unwrap();
    }

    async fn refuse(&self, call: &Message) {
        self.bus.reply_error(&call.header(), "org.example.Refused", &"Not today").await.unwrap();
    }

    async fn signal<B: serde::Serialize + zbus::DynamicType>(&self, name: &str, body: &B) {
        let path = "/org/freedesktop/Notifications";
        self.bus.emit_signal(None::<&str>, path, NOTIFICATIONS, name, body).await.unwrap();
    }
}

fn found(interface: &str) -> (LogKind, String) {
    (LogKind::Normal, format!("Power management found suitable D-Bus interface. Interface: {interface}"))
}

async fn expect_notification(mock: &mut Mock, title: &str, text: &str, timeout: i32) -> Message {
    let path = "/org/freedesktop/Notifications";
    let call = mock.expect(path, NOTIFICATIONS, "Notify", "susssasa{sv}i").await;
    let body = call.body();
    type Arguments<'a> = (&'a str, u32, &'a str, &'a str, &'a str, Vec<&'a str>, HashMap<String, OwnedVariant>, i32);
    let (name, replaced, icon, shown_title, shown_text, actions, mut hints, shown_timeout): Arguments =
        body.deserialize().unwrap();
    assert_eq!((name, replaced, icon), ("Millrace", 0, "org.millrace.Millrace"));
    assert_eq!((shown_title, shown_text, shown_timeout), (title, text, timeout));
    assert_eq!(actions, ["default", ""]);
    let entry = String::try_from(hints.remove("desktop-entry").unwrap()).unwrap();
    assert_eq!((entry.as_str(), hints.len()), ("org.millrace.Millrace", 0));
    call
}

async fn next<T: Debug>(items: &mut UnboundedReceiver<T>) -> Option<T> {
    timeout(PATIENCE, items.recv()).await.expect("nothing came")
}

#[tokio::test(flavor = "multi_thread")]
async fn clicks_on_own_notifications_are_told() {
    let rig = Rig::new();
    let mut mock = Mock::start(&rig.session, NOTIFICATIONS).await;
    let (notifier, mut clicks) = Notifier::new(&rig.desktop);

    notifier.show("Download completed", "'a <b>' has finished downloading.", -1);
    let first = expect_notification(&mut mock, "Download completed", "'a <b>' has finished downloading.", -1).await;
    // The second does not wait for the answer to the first.
    notifier.show("Torrent added", "'b' was added.", 5000);
    let second = expect_notification(&mut mock, "Torrent added", "'b' was added.", 5000).await;

    // The click comes right after the ID.
    mock.reply(&first, &7_u32).await;
    mock.signal("ActionInvoked", &(7_u32, "default")).await;
    assert_eq!(next(&mut clicks).await, Some(()));
    mock.reply(&second, &8_u32).await;
    mock.signal("ActionInvoked", &(8_u32, "default")).await;
    assert_eq!(next(&mut clicks).await, Some(()));

    // Those of another program, and one that is closed.
    mock.signal("ActionInvoked", &(9_u32, "default")).await;
    mock.signal("NotificationClosed", &(7_u32, 2_u32)).await;
    mock.signal("ActionInvoked", &(7_u32, "default")).await;
    assert!(timeout(QUIET, clicks.recv()).await.is_err());
    mock.signal("ActionInvoked", &(8_u32, "default")).await;
    assert_eq!(next(&mut clicks).await, Some(()));

    drop(notifier);
    assert_eq!(next(&mut clicks).await, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_notification_that_fails_does_not_stop_the_next() {
    let rig = Rig::new();
    let (notifier, mut clicks) = Notifier::new(&rig.desktop);
    // Nobody shows this one.
    notifier.show("a", "", 0);
    assert!(timeout(QUIET, clicks.recv()).await.is_err());

    let mut mock = Mock::start(&rig.session, NOTIFICATIONS).await;
    notifier.show("b", "", 0);
    let call = expect_notification(&mut mock, "b", "", 0).await;
    mock.refuse(&call).await;
    notifier.show("c", "", 0);
    // Also without the notifier.
    drop(notifier);
    expect_notification(&mut mock, "c", "", 0).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_bus_nothing_happens() {
    let desktop = Desktop::at("unix:path=/nonexistent", "unix:path=/nonexistent", "/nonexistent");
    let (notifier, mut clicks) = Notifier::new(&desktop);
    notifier.show("a", "", -1);
    assert_eq!(next(&mut clicks).await, None);

    let log = Arc::new(Log::default());
    let inhibitor = SleepInhibitor::new(&desktop, Arc::clone(&log));
    inhibitor.set_busy(true);
    inhibitor.stop().await;
    let text = "Power management error. Did not find a suitable D-Bus interface.";
    let message = log.since(None).pop().unwrap();
    assert_eq!((message.kind, message.text.as_str()), (LogKind::Warning, text));

    assert!(desktop.run(PowerAction::Suspend).await.is_err());
    let error = desktop.show_in_folder(Utf8Path::new("/tmp/a")).await.unwrap_err().to_string();
    assert!(error.starts_with("Could not run /nonexistent/xdg-open: "), "{error}");
}

#[tokio::test(flavor = "multi_thread")]
async fn gnome_comes_first() {
    let rig = Rig::new();
    let mut logind = Mock::start(&rig.system, LOGIND).await;
    let mut other = Mock::start(&rig.session, FREEDESKTOP).await;
    let mut gnome = Mock::start(&rig.session, GNOME).await;
    let path = "/org/gnome/SessionManager";

    let inhibitor = rig.inhibitor();
    assert_eq!(rig.logged(1).await, [found(GNOME)]);
    gnome.expect_nothing().await;
    inhibitor.set_busy(true);
    let call = gnome.expect(path, GNOME, "Inhibit", "susu").await;
    let body = call.body();
    let arguments: (&str, u32, &str, u32) = body.deserialize().unwrap();
    assert_eq!(arguments, ("Millrace", 0, REASON, 4));
    gnome.reply(&call, &41_u32).await;
    inhibitor.set_busy(true);
    gnome.expect_nothing().await;

    inhibitor.set_busy(false);
    let call = gnome.expect(path, GNOME, "Uninhibit", "u").await;
    assert_eq!(call.body().deserialize::<u32>().unwrap(), 41);
    // The last value counts once the service has answered.
    inhibitor.set_busy(true);
    inhibitor.set_busy(false);
    inhibitor.set_busy(true);
    gnome.expect_nothing().await;
    gnome.reply(&call, &()).await;
    let call = gnome.expect(path, GNOME, "Inhibit", "susu").await;
    gnome.reply(&call, &42_u32).await;

    let stopping = tokio::spawn(inhibitor.stop());
    let call = gnome.expect(path, GNOME, "Uninhibit", "u").await;
    assert_eq!(call.body().deserialize::<u32>().unwrap(), 42);
    assert!(!stopping.is_finished());
    gnome.reply(&call, &()).await;
    timeout(PATIENCE, stopping).await.unwrap().unwrap();
    logind.expect_nothing().await;
    other.expect_nothing().await;
    assert_eq!(rig.logged(1).await.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn logind_comes_second_and_sees_a_closed_descriptor() {
    let rig = Rig::new();
    let mut other = Mock::start(&rig.session, FREEDESKTOP).await;
    let mut logind = Mock::start(&rig.system, LOGIND).await;
    let manager = "org.freedesktop.login1.Manager";

    let inhibitor = rig.inhibitor();
    assert_eq!(rig.logged(1).await, [found(manager)]);
    // The second time, dropping the inhibitor ends it.
    let mut inhibitor = Some(inhibitor);
    for is_last in [false, true] {
        inhibitor.as_ref().unwrap().set_busy(true);
        let call = logind.expect("/org/freedesktop/login1", manager, "Inhibit", "ssss").await;
        let body = call.body();
        let arguments: (&str, &str, &str, &str) = body.deserialize().unwrap();
        assert_eq!(arguments, ("sleep", "Millrace", REASON, "block"));
        let (mut reader, writer) = pipe().unwrap();
        logind.reply(&call, &zbus::OwnedFd::from(OwnedFd::from(writer))).await;
        let closed = spawn_blocking(move || reader.read(&mut [0]).unwrap());
        sleep(QUIET).await;
        assert!(!closed.is_finished());
        if is_last {
            drop(inhibitor.take());
        } else {
            inhibitor.as_ref().unwrap().set_busy(false);
        }
        assert_eq!(timeout(PATIENCE, closed).await.unwrap().unwrap(), 0);
    }
    logind.expect_nothing().await;
    other.expect_nothing().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_freedesktop_service_comes_last() {
    let rig = Rig::new();
    let mut mock = Mock::start(&rig.session, FREEDESKTOP).await;
    let (path, interface) = ("/org/freedesktop/PowerManagement/Inhibit", "org.freedesktop.PowerManagement.Inhibit");

    let inhibitor = rig.inhibitor();
    assert_eq!(rig.logged(1).await, [found(interface)]);
    inhibitor.set_busy(true);
    let call = mock.expect(path, interface, "Inhibit", "ss").await;
    assert_eq!(call.body().deserialize::<(&str, &str)>().unwrap(), ("Millrace", REASON));
    // It is no longer wanted by the time the answer comes.
    inhibitor.set_busy(false);
    mock.expect_nothing().await;
    mock.reply(&call, &5_u32).await;
    let call = mock.expect(path, interface, "UnInhibit", "u").await;
    assert_eq!(call.body().deserialize::<u32>().unwrap(), 5);
    mock.reply(&call, &()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_error_ends_the_inhibition_for_good() {
    for fails_at_release in [false, true] {
        let rig = Rig::new();
        let mut gnome = Mock::start(&rig.session, GNOME).await;
        let path = "/org/gnome/SessionManager";
        let inhibitor = rig.inhibitor();
        inhibitor.set_busy(true);
        let mut call = gnome.expect(path, GNOME, "Inhibit", "susu").await;
        let mut action = "RequestBusy";
        if fails_at_release {
            gnome.reply(&call, &1_u32).await;
            inhibitor.set_busy(false);
            call = gnome.expect(path, GNOME, "Uninhibit", "u").await;
            action = "RequestIdle";
        }
        gnome.refuse(&call).await;
        let text = format!("Power management error. Action: {action}. Error: Not today");
        assert_eq!(rig.logged(2).await, [found(GNOME), (LogKind::Warning, text)]);
        inhibitor.set_busy(fails_at_release);
        inhibitor.set_busy(!fails_at_release);
        gnome.expect_nothing().await;
        inhibitor.stop().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_bus_starts_a_service_that_does_not_run() {
    let rig = Rig::new();
    let started = rig.root.path().join("started");
    let program = rig.root.path().join("program");
    fs::write(&program, format!("#!/bin/sh\n: >'{}'\nexec sleep 30\n", started.display())).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    let service = format!("[D-BUS Service]\nName={FREEDESKTOP}\nExec={}\n", program.display());
    fs::write(rig.root.path().join("session/test.service"), service).unwrap();
    // The bus looks at the folder again.
    let bus = rig.session.connect().await;
    let name = "org.freedesktop.DBus";
    bus.call_method(Some(name), "/org/freedesktop/DBus", Some(name), "ReloadConfig", &()).await.unwrap();

    let _inhibitor = rig.inhibitor();
    let is_started = async {
        while !started.exists() {
            sleep(Duration::from_millis(10)).await;
        }
    };
    timeout(PATIENCE, is_started).await.expect("the service was not started");
    let _mock = Mock::start(&rig.session, FREEDESKTOP).await;
    assert_eq!(rig.logged(1).await, [found("org.freedesktop.PowerManagement.Inhibit")]);
}

#[tokio::test(flavor = "multi_thread")]
async fn logind_runs_the_power_actions() {
    let rig = Rig::new();
    let missing = rig.desktop.run(PowerAction::ShutDown).await;
    assert!(missing.unwrap_err().to_string().contains(LOGIND));

    let mut logind = Mock::start(&rig.system, LOGIND).await;
    for (action, method) in [
        (PowerAction::ShutDown, "PowerOff"),
        (PowerAction::Reboot, "Reboot"),
        (PowerAction::Suspend, "Suspend"),
        (PowerAction::Hibernate, "Hibernate"),
    ] {
        for is_refused in [false, true] {
            let desktop = rig.desktop.clone();
            let running = tokio::spawn(async move { desktop.run(action).await });
            let call = logind.expect("/org/freedesktop/login1", "org.freedesktop.login1.Manager", method, "b").await;
            assert!(!call.body().deserialize::<bool>().unwrap());
            if is_refused {
                logind.refuse(&call).await;
                assert_eq!(running.await.unwrap().unwrap_err().to_string(), "Not today");
            } else {
                logind.reply(&call, &()).await;
                running.await.unwrap().unwrap();
            }
        }
    }
    logind.expect_nothing().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_file_manager_selects_the_item() {
    let rig = Rig::new();
    let mut mock = Mock::start(&rig.session, FILE_MANAGER).await;
    let path = rig.root.path().join("ä 100%#?.iso");
    fs::write(&path, "").unwrap();
    let shown = Utf8Path::from_path(&path).unwrap().to_owned();

    for is_refused in [false, true] {
        let (desktop, shown) = (rig.desktop.clone(), shown.clone());
        let showing = tokio::spawn(async move { desktop.show_in_folder(&shown).await });
        let call = mock.expect("/org/freedesktop/FileManager1", FILE_MANAGER, "ShowItems", "ass").await;
        let url = format!("file://{}/%C3%A4%20100%25%23%3F.iso", rig.root.path().display());
        assert_eq!(call.body().deserialize::<(Vec<&str>, &str)>().unwrap(), (vec![url.as_str()], ""));
        if is_refused {
            mock.refuse(&call).await;
        } else {
            mock.reply(&call, &()).await;
        }
        showing.await.unwrap().unwrap();
        let told: PathBuf = rig.root.path().join("told");
        if is_refused {
            assert_eq!(rig.opened().await, format!("xdg-open|{}|", rig.root.path().display()));
        } else {
            sleep(QUIET).await;
            assert!(!told.exists());
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_folder_opens_if_the_item_cannot_be_selected() {
    let rig = Rig::new();
    let folder = format!("xdg-open|{}|", rig.root.path().display());
    // No file manager is on the bus.
    let root = Utf8Path::from_path(rig.root.path()).unwrap();
    rig.desktop.show_in_folder(&root.join("xdg-open")).await.unwrap();
    assert_eq!(rig.opened().await, folder);

    fs::remove_file(rig.root.path().join("told")).unwrap();
    let mut mock = Mock::start(&rig.session, FILE_MANAGER).await;
    rig.desktop.show_in_folder(&root.join("missing")).await.unwrap();
    assert_eq!(rig.opened().await, folder);
    mock.expect_nothing().await;
}

/// The options are those of `invokeFileManager`.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_manager_that_is_not_on_the_bus_starts_with_the_item() {
    let rig = Rig::new();
    let root = Utf8Path::from_path(rig.root.path()).unwrap();
    let (file, folder) = (root.join("a b.iso"), root.join("films"));
    fs::write(&file, "").unwrap();
    fs::create_dir(&folder).unwrap();
    let write = |name: &str, script: String| {
        fs::write(root.join(name), script).unwrap();
        fs::set_permissions(root.join(name), fs::Permissions::from_mode(0o755)).unwrap();
    };
    for name in ["dolphin", "nemo", "konqueror", "thunar"] {
        fs::copy(root.join("xdg-open"), root.join(name)).unwrap();
    }
    let nautilus = fs::read_to_string(root.join("xdg-open")).unwrap();
    let old = "#!/bin/sh\n[ \"$1\" = --version ] && echo 'GNOME nautilus 3.26.4' && exit";
    write("nautilus", nautilus.replacen("#!/bin/sh", old, 1));

    let cases = [
        ("dolphin", format!("dolphin|--select|{file}|"), format!("dolphin|--select|{folder}|")),
        ("org.kde.dolphin", format!("dolphin|--select|{file}|"), format!("dolphin|--select|{folder}|")),
        ("org.gnome.Nautilus", format!("nautilus|--no-desktop|{file}|"), format!("nautilus|--no-desktop|{root}|")),
        ("nemo", format!("nemo|--no-desktop|{file}|"), format!("nemo|--no-desktop|{root}|")),
        ("kfmclient_dir", format!("konqueror|--select|{file}|"), format!("konqueror|--select|{folder}|")),
        ("thunar", format!("thunar|{file}|"), format!("thunar|{folder}|")),
        // This one cannot select.
        ("caja", format!("xdg-open|{root}|"), format!("xdg-open|{root}|")),
    ];
    for (entry, for_file, for_folder) in cases {
        let answer = format!("[ \"$*\" = 'query default inode/directory' ] && echo {entry}.desktop");
        write("xdg-mime", format!("#!/bin/sh\n{answer}\n"));
        for (path, expected) in [(&file, for_file), (&folder, for_folder)] {
            rig.desktop.show_in_folder(path).await.unwrap();
            assert_eq!(rig.opened().await, expected, "{entry}");
            fs::remove_file(root.join("told")).unwrap();
        }
    }

    // One that is gone does not keep the folder from opening.
    write("xdg-mime", "#!/bin/sh\necho thunar.desktop\n".to_owned());
    fs::remove_file(root.join("thunar")).unwrap();
    rig.desktop.show_in_folder(&file).await.unwrap();
    assert_eq!(rig.opened().await, format!("xdg-open|{root}|"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_program_that_we_wait_for_does_not_outlive_us() {
    let rig = Rig::new();
    let root = Utf8Path::from_path(rig.root.path()).unwrap().to_owned();
    let (number, path) = (root.join("number"), root.join("xdg-mime"));
    let script = format!("#!/bin/sh\necho $$ >'{number}.new'\nmv '{number}.new' '{number}'\nexec sleep 60\n");
    fs::write(&path, script).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    let desktop = rig.desktop.clone();
    let shown = root.join("xdg-open");
    let showing = tokio::spawn(async move { desktop.show_in_folder(&shown).await });
    let started = async {
        while !number.exists() {
            sleep(Duration::from_millis(10)).await;
        }
    };
    timeout(PATIENCE, started).await.expect("the program did not start");
    let process = Utf8Path::new("/proc").join(fs::read_to_string(&number).unwrap().trim());
    assert!(process.exists());
    // The end of the runtime does the same to its tasks.
    showing.abort();
    let ended = async {
        while process.exists() {
            sleep(Duration::from_millis(10)).await;
        }
    };
    timeout(PATIENCE, ended).await.expect("the program still runs");
}
