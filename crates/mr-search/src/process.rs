//! The Python processes, with the behaviour of `QProcess` that upstream relies on.

use std::io;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use mr_engine::close_descriptors_on_exec;
use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};
use tokio::select;
use tokio::time::{Instant, sleep_until};

/// How long to wait for the end of the output after the process has ended. Something that a plugin
/// left running may keep it open.
const LINGER: Duration = Duration::from_millis(200);

/// A process and those that it starts. They end when this is dropped.
pub struct Process {
    child: Child,
    /// `None` once the process has ended, because its number may then belong to another.
    group: Option<Pid>,
}

pub struct Ended {
    pub status: ExitStatus,
    /// What the process wrote to its standard error, without spaces around it.
    pub errors: String,
    pub was_stopped: bool,
}

impl Process {
    /// nova2.py starts one process per plugin. They share a group, so that all of them can be stopped.
    pub fn start(command: &mut Command) -> io::Result<Self> {
        close_descriptors_on_exec();
        command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let child = command.process_group(0).kill_on_drop(true).spawn()?;
        let group = child.id().and_then(|id| i32::try_from(id).ok()).map(Pid::from_raw);
        Ok(Self { child, group })
    }

    fn signal(&self, signal: Signal) {
        if let Some(group) = self.group {
            // It may have ended already.
            let _ = killpg(group, signal);
        }
    }

    /// Waits for the end of the process and asks it to end when `stop` is done.
    pub async fn run(mut self, stop: impl Future<Output = ()>, mut on_output: impl FnMut(&[u8])) -> io::Result<Ended> {
        let no_pipe = || io::Error::other("the output is not piped");
        let mut stdout = self.child.stdout.take().ok_or_else(no_pipe)?;
        let mut stderr = self.child.stderr.take().ok_or_else(no_pipe)?;
        let (mut output, mut error) = ([0; 8192], [0; 1024]);
        let (mut has_output, mut has_errors, mut was_stopped) = (true, true, false);
        let mut errors = Vec::new();
        let mut ended: Option<(ExitStatus, Instant)> = None;
        tokio::pin!(stop);
        loop {
            let give_up = match ended {
                Some((status, give_up)) => {
                    if !has_output && !has_errors || Instant::now() >= give_up {
                        let errors = String::from_utf8_lossy(&errors).trim().to_owned();
                        return Ok(Ended { status, errors, was_stopped });
                    }
                    give_up
                }
                None => Instant::now(),
            };
            select! {
                read = stdout.read(&mut output), if has_output => match read {
                    Ok(length @ 1..) => on_output(&output[..length]),
                    _ => has_output = false,
                },
                read = stderr.read(&mut error), if has_errors => match read {
                    Ok(length @ 1..) => errors.extend_from_slice(&error[..length]),
                    _ => has_errors = false,
                },
                () = &mut stop, if ended.is_none() && !was_stopped => {
                    was_stopped = true;
                    // Python complains when it is stopped, which is no error of the plugin.
                    has_errors = false;
                    self.signal(Signal::SIGTERM);
                }
                status = self.child.wait(), if ended.is_none() => {
                    self.group = None;
                    ended = Some((status?, Instant::now() + LINGER));
                }
                () = sleep_until(give_up), if ended.is_some() => {}
            }
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.signal(Signal::SIGKILL);
    }
}

#[cfg(test)]
mod tests {
    use std::future::{pending, ready};
    use std::time::{Duration, Instant};

    use tokio::process::Command;
    use tokio::time::sleep;

    use super::Process;

    fn shell(script: &str) -> Process {
        Process::start(Command::new("sh").args(["-c", script])).unwrap()
    }

    #[tokio::test]
    async fn all_output_arrives() {
        let mut output = Vec::new();
        let process = shell("echo ' problem ' >&2; seq 100000; exit 3");
        let ended = process.run(pending(), |part| output.extend_from_slice(part)).await.unwrap();
        assert_eq!((ended.status.code(), ended.errors.as_str(), ended.was_stopped), (Some(3), "problem", false));
        assert!(output.ends_with(b"\n100000\n"));
    }

    #[tokio::test]
    async fn what_stays_behind_does_not_hold_up_the_end() {
        let start = Instant::now();
        shell("sleep 20 & echo done").run(pending(), |_| ()).await.unwrap();
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn the_whole_group_ends() {
        let directory = tempfile::tempdir().unwrap();
        let mark = directory.path().join("mark");
        let script = format!("(sleep 1; touch {}) & wait", mark.display());
        let ended = shell(&script).run(ready(()), |_| ()).await.unwrap();
        assert!(ended.was_stopped && ended.status.code().is_none());
        drop(shell(&script));
        sleep(Duration::from_millis(1500)).await;
        assert!(!mark.exists());
    }
}
