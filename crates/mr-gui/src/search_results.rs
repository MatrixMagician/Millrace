//! What a list of search results shows and which of them pass its filters. Ported from upstream's `searchsortmodel.cpp`.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::rc::Rc;

use mr_net::friendly_unit;
use mr_search::SearchResult;
use pcre2::bytes::Regex;

use crate::columns::date;
use crate::compare::natural;
use crate::row_table::Row;
use crate::text_filter::{PatternFormat, compile};
use crate::texts::{tr, tr_as};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Column {
    Name,
    Size,
    Seeders,
    Leechers,
    Engine,
    EngineUrl,
    PublishedOn,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ResultRow {
    /// Its place among all results of the search.
    pub index: usize,
    pub result: Rc<SearchResult>,
    /// Whether the user has downloaded it.
    pub is_visited: bool,
}

impl Row for ResultRow {
    type Column = Column;
    const COLUMNS: &'static [Column] = &[
        Column::Name,
        Column::Size,
        Column::Seeders,
        Column::Leechers,
        Column::Engine,
        Column::EngineUrl,
        Column::PublishedOn,
    ];

    fn title(column: Column) -> Cow<'static, str> {
        match column {
            Column::Name => tr_as("SearchJobWidget", "Name", "i.e: file name"),
            Column::Size => tr_as("SearchJobWidget", "Size", "i.e: file size"),
            Column::Seeders => tr_as("SearchJobWidget", "Seeders", "i.e: Number of full sources"),
            Column::Leechers => tr_as("SearchJobWidget", "Leechers", "i.e: Number of partial sources"),
            Column::Engine => tr("SearchJobWidget", "Engine"),
            Column::EngineUrl => tr("SearchJobWidget", "Engine URL"),
            Column::PublishedOn => tr("SearchJobWidget", "Published On"),
        }
    }

    fn is_number(column: Column) -> bool {
        matches!(column, Column::Size | Column::Seeders | Column::Leechers)
    }

    fn width(column: Column) -> i32 {
        match column {
            Column::Name => 360,
            Column::EngineUrl | Column::PublishedOn => 160,
            _ => 100,
        }
    }

    fn key(&self) -> String {
        self.index.to_string()
    }

    fn text(&self, column: Column, _is_open: bool) -> String {
        let result = &self.result;
        match column {
            Column::Name => result.file_name.clone(),
            Column::Size => friendly_unit(result.file_size.try_into().ok()),
            Column::Seeders => result.seeders.to_string(),
            Column::Leechers => result.leechers.to_string(),
            Column::Engine => result.engine.clone(),
            Column::EngineUrl => result.site_url.clone(),
            Column::PublishedOn => date(result.published.unwrap_or(0)),
        }
    }

    fn tooltip(&self, _column: Column) -> String {
        String::new()
    }

    fn compare(&self, other: &Self, column: Column) -> Ordering {
        let (left, right) = (&self.result, &other.result);
        match column {
            Column::Name => natural(&left.file_name, &right.file_name),
            Column::Size => left.file_size.cmp(&right.file_size),
            Column::Seeders => left.seeders.cmp(&right.seeders),
            Column::Leechers => left.leechers.cmp(&right.leechers),
            Column::Engine => left.engine.cmp(&right.engine),
            Column::EngineUrl => natural(&left.site_url, &right.site_url),
            Column::PublishedOn => left.published.cmp(&right.published),
        }
    }

    fn class(&self) -> Option<&'static str> {
        self.is_visited.then_some("dim-label")
    }
}

/// Which results show. A limit of 0 is none.
#[derive(Default)]
pub struct ResultFilter {
    /// Whether the name has to have every word of the search.
    pub needs_words: bool,
    pub seeds: (i64, i64),
    pub sizes: (i64, i64),
    words: Vec<String>,
    /// The inner value is `None` for a pattern that is not valid, which matches nothing.
    pattern: Option<Option<Regex>>,
}

impl ResultFilter {
    pub fn new(needs_words: bool) -> Self {
        Self { needs_words, ..Self::default() }
    }

    /// Takes over what was searched for. Quotes around all of it keep the words together.
    pub fn set_words(&mut self, searched: &str) {
        let quoted = searched.strip_prefix('"').and_then(|text| text.strip_suffix('"')).filter(|text| !text.is_empty());
        self.words = match quoted {
            Some(text) => vec![text.to_lowercase()],
            None => searched.split(' ').filter(|word| !word.is_empty()).map(str::to_lowercase).collect(),
        };
    }

    pub fn set_pattern(&mut self, text: &str, is_regex: bool) {
        let format = if is_regex { PatternFormat::Regex } else { PatternFormat::Wildcards };
        self.pattern = (!text.is_empty()).then(|| compile(text, format));
    }

