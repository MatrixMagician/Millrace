//! Tests of the dialog that tells of a crash.

use mr_gui::crash_window;

use super::*;

const BUGS: &str = "https://github.com/MatrixMagician/Millrace/issues";

pub fn the_crash_dialog_shows_the_report() -> Outcome {
    let trace = " 0# std::vector<int>::at(unsigned long) at a.cpp:7\n 1# main & more at main.rs:1\n";
    let window = crash_window("SIGSEGV", trace);
    window.present();
    wait_for("the dialog", || dialog("Crash info"))?;
    let view = find::<TextView>(window.upcast_ref(), &|view| view.is_mapped()).ok_or("no text")?;
    let buffer = view.buffer();
    let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), false);
    let versions = mr_engine::versions();
    let release = std::fs::read_to_string("/etc/os-release")?;
    let system = release.lines().find_map(|line| line.strip_prefix("PRETTY_NAME=")).ok_or("no name")?;
    let gtk = format!("GTK version: {}.{}.{}", gtk4::major_version(), gtk4::minor_version(), gtk4::micro_version());
    let expected = [
        "Millrace has crashed\n",
        &format!("Please file a bug report at {BUGS} and provide the following information:"),
        &format!("Millrace version: {} (64-bit)\n", env!("CARGO_PKG_VERSION")),
        &gtk,
        &format!("libtorrent version: {}\n", versions.libtorrent),
        &format!("OpenSSL version: {}\n", versions.openssl),
        "Rust version: 1.",
        &format!("OS version: {} ", system.trim_matches('"')),
        "\n\nCaught signal: SIGSEGV\n",
        // As it is, with its brackets and lines.
        &format!("```\n{trace}```"),
    ];
    let mut rest = text.as_str();
    for part in expected {
        rest = rest.split_once(part).ok_or_else(|| format!("no {part:?} in its place in:\n{text}"))?.1;
    }
    assert_eq!(rest, "");
    assert!(!view.is_editable() && !text.contains("qBittorrent"), "{text}");

    // The address is a link.
    let index = text[..text.find(BUGS).ok_or("no address")?].chars().count();
    let place = view.iter_location(&buffer.iter_at_offset(i32::try_from(index)? + 3));
    let (x, y) = view.buffer_to_window_coords(gtk4::TextWindowType::Widget, place.x() + 1, place.y() + 5);
    let gestures = view.observe_controllers();
    let gestures = (0..gestures.n_items()).filter_map(|index| gestures.item(index)?.downcast::<GestureClick>().ok());
    for gesture in gestures.filter(|gesture| gesture.name().is_none()) {
        gesture.emit_by_name::<()>("released", &[&1, &f64::from(x), &f64::from(y)]);
    }
    wait_for_link(BUGS)?;

    window.activate_action("window.close", None)?;
    wait_for("the end of the dialog", || dialog("Crash info").is_none().then_some(()))?;
    Ok(())
}
