//! Tells of a crash. Ported from upstream's `stacktracedialog.cpp`. It runs in a process of its own, because the one that
//! crashed cannot safely show anything.

use std::fs;

use gtk4::prelude::*;
use gtk4::{Window, glib};

use crate::about_dialog::{html_page, versions};
use crate::dialogs::close_on_escape;
use crate::texts::{follow_direction, tr};

/// Returns once the user has closed the dialog.
pub fn show_crash(signal: &str, trace: &str) {
    follow_direction();
    let window = crash_window(signal, trace);
    let shown = glib::MainLoop::new(None, false);
    let closed = shown.clone();
    // The window is only destroyed once nobody holds it, and this function does.
    window.connect_close_request(move |_| {
        closed.quit();
        glib::Propagation::Proceed
    });
    window.present();
    shown.run();
}

pub fn crash_window(signal: &str, trace: &str) -> Window {
    let window =
        Window::builder().title(tr("StacktraceDialog", "Crash info")).default_width(640).default_height(480).build();
    let pane = html_page(&report(signal, trace), &window);
    window.set_child(Some(&pane.widget));
    close_on_escape(&window);
    // The pane answers clicks on its links.
    window.connect_destroy(move |_| {
        let _ = &pane;
    });
    window
}

fn report(signal: &str, trace: &str) -> String {
    const BUGS: &str = "https://github.com/MatrixMagician/Millrace/issues";
    let escape = |text: &str| glib::markup_escape_text(text).to_string();
    let versions =
        versions().map(|(name, version)| format!("{} version: {}<br/>", name.trim_end_matches(':'), escape(&version)));
    format!(
        "<h1>Millrace has crashed</h1>\
        <p>Please file a bug report at <a href=\"{BUGS}\">{BUGS}</a> and provide the following information:</p>\
        <p>Millrace version: {} ({}-bit)<br/>{}OS version: {}<br/><br/>Caught signal: {}</p>\
        <pre><code>```\n{}\n```</code></pre>",
        env!("CARGO_PKG_VERSION"),
        usize::BITS,
        versions.concat(),
        escape(&os_name()),
        escape(signal),
        escape(trace.trim_end())
    )
}

/// The distribution, the kernel and the processor. Ported from `osName` in `src/base/utils/misc.cpp`.
fn os_name() -> String {
    let read = |path| fs::read_to_string(path).unwrap_or_default();
    let release = read("/etc/os-release");
    let name = release.lines().find_map(|line| line.strip_prefix("PRETTY_NAME=")).unwrap_or("Linux");
    format!(
        "{} {} {}",
        name.trim_matches(['"', '\'']),
        read("/proc/sys/kernel/osrelease").trim(),
        std::env::consts::ARCH
    )
}
