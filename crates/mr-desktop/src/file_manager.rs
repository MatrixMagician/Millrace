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
    pub async fn show_in_folder(&self, path: &Utf8Path) -> Result<(), DesktopError> {
        let exists = tokio::fs::try_exists(path).await.unwrap_or(false);
        if exists && self.select(path).await {
            return Ok(());
        }
        self.open(path.parent().unwrap_or(path))
    }

    /// False if the file manager did not do it.
    async fn select(&self, path: &Utf8Path) -> bool {
        let (Ok(url), Ok(bus)) = (Url::from_file_path(path), self.session().await) else { return false };
        let startup_id = "";
        FILE_MANAGER.call(bus, "ShowItems", &(vec![url.as_str()], startup_id)).await.is_ok()
    }

    /// Does not wait for the program, which may run for as long as the folder is open.
    fn open(&self, folder: &Utf8Path) -> Result<(), DesktopError> {
        let mut command = Command::new(self.opener());
        // In its own group, so that Ctrl+C in a terminal does not end the file manager.
        command.arg(folder).stdin(Stdio::null()).process_group(0);
        command.spawn().map(drop).map_err(|error| DesktopError::Opener(self.opener().clone(), error))
    }
}
