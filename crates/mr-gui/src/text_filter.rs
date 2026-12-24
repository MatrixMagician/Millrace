//! The text field in the toolbar that filters the transfer list. Ported from
//! `TransferListWidget::applyFilter`.

use mr_core::{TorrentView, wildcard_to_regex};
use pcre2::bytes::{Regex, RegexBuilder};

use crate::Column;

/// The columns a user can filter by.
pub const FILTER_COLUMNS: [Column; 4] = [Column::Name, Column::SavePath, Column::InfoHashV1, Column::InfoHashV2];

pub struct TextFilter {
    column: Column,
    /// `None` for a pattern that is not valid, which matches nothing.
    pattern: Option<Regex>,
}

impl TextFilter {
    /// `None` accepts any torrent.
    pub fn new(column: Column, text: &str, is_regex: bool) -> Option<Self> {
        if text.is_empty() {
            return None;
        }
        let pattern = if is_regex { text.to_owned() } else { wildcard_to_regex(text) };
        let pattern = RegexBuilder::new().caseless(true).utf(true).build(&pattern).ok();
        Some(Self { column, pattern })
    }

    pub fn matches(&self, torrent: &TorrentView) -> bool {
        let is_match = |pattern: &Regex| pattern.is_match(self.column.text(torrent).as_bytes()).unwrap_or(false);
        self.pattern.as_ref().is_some_and(is_match)
    }
}

#[cfg(test)]
mod tests {
    use super::TextFilter;
    use crate::Column;
    use crate::testing::torrent;

    #[test]
    fn patterns() {
        let mut torrent = torrent();
        torrent.name = "Ünbuntu 24.04 [x64]".to_owned();
        let matches = |text, is_regex| {
            TextFilter::new(Column::Name, text, is_regex).is_none_or(|filter| filter.matches(&torrent))
        };
        for (text, as_wildcard, as_regex) in [
            ("", true, true),
            ("ünbuntu", true, true),
            ("24?04", true, false),
            ("24.04", true, true),
            ("24_04", false, false),
            ("24*x64", true, false),
            (r"^ü\w+ \d", false, true),
            // Not a valid expression, but an ordinary letter among wildcards.
            ("(", false, false),
        ] {
            assert_eq!((matches(text, false), matches(text, true)), (as_wildcard, as_regex), "{text}");
        }
    }

    #[test]
    fn columns() {
        let torrent = torrent();
        let matches =
            |column, text| TextFilter::new(column, text, false).is_some_and(|filter| filter.matches(&torrent));
        assert!(matches(Column::SavePath, "/down"));
        assert!(!matches(Column::Name, "/down"));
        assert!(matches(Column::InfoHashV1, "0101"));
        assert!(matches(Column::InfoHashV2, "n/a"));
    }
}
