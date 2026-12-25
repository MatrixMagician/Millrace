//! Turns the colors of a theme into rules for GTK. Ported from `UIThemeManager::applyPalette` in upstream and from the
//! widgets there that ask for a color.

use std::fmt::Write;

use crate::row_style;
use crate::theme::{Mode, Theme};

/// Where a color goes: its name, the widgets and the properties.
type Rule = (&'static str, &'static str, &'static [&'static str]);

const VIEWS: &str = "columnview, listview, list, textview, textview > text, entry, spinbutton";
const DISABLED_VIEWS: &str = "columnview:disabled, listview:disabled, list:disabled, textview:disabled, \
    textview > text:disabled, entry:disabled, spinbutton:disabled";

/// GTK draws no raised edges and has no bright text, so some names of upstream have no rule here: `BrightText`,
/// `Light`, `Midlight`, `Mid`, `Dark` and `Shadow`, and those for disabled bright and selected text.
const PALETTE: [Rule; 18] = [
    ("Window", "window, popover > contents, headerbar", &["background-color"]),
    ("WindowText", "window, popover > contents, headerbar", &["color"]),
    ("Base", VIEWS, &["background-color"]),
    ("AlternateBase", "columnview.striped row.odd:not(:selected):not(:hover)", &["background-color"]),
    ("Text", VIEWS, &["color"]),
    ("ToolTipBase", "tooltip", &["background-color"]),
    ("ToolTipText", "tooltip", &["color"]),
    ("Highlight", "row:selected, text > selection", &["background-color"]),
    ("HighlightedText", "row:selected, text > selection", &["color"]),
    ("Button", "button:not(.flat)", &["background-color"]),
    ("ButtonText", "button", &["color"]),
    ("Link", "*:link", &["color"]),
    ("LinkVisited", "*:visited", &["color"]),
    // The link in a selected row has to stay readable.
    ("HighlightedText", "row:selected *:link", &["color"]),
    ("WindowTextDisabled", "label:disabled", &["color"]),
    ("TextDisabled", DISABLED_VIEWS, &["color"]),
    ("ToolTipTextDisabled", "tooltip:disabled", &["color"]),
    ("ButtonTextDisabled", "button:disabled", &["color"]),
];

const COLORS: [Rule; 12] = [
    ("Log.TimeStamp", ".log > row:not(:selected) .time", &["color"]),
    ("Log.Normal", ".log > row:not(:selected) .normal", &["color"]),
    ("Log.Info", ".log > row:not(:selected) .info", &["color"]),
    ("Log.Warning", ".log > row:not(:selected) .warning", &["color"]),
    ("Log.Critical", ".log > row:not(:selected) .critical", &["color"]),
    ("Log.BannedPeer", ".log > row:not(:selected) .banned", &["color"]),
    ("RSS.UnreadArticle", "row:not(:selected) .unread-article", &["color"]),
    ("RSS.ReadArticle", "row:not(:selected) .read-article", &["color"]),
    ("PiecesBar.Border", ".pieces", &["border-color"]),
    ("PiecesBar.Piece", ".pieces", &["color"]),
    ("PiecesBar.MissingPiece", ".pieces", &["background-color"]),
    // The colors of the states go first in the bars that have them.
    (
        "ProgressBar",
        "columnview:not(.bar-colors) progressbar > trough > progress",
        &["background-color", "border-color"],
    ),
];

fn add(style: &mut String, theme: &Theme, mode: Mode, id: &str, widgets: &str, properties: &[&str]) {
    let Some(color) = theme.changed_color(id, mode) else { return };
    // Writing to a string cannot fail.
    let _ = write!(style, "{widgets} {{ ");
    for property in properties {
        let _ = write!(style, "{property}: {color}; ");
        if *property == "background-color" {
            // A picture of the desktop's theme would cover the color.
            style.push_str("background-image: none; ");
        }
    }
    if id == "RSS.ReadArticle" {
        // Without a color of its own the text is only paler.
        style.push_str("opacity: 1; ");
    }
    style.push_str("}\n");
}

/// As in upstream, these are the same on every background.
pub fn palette(theme: &Theme) -> String {
    let mut style = String::new();
    for (name, widgets, properties) in PALETTE {
        add(&mut style, theme, Mode::Light, &format!("Palette.{name}"), widgets, properties);
    }
    style
}

/// Only what the theme changes. The rest is in the rules of the widgets.
pub fn colors(theme: &Theme, mode: Mode) -> String {
    let mut style = String::new();
    for (id, widgets, properties) in COLORS {
        add(&mut style, theme, mode, id, widgets, properties);
    }
    for state in row_style::states() {
        let (id, class) = (color_of(state), row_style::state_class(state));
        add(&mut style, theme, mode, &id, &row_style::text_of(&class), &["color"]);
        add(&mut style, theme, mode, &id, &row_style::bar_of(&class), &["background-color", "border-color"]);
    }
    style
}

/// The names of the states are those of upstream.
fn color_of(state: mr_core::TorrentState) -> String {
    format!("TransferList.{state:?}")
}

#[cfg(test)]
mod tests {
    use super::{COLORS, color_of};
    use crate::{row_style, theme};

    #[test]
    fn every_color_has_its_place() {
        let mut used: Vec<_> = row_style::states().map(color_of).collect();
        used.extend(COLORS.iter().map(|(id, ..)| (*id).to_owned()));
        // The bar draws this one itself.
        used.push("PiecesBar.PartialPiece".to_owned());
        used.sort_unstable();
        assert_eq!(used, theme::COLORS.map(|(id, _)| id));
    }
}
