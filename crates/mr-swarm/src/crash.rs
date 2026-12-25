use anyhow::{Result, bail};
use nix::sys::ptrace;
use nix::sys::signal::Signal;
use nix::sys::wait::{WaitStatus, waitpid};
use nix::unistd::Pid;

/// Gives the signal to the main thread of a child process, as if that thread had crashed.
///
/// `kill` gives it to the process, where any thread that lets signals in at that moment can take it first. A debugger
/// can choose the thread.
pub fn crash_main_thread(process: u32, signal: Signal) -> Result<()> {
    let thread = Pid::from_raw(process.try_into()?);
    ptrace::attach(thread)?;
    loop {
        match waitpid(thread, None)? {
            // This one comes from attaching, and the signal takes its place.
            WaitStatus::Stopped(_, Signal::SIGSTOP) => return Ok(ptrace::detach(thread, signal)?),
            WaitStatus::Stopped(_, other) => ptrace::cont(thread, other)?,
            status => bail!("the process is gone: {status:?}"),
        }
    }
}
