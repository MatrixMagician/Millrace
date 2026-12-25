//! Calls a function that is not there. It has no harness, because a crash runs it again with other arguments.

use std::env;
use std::process::Command;

use mr_lt_sys::ffi::report_crashes;

/// Nothing is ever mapped this low.
const NOWHERE: usize = 0x1000;

fn main() {
    let arguments: Vec<_> = env::args().skip(1).collect();
    match arguments.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["--report", signal, addresses] => println!("{signal} {addresses}"),
        ["crash"] => {
            report_crashes("", "--report");
            call_nowhere();
        }
        // Arguments for a harness change nothing.
        _ => {
            a_call_to_nowhere_shows_its_caller();
            println!("test result: ok. 1 passed");
        }
    }
}

#[inline(never)]
fn call_nowhere() {
    // SAFETY: none, because this has to crash.
    let function = unsafe { std::mem::transmute::<usize, extern "C" fn()>(std::hint::black_box(NOWHERE)) };
    function();
    // Keeps the call from being the last thing here, which would leave no trace of this function.
    std::hint::black_box(());
}

fn a_call_to_nowhere_shows_its_caller() {
    let output = Command::new(env::current_exe().expect("this program has a path")).arg("crash").output();
    let output = String::from_utf8(output.expect("it starts").stdout).expect("text");
    let addresses = output.strip_prefix("SIGSEGV ").expect("a report").trim_end();
    let (_, callers) = addresses.split_once("0x0000000000001000,").expect("the place of the crash");
    assert!(callers.split(',').count() > 5, "{output}");
}
