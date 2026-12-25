use std::sync::Arc;

use mr_core::{Log, LogKind};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use zbus::{Connection, OwnedFd};

use crate::desktop::{Service, text};
use crate::power::LOGIND;
use crate::{Desktop, NAME};

const GNOME: Service = Service {
    name: "org.gnome.SessionManager",
    path: "/org/gnome/SessionManager",
    interface: "org.gnome.SessionManager",
};
const FREEDESKTOP: Service = Service {
    name: "org.freedesktop.PowerManagement",
    path: "/org/freedesktop/PowerManagement/Inhibit",
    interface: "org.freedesktop.PowerManagement.Inhibit",
};
const REASON: &str = "Active torrents are currently present";

/// Keeps the computer awake while the program is busy. Dropping it lets the computer sleep again.
pub struct SleepInhibitor {
    is_busy: watch::Sender<bool>,
    worker: JoinHandle<()>,
}

impl SleepInhibitor {
    /// Looks for a service that can do it. The log tells which one it is, and what fails later.
    pub fn new(desktop: &Desktop, log: Arc<Log>) -> Self {
        let (is_busy, wanted) = watch::channel(false);
        let desktop = desktop.clone();
        let worker = tokio::spawn(async move {
            let Some((backend, bus)) = Backend::find(&desktop).await else {
                let text = "Power management error. Did not find a suitable D-Bus interface.";
                return log.add(LogKind::Warning, text);
            };
            let interface = backend.service().interface;
            let text = format!("Power management found suitable D-Bus interface. Interface: {interface}");
            log.add(LogKind::Normal, text);
            follow(backend, &bus, wanted, &log).await;
        });
        Self { is_busy, worker }
    }

    /// Returns at once. The last value counts if the service is slow.
    pub fn set_busy(&self, is_busy: bool) {
        self.is_busy.send_replace(is_busy);
    }

    /// Lets the computer sleep again, and waits until the service knows. A service that hangs takes up to 25 seconds
    /// per call. The inhibition also ends with the program.
    pub async fn stop(self) {
        drop(self.is_busy);
        let _ = self.worker.await;
    }
}

#[derive(Clone, Copy)]
enum Backend {
    Gnome,
    Logind,
    Freedesktop,
}

/// What ends the inhibition.
enum Hold {
    Cookie(u32),
    /// Closing it is enough.
    Descriptor(OwnedFd),
}

impl Backend {
    /// The first service that is there, in upstream's order.
    async fn find(desktop: &Desktop) -> Option<(Self, Connection)> {
        for backend in [Self::Gnome, Self::Logind, Self::Freedesktop] {
            let bus = match backend {
                Self::Logind => desktop.system().await,
                Self::Gnome | Self::Freedesktop => desktop.session().await,
            };
            if let Ok(bus) = bus
                && backend.service().is_available(bus).await
            {
                return Some((backend, bus.clone()));
            }
        }
        None
    }

    fn service(self) -> &'static Service {
        match self {
            Self::Gnome => &GNOME,
            Self::Logind => &LOGIND,
            Self::Freedesktop => &FREEDESKTOP,
        }
    }

    async fn inhibit(self, bus: &Connection) -> zbus::Result<Hold> {
        let service = self.service();
        let reply = match self {
            Self::Gnome => {
                let (no_window, suspending) = (0_u32, 4_u32);
                service.call(bus, "Inhibit", &(NAME, no_window, REASON, suspending)).await?
            }
            Self::Logind => {
                let reply = service.call(bus, "Inhibit", &("sleep", NAME, REASON, "block")).await?;
                return reply.body().deserialize().map(Hold::Descriptor);
            }
            Self::Freedesktop => service.call(bus, "Inhibit", &(NAME, REASON)).await?,
        };
        reply.body().deserialize().map(Hold::Cookie)
    }

    async fn release(self, bus: &Connection, hold: Hold) -> zbus::Result<()> {
        let cookie = match hold {
            Hold::Cookie(cookie) => cookie,
            Hold::Descriptor(descriptor) => {
                drop(descriptor);
                return Ok(());
            }
        };
        let method = if matches!(self, Self::Gnome) { "Uninhibit" } else { "UnInhibit" };
        self.service().call(bus, method, &(cookie,)).await.map(drop)
    }
}

/// Runs until the inhibitor is gone. As in upstream, it gives up after an error.
async fn follow(backend: Backend, bus: &Connection, mut wanted: watch::Receiver<bool>, log: &Log) {
    let mut held = None;
    loop {
        let is_gone = wanted.has_changed().is_err();
        let is_busy = *wanted.borrow_and_update() && !is_gone;
        let (action, outcome) = match held.take() {
            None if is_busy => ("RequestBusy", backend.inhibit(bus).await.map(Some)),
            Some(hold) if !is_busy => ("RequestIdle", backend.release(bus, hold).await.map(|()| None)),
            unchanged => {
                if is_gone {
                    return;
                }
                held = unchanged;
                // An error means that the inhibitor is gone, which the next round sees.
                let _ = wanted.changed().await;
                continue;
            }
        };
        match outcome {
            Ok(now) => held = now,
            Err(error) => {
                let text = format!("Power management error. Action: {action}. Error: {}", text(&error));
                return log.add(LogKind::Warning, text);
            }
        }
    }
}
