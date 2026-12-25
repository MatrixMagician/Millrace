use std::process::Stdio;

use mr_config::Utf8Path;
use tokio::process::Command;
use url::Url;

use crate::desktop::Service;
use crate::{Desktop, DesktopError};

const FILE_MANAGER: Service = Service {
    name: "org.freedesktop.FileManager1",
    path: "/org/freedesktop/FileManager1",
    interface: "org.freedesktop.FileManager1",
};

impl Desktop {
    /// Shows the folder of a file or a folder in the file manager, with the item selected.
    ///
    /// Opens the folder without a selection if the item does not exist or the file manager cannot select it.
    /// Ported from `Utils::Gui::openFolderSelect`.
    pub async fn show_in_folder(&self, path: &Utf8Path) -> Result<(), DesktopError> {
        let exists = tokio::fs::try_exists(path).await.unwrap_or(false);
        if exists && (self.select(path).await || self.run_file_manager(path).await) {
            return Ok(());
        }
        self.start("xdg-open", &[path.parent().unwrap_or(path).as_str()])
    }

    /// Starts the usual file manager with the item, for a desktop where none answers on the bus.
    /// False if it is one that cannot select, or did not start. Ported from `invokeFileManager`.
    async fn run_file_manager(&self, path: &Utf8Path) -> bool {
        let entry = self.ask("xdg-mime", &["query", "default", "inode/directory"]).await;
        // These show what is in a folder they are given, so they get the one around it.
        let is_folder = tokio::fs::metadata(path).await.is_ok_and(|metadata| metadata.is_dir());
        let shown = if is_folder { path.parent().unwrap_or(path) } else { path }.as_str();
        let started = match entry.trim() {
            "dolphin.desktop" | "org.kde.dolphin.desktop" => self.start("dolphin", &["--select", path.as_str()]),
            "nautilus.desktop" | "org.gnome.Nautilus.desktop" | "nautilus-folder-handler.desktop" => {
                if draws_desktop(&self.ask("nautilus", &["--version"]).await) {
                    self.start("nautilus", &["--no-desktop", shown])
                } else {
                    self.start("nautilus", &[shown])
                }
            }
            "nemo.desktop" => self.start("nemo", &["--no-desktop", shown]),
            "konqueror.desktop" | "kfmclient_dir.desktop" => self.start("konqueror", &["--select", path.as_str()]),
            "thunar.desktop" => self.start("thunar", &[path.as_str()]),
            _ => return false,
        };
        started.is_ok()
    }

    /// What a program prints. Empty if it does not run. It ends with us, should it still run then.
    async fn ask(&self, program: &str, arguments: &[&str]) -> String {
        let mut command = Command::new(self.program(program));
        command.args(arguments).stdin(Stdio::null()).kill_on_drop(true);
        let output = command.output().await;
        output.map(|output| String::from_utf8_lossy(&output.stdout).into_owned()).unwrap_or_default()
    }

    /// False if the file manager did not do it.
    async fn select(&self, path: &Utf8Path) -> bool {
        let (Ok(url), Ok(bus)) = (Url::from_file_path(path), self.session().await) else { return false };
        let startup_id = "";
        FILE_MANAGER.call(bus, "ShowItems", &(vec![url.as_str()], startup_id)).await.is_ok()
    }

    /// Does not wait for the program, which may run for as long as the folder is open.
    fn start(&self, program: &str, arguments: &[&str]) -> Result<(), DesktopError> {
        let program = self.program(program);
        let mut command = Command::new(&program);
        // In its own group, so that Ctrl+C in a terminal does not end the file manager.
        command.args(arguments).stdin(Stdio::null()).process_group(0);
        command.spawn().map(drop).map_err(|error| DesktopError::Opener(program, error))
    }
}

/// Whether this Nautilus may also draw the desktop, which versions after 3.28.0 no longer do.
/// Unlike upstream, this reads versions with two numbers too, such as 43.2.
fn draws_desktop(version: &str) -> bool {
    let digits: String = version.chars().filter(|c| c.is_ascii_digit() || *c == '.').collect();
    let numbers: Vec<u32> = digits.split('.').map_while(|part| part.parse().ok()).collect();
    numbers <= vec![3, 28, 0]
}

#[cfg(test)]
mod tests {
    use super::draws_desktop;

    #[test]
    fn only_an_old_nautilus_draws_the_desktop() {
        for (version, expected) in [
            ("GNOME nautilus 3.26.4\n", true),
            ("GNOME nautilus 3.28.0\n", true),
            ("GNOME nautilus 3.28.1\n", false),
            ("GNOME nautilus 43.2\n", false),
            ("", true),
        ] {
            assert_eq!(draws_desktop(version), expected, "{version}");
        }
    }
}
