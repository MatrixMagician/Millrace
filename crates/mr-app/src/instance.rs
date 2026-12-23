//! One running program per profile. A lock on `lockfile` decides who runs, and `ipc-socket` passes
//! torrents to that program.

use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use mr_config::Utf8Path;
use nix::fcntl::{Flock, FlockArg};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixListener;

use crate::options::AddRequest;

pub const LOCK_FILE: &str = "lockfile";
const TIMEOUT: Duration = Duration::from_secs(5);
const MAX_MESSAGE: u32 = 65_535;
const ACKNOWLEDGED: &[u8; 3] = b"ack";

/// Held for as long as the program runs. The kernel drops the lock when the process ends in any
/// way, so a lock file that an earlier run left behind never stands in the way.
pub struct Instance {
    lock: Flock<File>,
    directory: File,
}

pub enum Acquired {
    First(Instance),
    AnotherRuns,
}

/// Unix socket paths are limited to 107 bytes, and a profile can be deeper than that.
fn socket_path(directory: &File) -> PathBuf {
    format!("/proc/self/fd/{}/ipc-socket", directory.as_raw_fd()).into()
}

impl Instance {
    pub fn acquire(directory: &Utf8Path) -> io::Result<Acquired> {
        let file = OpenOptions::new().create(true).truncate(false).write(true).open(directory.join(LOCK_FILE))?;
        match Flock::lock(file, FlockArg::LockExclusiveNonblock) {
            Ok(lock) => Ok(Acquired::First(Self { lock, directory: File::open(directory)? })),
            Err((_, nix::Error::EWOULDBLOCK)) => Ok(Acquired::AnotherRuns),
            Err((_, error)) => Err(error.into()),
        }
    }

    /// Needs a tokio runtime. Also notes the process ID, which is final by now.
    pub fn listen(&mut self) -> io::Result<UnixListener> {
        self.lock.set_len(0)?;
        writeln!(self.lock, "{}", std::process::id())?;
        let path = socket_path(&self.directory);
        // Only the lock holder gets here, so a socket that exists is left over.
        match fs::remove_file(&path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let listener = UnixListener::bind(&path)?;
        fs::set_permissions(&path, Permissions::from_mode(0o600))?;
        Ok(listener)
    }
}

/// Reads one request from another instance. Must run to its end, or that instance gets no answer.
pub async fn receive(listener: &UnixListener) -> io::Result<AddRequest> {
    let (mut stream, _) = listener.accept().await?;
    let exchange = async {
        let length = stream.read_u32().await?;
        if length > MAX_MESSAGE {
            return Err(io::Error::other("the message is too long"));
        }
        let mut message = vec![0; length as usize];
        stream.read_exact(&mut message).await?;
        let request = serde_json::from_slice(&message)?;
        stream.write_all(ACKNOWLEDGED).await?;
        Ok(request)
    };
    // A client that stalls must not block the next one for long.
    tokio::time::timeout(TIMEOUT, exchange).await.map_err(io::Error::from)?
}

/// Hands a request to the running instance. Retries while that one is still starting.
pub fn send(directory: &Utf8Path, request: &AddRequest) -> io::Result<()> {
    let message = serde_json::to_vec(request)?;
    let length = u32::try_from(message.len()).ok().filter(|length| *length <= MAX_MESSAGE);
    let length = length.ok_or_else(|| io::Error::other("too many torrents for one call"))?;
    let directory = File::open(directory)?;
    let deadline = Instant::now() + TIMEOUT;
    let mut stream = loop {
        match UnixStream::connect(socket_path(&directory)) {
            Ok(stream) => break stream,
            Err(error) if Instant::now() > deadline => return Err(error),
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    };
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.write_all(&length.to_be_bytes())?;
    stream.write_all(&message)?;
    let mut answer = [0; 3];
    stream.read_exact(&mut answer)?;
    if answer == *ACKNOWLEDGED { Ok(()) } else { Err(io::Error::other("the running instance refused the request")) }
}
