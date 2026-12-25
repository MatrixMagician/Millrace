//! Stripes and the colors of torrents in tables. Ported from upstream's `transferlistmodel.cpp` and `uithemecommon.h`.

use std::fmt::Write;
use std::sync::Arc;

use gtk4::prelude::*;
use gtk4::{ColumnView, ListItem, Widget};
use mr_config::SettingsStore;
use mr_core::TorrentState;

/// The states with their colors on a light and on a dark background.
const COLORS: [(&[TorrentState], &str, &str); 8] = {
    use TorrentState as S;
    [
        (
            &[
                S::Downloading,
                S::ForcedDownloading,
                S::DownloadingMetadata,
                S::ForcedDownloadingMetadata,
                S::CheckingDownloading,
                S::CheckingUploading,
                S::CheckingResumeData,
                S::Moving,
            ],
            "#1a7f37",
            "#3fb950",
        ),
        (&[S::StalledDownloading], "#2da44e", "#238636"),
        (&[S::Uploading, S::ForcedUploading], "#0969da", "#58a6ff"),
        (&[S::StalledUploading], "#0969da", "#1f6feb"),
        (&[S::QueuedDownloading, S::QueuedUploading], "#7d4e00", "#845306"),
        (&[S::StoppedDownloading], "#57606a", "#8b949e"),
        (&[S::StoppedUploading], "#8250df", "#a371f7"),
        (&[S::MissingFiles, S::Error], "#cf222e", "#f85149"),
    ]
};

/// The class of a cell. Themes have classes such as `error` already.
pub fn state_class(state: TorrentState) -> String {
    format!("state-{}", state.as_str())
}

/// The rules for the classes that this module sets.
pub fn style() -> String {
    let mut style = "columnview.striped row.odd:not(:selected):not(:hover) { background: alpha(currentColor, 0.05); } \
        columnview progressbar.inactive > trough > progress { opacity: 0.5; } "
        .to_owned();
    for (states, light, dark) in COLORS {
        for (table, color) in [("columnview", light), ("columnview.dark", dark)] {
            for class in states.iter().map(|state| state_class(*state)) {
                // Writing to a string cannot fail.
                let _ = write!(
                    style,
                    "{table}.state-colors row:not(:selected) label.{class} {{ color: {color}; }} \
                    {table}.bar-colors progressbar.{class} > trough > progress {{ background: {color}; border-color: {color}; }} "
                );
            }
        }
    }
    style
}

/// Every state that has a color.
pub fn states() -> impl Iterator<Item = TorrentState> {
    COLORS.iter().flat_map(|(states, ..)| *states).copied()
}

/// The texts of torrents with this class.
pub fn text_of(class: &str) -> String {
    format!("columnview.state-colors row:not(:selected) label.{class}")
}

/// The filled part of their progress bars.
pub fn bar_of(class: &str) -> String {
    format!("columnview.bar-colors progressbar.{class} > trough > progress")
}

pub fn set_class(widget: &impl IsA<Widget>, class: &str, is_set: bool) {
    if is_set {
        widget.add_css_class(class);
    } else {
        widget.remove_css_class(class);
    }
}

/// Keeps the class `dark` on a widget with light text. The theme is only known once the widget shows.
pub fn follow_darkness(widget: &impl IsA<Widget>) {
    widget.connect_map(|widget| {
        let text = widget.color();
        set_class(widget, "dark", text.red() + text.green() + text.blue() >= 1.5);
    });
}

/// Marks every second row. The rows on the screen are used again for others while the user scrolls, so their place
/// among the widgets does not tell. Has to run once the cell has its child.
pub fn stripe(item: &ListItem) {
    let mark = |item: &ListItem| {
        // GTK sets a cell up before anything owns it. Asking for the parent then would destroy the cell.
        let child = item.child().filter(WidgetExt::is_mapped);
        let row = child.and_then(|child| child.parent()?.parent());
        let is_odd = item.position() % 2 == 1;
        // Every cell of the row comes here, and only the first one has something to do.
        row.filter(|row| row.has_css_class("odd") != is_odd).inspect(|row| set_class(row, "odd", is_odd));
    };
    item.connect_position_notify(mark);
    let weak = item.downgrade();
    item.child().inspect(|child| {
        child.connect_map(move |_| {
            weak.upgrade().as_ref().inspect(|item| mark(item));
        });
    });
}

/// Follows the setting for stripes.
pub fn configure_stripes(table: &ColumnView, settings: &Arc<SettingsStore>) {
    set_class(table, "striped", settings.get("Preferences/General/AlternatingRowColors", true));
}

#[cfg(test)]
mod tests {
    use super::{COLORS, style};

    #[test]
    fn every_state_has_one_color() {
        let mut states: Vec<_> = COLORS.iter().flat_map(|(states, ..)| *states).map(|state| state.as_str()).collect();
        states.sort_unstable();
        states.dedup();
        assert_eq!(states.len(), 18);
        assert_eq!(style().matches(" label.state-").count(), 36);
    }
}
