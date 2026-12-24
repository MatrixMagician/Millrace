//! What the system tells about folders.

use std::collections::HashMap;
use std::io::{self, PipeWriter};
use std::os::fd::AsFd;
use std::sync::Arc;
use std::thread;

use mr_config::{Utf8Path, Utf8PathBuf};
use nix::errno::Errno;
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use nix::sys::inotify::{AddWatchFlags, InitFlags, Inotify, InotifyEvent, WatchDescriptor};
use nix::sys::statfs::statfs;
use tokio::sync::mpsc;

/// What happened to a folder.
#[derive(Debug, PartialEq, Eq)]
pub enum Change {
    Content(Utf8PathBuf),
    /// The folder is gone, and nothing more will come from it.
    Lost(Utf8PathBuf),
}

/// Tells when the content of folders changes.
pub struct Notifier {
    queue: Arc<Inotify>,
    events: mpsc::UnboundedReceiver<Vec<InotifyEvent>>,
    folders: HashMap<WatchDescriptor, Utf8PathBuf>,
    /// The reader ends when this closes.
    _stop: PipeWriter,
}

impl Notifier {
    pub fn new() -> io::Result<Self> {
        let queue = Arc::new(Inotify::init(InitFlags::IN_CLOEXEC | InitFlags::IN_NONBLOCK)?);
        let (stopped, stop) = io::pipe()?;
        let (sender, events) = mpsc::unbounded_channel();
        let reader = Arc::clone(&queue);
        // Tokio's safe way to wait for a foreign descriptor is deprecated as unsound.
        thread::Builder::new().name("watched-folders".to_owned()).spawn(move || {
            loop {
                let mut waiting =
                    [PollFd::new(reader.as_fd(), PollFlags::POLLIN), PollFd::new(stopped.as_fd(), PollFlags::POLLIN)];
                match poll(&mut waiting, PollTimeout::NONE) {
                    Err(Errno::EINTR) => continue,
                    Err(_) => return,
                    Ok(_) if waiting[1].any().unwrap_or(true) => return,
                    Ok(_) => {}
                }
                let events = match reader.read_events() {
                    Ok(events) => events,
                    Err(Errno::EAGAIN | Errno::EINTR) => continue,
                    Err(_) => return,
                };
                if sender.send(events).is_err() {
                    return;
                }
            }
        })?;
        Ok(Self { queue, events, folders: HashMap::new(), _stop: stop })
    }

    pub fn add(&mut self, folder: &Utf8Path) -> io::Result<()> {
        // The events that `QFileSystemWatcher` asks for, and a move of the folder itself.
        let events = AddWatchFlags::IN_ATTRIB
            | AddWatchFlags::IN_MOVE
            | AddWatchFlags::IN_CREATE
            | AddWatchFlags::IN_DELETE
            | AddWatchFlags::IN_DELETE_SELF
            | AddWatchFlags::IN_MOVE_SELF;
        let watch = self.queue.add_watch(folder.as_std_path(), events | AddWatchFlags::IN_ONLYDIR)?;
        // Two paths of one folder share a watch. The caller has to poll the second one.
        if self.folders.get(&watch).is_some_and(|known| known != folder) {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        self.folders.insert(watch, folder.to_owned());
        Ok(())
    }

    pub fn remove(&mut self, folder: &Utf8Path) {
        let watch = self.folders.iter().find(|(_, known)| *known == folder).map(|(watch, _)| *watch);
        if let Some(watch) = watch {
            self.folders.remove(&watch);
            // The folder may be gone, and its watch with it.
            let _ = self.queue.rm_watch(watch);
        }
    }

    /// Waits for the next changes. A folder may appear more than once. `None` if no more will come.
    pub async fn changes(&mut self) -> Option<Vec<Change>> {
        let mut changes = Vec::new();
        for event in self.events.recv().await? {
            if event.mask.contains(AddWatchFlags::IN_Q_OVERFLOW) {
                // Anything may have happened.
                changes.extend(self.folders.values().cloned().map(Change::Content));
            } else if event.mask.intersects(AddWatchFlags::IN_IGNORED | AddWatchFlags::IN_MOVE_SELF) {
                if let Some(folder) = self.folders.remove(&event.wd) {
                    // After a move the watch would follow the folder to its new place.
                    let _ = self.queue.rm_watch(event.wd);
                    changes.push(Change::Lost(folder));
                }
            } else if let Some(folder) = self.folders.get(&event.wd) {
                changes.push(Change::Content(folder.clone()));
            }
        }
        Some(changes)
    }
}

/// Whether changes by others may go unnoticed. Ported from `Utils::Fs::isNetworkFileSystem`, whose
/// numbers come from `stat.c` of the GNU coreutils.
pub fn is_network_file_system(path: &Utf8Path) -> bool {
    const KINDS: [u32; 28] = [
        0x0000_517B, // SMB
        0x0000_564C, // NCP
        0x0000_6969, // NFS
        0x00C3_6400, // CEPH
        0x0116_1970, // GFS
        0x0131_11A8, // IBRIX
        0x0BD0_0BD0, // LUSTRE
        0x1983_0326, // FHGFS
        0x4750_4653, // GPFS
        0x5049_5045, // PIPEFS
        0x5346_414F, // AFS
        0x6163_6673, // ACFS
        0x6175_6673, // AUFS
        0x6573_5543, // FUSECTL
        0x6573_5546, // FUSEBLK
        0x6B41_4653, // KAFS
        0x6E66_7364, // NFSD
        0x7375_7245, // CODA
        0x7461_636F, // OCFS2
        0x786F_4256, // VBOXSF
        0x794C_7630, // OVERLAYFS
        0x7C7C_6673, // PRL_FS
        0xA501_FCF5, // VXFS
        0xAAD7_AAEA, // OVERLAYFS
        0xBACB_ACBC, // VMHGFS
        0xBEEF_DEAD, // SNFS
        0xFE53_4D42, // SMB2
        0xFF53_4D42, // CIFS
    ];
    let kind = statfs(path.join(".").as_std_path()).map(|status| status.filesystem_type().0 as u32);
    kind.is_ok_and(|kind| KINDS.contains(&kind))
}
