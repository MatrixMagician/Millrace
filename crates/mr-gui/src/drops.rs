//! Files, links and text that the user drops on a part of a window.

use gtk4::gio::File;
use gtk4::prelude::*;
use gtk4::{DropTarget, Widget, gdk, glib};

/// `on_drop` gets the path of each local file, and the address or the line of text of anything else.
pub fn accept_drops(widget: &impl IsA<Widget>, on_drop: impl Fn(Vec<String>) + 'static) {
    let target = DropTarget::new(glib::Type::INVALID, gdk::DragAction::COPY);
    target.set_types(&[gdk::FileList::static_type(), String::static_type()]);
    target.connect_drop(move |_, value, _, _| {
        let sources: Vec<String> = if let Ok(files) = value.get::<gdk::FileList>() {
            files.files().iter().filter_map(source).collect()
        } else {
            let text = value.get::<String>().unwrap_or_default();
            let lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
            lines
                .filter_map(|line| if is_file(line) { source(&File::for_uri(line)) } else { Some(line.into()) })
                .collect()
        };
        let has_sources = !sources.is_empty();
        if has_sources {
            on_drop(sources);
        }
        has_sources
    });
    widget.add_controller(target);
}

fn is_file(text: &str) -> bool {
    text.get(..5).is_some_and(|scheme| scheme.eq_ignore_ascii_case("file:"))
}

fn source(file: &File) -> Option<String> {
    match file.path() {
        Some(path) => path.into_os_string().into_string().ok(),
        None => Some(file.uri().into()),
    }
}
