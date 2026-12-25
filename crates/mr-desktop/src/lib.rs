//! What the program asks of the desktop over D-Bus. Ported from upstream's `src/gui/notifications`,
//! `src/gui/powermanagement`, `src/gui/desktopintegration.cpp` and the parts of `src/base/utils/os.cpp` and
//! `src/gui/utils.cpp` that use D-Bus.
//!
//! Everything here needs a tokio runtime.

mod desktop;
mod file_manager;
mod inhibitor;
mod notifier;
mod power;
mod tray;

pub use desktop::{Desktop, DesktopError};
pub use inhibitor::SleepInhibitor;
pub use notifier::Notifier;
pub use power::PowerAction;
pub use tray::{Picture, TrayEntry, TrayEvent, TrayIcon, TrayLook};

/// The name that the desktop shows to the user.
const NAME: &str = "Millrace";
/// The name of the desktop entry and of the icon.
pub const ID: &str = "org.millrace.Millrace";
