//! Lets this program crash in several ways. It has no harness, because a crash runs it again with other arguments.

use std::io::{Read, stdin};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::os::unix::process::ExitStatusExt;
use std::process::{Command, ExitCode, Output, Stdio, abort, exit, id};
use std::sync::Barrier;
use std::time::Duration;
use std::{env, thread};

use mr_engine::report_crashes;

const SIGABRT: i32 = 6;

fn main() -> ExitCode {
    let arguments: Vec<_> = env::args().skip(1).collect();
    match arguments.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["--report", signal, addresses] => println!("reported {signal} {addresses}"),
        ["abort"] => watched("--report", || abort()),
        ["overflow"] => watched("--report", || drop(thread::spawn(|| overflow(0)).join())),
        ["together"] => watched("--report", abort_together),
        ["display", name] => watched("--wait", || crash_with_display(name, || abort())),
        ["display-thread", name] => watched("--wait", || {
            crash_with_display(name, || {
                thread::spawn(|| abort());
            });
        }),
        // As the dialog does, which stays until the user closes it.
        ["--wait", ..] => drop(stdin().read_to_end(&mut Vec::new())),
        ["unreported"] => watched("--unknown", || abort()),
        ["--unknown", ..] => return ExitCode::FAILURE,
        // Arguments for a harness change nothing.
        _ => {
            an_abort_is_reported();
            an_overflow_tells_why();
            threads_report_once();
            addresses_show_without_a_reporter();
            a_crash_lets_go_of_the_display();
            println!("test result: ok. 5 passed");
        }
    }
    ExitCode::SUCCESS
}

fn watched(option: &str, crash: impl Fn()) {
    report_crashes("heading ", option);
    crash();
}

#[allow(unconditional_recursion)]
fn overflow(depth: u64) -> u64 {
    std::hint::black_box([depth; 64]);
    overflow(depth + 1) + 1
}

fn abort_together() {
    let barrier = Barrier::new(8);
    thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                barrier.wait();
                abort()
            });
        }
    });
}

/// Holds a connection to the display as Xlib does, which ends the program once the connection is gone.
fn crash_with_display(name: &str, crash: impl Fn()) {
    let address = SocketAddr::from_abstract_name(name).expect("a short name");
    let mut display = UnixStream::connect_addr(&address).expect("the display listens");
    crash();
    let _ = display.read(&mut [0]);
    exit(1);
}

/// The output and the errors of a crash, which has to end with SIGABRT.
fn crash(way: &str) -> (String, String) {
    let program = env::current_exe().expect("this program has a path");
    let Output { status, stdout, stderr } = Command::new(program).arg(way).output().expect("it starts");
    let (output, errors) = (String::from_utf8_lossy(&stdout), String::from_utf8_lossy(&stderr));
    assert_eq!(status.signal(), Some(SIGABRT), "{way}: {status}\n{output}\n{errors}");
    (output.into_owned(), errors.into_owned())
}

fn an_abort_is_reported() {
    let (output, errors) = crash("abort");
    assert_eq!(errors, "heading SIGABRT");
    let addresses = output.strip_prefix("reported SIGABRT ").expect("a report").trim_end();
    assert!(addresses.split(',').count() > 5, "{output}");
    assert!(addresses.split(',').all(|address| address.starts_with("0x") && address.len() == 18), "{output}");
}

fn an_overflow_tells_why() {
    let (output, errors) = crash("overflow");
    assert!(errors.contains("has overflowed its stack"), "{errors}");
    assert!(errors.ends_with("heading SIGABRT"), "{errors}");
    assert!(output.starts_with("reported SIGABRT 0x"), "{output}");
}

fn threads_report_once() {
    for _ in 0..20 {
        let (output, errors) = crash("together");
        assert_eq!((output.matches("reported").count(), errors.as_str()), (1, "heading SIGABRT"));
    }
}

fn addresses_show_without_a_reporter() {
    let (output, errors) = crash("unreported");
    assert_eq!(output, "");
    assert!(errors.starts_with("heading SIGABRT\n```\n0x") && errors.ends_with("\n```\n\n"), "{errors}");
}

/// GTK may have kept the server to itself, and then the dialog could not open.
fn a_crash_lets_go_of_the_display() {
    for way in ["display", "display-thread"] {
        let name = format!("/tmp/.X11-unix/X-millrace-{}-{way}", id());
        let server = UnixListener::bind_addr(&SocketAddr::from_abstract_name(&name).expect("a short name"));
        let server = server.expect("the name is free");
        let mut command = Command::new(env::current_exe().expect("this program has a path"));
        command.args([way, &name]).stdin(Stdio::piped()).stderr(Stdio::null());
        let mut program = command.spawn().expect("it starts");
        let (mut connection, _) = server.accept().expect("it connects");
        connection.set_read_timeout(Some(Duration::from_secs(30))).expect("a timeout");
        // The report still waits for its user here.
        assert_eq!(connection.read(&mut [0]).expect("the connection ends before the report"), 0, "{way}");
        assert!(program.try_wait().expect("a status").is_none(), "{way}: the program did not wait");
        drop(program.stdin.take());
        assert_eq!(program.wait().expect("a status").signal(), Some(SIGABRT), "{way}");
    }
}