    pub fn accepts(&self, result: &SearchResult) -> bool {
        let is_allowed = |value: i64, (min, max): (i64, i64)| (min <= 0 || value >= min) && (max <= 0 || value <= max);
        if self.needs_words {
            let name = result.file_name.to_lowercase();
            if !self.words.iter().all(|word| name.contains(word)) {
                return false;
            }
        }
        is_allowed(result.file_size, self.sizes)
            && is_allowed(result.seeders, self.seeds)
            && self.pattern.as_ref().is_none_or(|pattern| {
                let is_match = |pattern: &Regex| pattern.is_match(result.file_name.as_bytes()).unwrap_or(false);
                pattern.as_ref().is_some_and(is_match)
            })
    }
}

/// `unit` counts from bytes in steps of 1024.
pub fn size_in_bytes(size: f64, unit: u32) -> i64 {
    (size * 1024_f64.powi(unit.try_into().unwrap_or(0))) as i64
}

#[cfg(test)]
mod tests {
    use std::cmp::Ordering::{Greater, Less};
    use std::rc::Rc;

    use mr_search::SearchResult;

    use super::{Column, ResultFilter, ResultRow, size_in_bytes};
    use crate::columns::date;
    use crate::row_table::Row;

    #[test]
    fn a_result_looks_as_in_upstream() {
        let row = |name: &str, number: i64| ResultRow {
            index: 0,
            result: Rc::new(SearchResult {
                file_name: name.to_owned(),
                file_size: number << 10,
                seeders: number + 1,
                leechers: number + 2,
                engine: format!("Engine {number}"),
                site_url: format!("http://site{number}/"),
                published: Some(1_600_000_000 + number * 86_400),
                ..SearchResult::default()
            }),
            is_visited: false,
        };
        let (left, right) = (row("film 9", 5), row("film 10", 6));
        let texts: Vec<_> =
            ResultRow::COLUMNS.iter().map(|column| left.text(*column, false).replace('\u{a0}', " ")).collect();
        let published = date(1_600_000_000 + 5 * 86_400).replace('\u{a0}', " ");
        assert_eq!(texts, ["film 9", "5.0 KiB", "6", "7", "Engine 5", "http://site5/", &published]);
        for column in ResultRow::COLUMNS {
            assert_eq!((left.compare(&right, *column), right.compare(&left, *column)), (Less, Greater), "{column:?}");
        }
        // A plugin need not know everything.
        let unknown = ResultRow { result: Rc::new(SearchResult { file_size: -1, ..SearchResult::default() }), ..left };
        assert_eq!(
            (unknown.text(Column::Size, false), unknown.text(Column::PublishedOn, false)),
            ("Unknown".into(), String::new())
        );
    }

    #[test]
    fn filters() {
        let result = SearchResult {
            file_name: "Some Film 2 [x264]".to_owned(),
            file_size: 3 << 20,
            seeders: -1,
            ..SearchResult::default()
        };
        let accepts = |change: &dyn Fn(&mut ResultFilter)| {
            let mut filter = ResultFilter { needs_words: true, ..ResultFilter::default() };
            change(&mut filter);
            filter.accepts(&result)
        };
        assert!(accepts(&|_| ()));
        for (searched, is_accepted) in [
            ("film some", true),
            ("  FILM  2 ", true),
            ("film show", false),
            ("\"some film\"", true),
            ("\"film some\"", false),
            // Too short to be quotes around something.
            ("\"\"", false),
        ] {
            assert_eq!(accepts(&|filter| filter.set_words(searched)), is_accepted, "{searched}");
        }
        assert!(accepts(&|filter| {
            filter.set_words("show");
            filter.needs_words = false;
        }));
        for (sizes, is_accepted) in
            [((0, 0), true), ((3 << 20, 0), true), ((4 << 20, 0), false), ((0, 2 << 20), false), ((1, 3 << 20), true)]
        {
            assert_eq!(accepts(&|filter| filter.sizes = sizes), is_accepted, "{sizes:?}");
        }
        // An unknown number passes a maximum, but no minimum.
        assert!(accepts(&|filter| filter.seeds = (0, 5)));
        assert!(!accepts(&|filter| filter.seeds = (1, 0)));
        for (pattern, is_regex, is_accepted) in
            [("f?lm*x264", false, true), ("^film", true, false), (r"\d \[", true, true), ("(", true, false)]
        {
            assert_eq!(accepts(&|filter| filter.set_pattern(pattern, is_regex)), is_accepted, "{pattern}");
        }
    }

    #[test]
    fn sizes() {
        assert_eq!((size_in_bytes(1.5, 1), size_in_bytes(3.0, 0), size_in_bytes(0.0, 6)), (1536, 3, 0));
        assert_eq!(size_in_bytes(1000.0, 6), i64::MAX);
    }
}
