//! Keeps the sizes of dialogs. They are JSON under keys of their own, because upstream stores Qt types.

use std::sync::Arc;

use gtk4::Window;
use gtk4::glib::Propagation;
use gtk4::prelude::*;
use mr_config::SettingsStore;
use serde_json::{Value, json};

/// Gives a dialog the size that it had when it was last closed.
pub fn keep_size(window: &Window, settings: &Arc<SettingsStore>, name: &str, default: (i32, i32)) {
    let key = format!("GUI/Layout/{name}");
    let (width, height) = read(&settings.get(&key, String::new())).unwrap_or(default);
    window.set_default_size(width, height);
    let settings = Arc::clone(settings);
    window.connect_close_request(move |window| {
        // GTK keeps it up to date while the window is open.
        let (width, height) = window.default_size();
        settings.set(&key, &json!({ "width": width, "height": height }).to_string());
        Propagation::Proceed
    });
}

fn read(text: &str) -> Option<(i32, i32)> {
    let size: Value = serde_json::from_str(text).ok()?;
    let side = |name: &str| i32::try_from(size[name].as_i64()?).ok().filter(|side| *side > 0);
    Some((side("width")?, side("height")?))
}

#[cfg(test)]
mod tests {
    use super::read;

    #[test]
    fn only_whole_sizes_count() {
        assert_eq!(read(r#"{"width":640,"height":480}"#), Some((640, 480)));
        for text in ["", "{}", r#"{"width":640}"#, r#"{"width":0,"height":480}"#, "@Size(1 2)"] {
            assert_eq!(read(text), None, "{text}");
        }
    }
}
