use crate::desktop::Service;
use crate::{Desktop, DesktopError};

pub const LOGIND: Service = Service {
    name: "org.freedesktop.login1",
    path: "/org/freedesktop/login1",
    interface: "org.freedesktop.login1.Manager",
};

/// What to do with the computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerAction {
    ShutDown,
    Reboot,
    Suspend,
    Hibernate,
}

impl Desktop {
    /// Asks logind for the action. If the user may not do this, it fails and nobody is asked for a password.
    ///
    /// Stop the `SleepInhibitor` first, since it blocks sleep.
    pub async fn run(&self, action: PowerAction) -> Result<(), DesktopError> {
        let method = match action {
            PowerAction::ShutDown => "PowerOff",
            PowerAction::Reboot => "Reboot",
            PowerAction::Suspend => "Suspend",
            PowerAction::Hibernate => "Hibernate",
        };
        let is_interactive = false;
        LOGIND.call(self.system().await?, method, &(is_interactive,)).await?;
        Ok(())
    }
}
