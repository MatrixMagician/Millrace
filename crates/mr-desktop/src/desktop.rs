use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use tokio::sync::OnceCell;
use zbus::connection::Builder;
use zbus::{Connection, DBusError, DynamicType, Message};

/// As long as Qt waits for a reply.
const PATIENCE: Duration = Duration::from_secs(25);

/// The way to the services of the desktop. It connects to a bus when it first needs it. Cheap to clone.
#[derive(Clone)]
pub struct Desktop(Arc<Shared>);

struct Shared {
    session: Bus,
    system: Bus,
    /// Where the programs of the desktop are. None to look them up as a shell does.
    programs: Option<PathBuf>,
}

#[derive(Default)]
struct Bus {
    /// None for the usual one.
    address: Option<String>,
    connection: OnceCell<Connection>,
}

#[derive(Debug, thiserror::Error)]
pub enum DesktopError {
    #[error("{}", text(.0))]
    Bus(#[from] zbus::Error),
    #[error("Could not run {}: {}", .0.display(), .1)]
    Opener(PathBuf, io::Error),
}

impl Default for Desktop {
    fn default() -> Self {
        Self::new()
    }
}

impl Desktop {
    pub fn new() -> Self {
        Self(Arc::new(Shared { session: Bus::default(), system: Bus::default(), programs: None }))
    }

    /// Uses the buses at these addresses, and the programs in this folder. For tests.
    pub fn at(session: &str, system: &str, programs: impl Into<PathBuf>) -> Self {
        let bus = |address: &str| Bus { address: Some(address.to_owned()), connection: OnceCell::new() };
        Self(Arc::new(Shared { session: bus(session), system: bus(system), programs: Some(programs.into()) }))
    }

    pub(crate) async fn session(&self) -> zbus::Result<&Connection> {
        self.0.session.connection(Builder::session).await
    }

    pub(crate) async fn system(&self) -> zbus::Result<&Connection> {
        self.0.system.connection(Builder::system).await
    }

    pub(crate) fn program(&self, name: &str) -> PathBuf {
        self.0.programs.as_ref().map_or_else(|| name.into(), |folder| folder.join(name))
    }
}

impl Bus {
    async fn connection(&self, usual: impl FnOnce() -> Builder<'static>) -> zbus::Result<&Connection> {
        let connect = || async {
            let builder = match &self.address {
                Some(address) => Builder::address(address.as_str()),
                None => usual(),
            };
            builder.method_timeout(PATIENCE).build().await
        };
        self.connection.get_or_try_init(connect).await
    }
}

/// An interface that a program offers on a bus.
pub struct Service {
    pub name: &'static str,
    pub path: &'static str,
    pub interface: &'static str,
}

impl Service {
    /// Calls a method and waits for the reply. The bus starts the program if it can.
    pub async fn call<B>(&self, bus: &Connection, method: &str, arguments: &B) -> zbus::Result<Message>
    where
        B: DynamicType + Serialize,
    {
        bus.call_method(Some(self.name), self.path, Some(self.interface), method, arguments).await
    }

    /// Whether the program runs, once the bus has started it if it can.
    pub async fn is_available(&self, bus: &Connection) -> bool {
        const BUS: Service =
            Service { name: "org.freedesktop.DBus", path: "/org/freedesktop/DBus", interface: "org.freedesktop.DBus" };
        let owner = BUS.call(bus, "NameHasOwner", &(self.name,)).await;
        if owner.and_then(|reply| reply.body().deserialize()).unwrap_or(false) {
            return true;
        }
        // This fails for a running program that the bus cannot start itself.
        let flags = 0_u32;
        BUS.call(bus, "StartServiceByName", &(self.name, flags)).await.is_ok()
    }
}

/// What the service said, without the name of the error.
pub fn text(error: &zbus::Error) -> String {
    let said = match error {
        zbus::Error::MethodError(_, said, _) => said.as_deref(),
        zbus::Error::FDO(error) => error.description(),
        _ => None,
    };
    said.map_or_else(|| error.to_string(), str::to_owned)
}
