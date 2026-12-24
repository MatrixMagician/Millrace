//! One line of what `nova2.py` prints. Ported from `SearchHandler::parseSearchResult` in upstream's
//! `searchhandler.cpp`.

/// A negative number means that the plugin does not know it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchResult {
    pub file_name: String,
    pub file_url: String,
    pub file_size: i64,
    pub seeders: i64,
    pub leechers: i64,
    /// The plugin with the URL `site_url`. Empty if there is none.
    pub engine: String,
    pub site_url: String,
    pub description_url: String,
    /// Seconds since the Unix epoch.
    pub published: Option<i64>,
}

impl SearchResult {
    /// Reads `URL|name|size|seeders|leechers|site|description URL|date`. The last two may be missing.
    /// `engine` finds the name of a plugin by its URL.
    pub fn parse(line: &[u8], engine: impl FnOnce(&str) -> String) -> Option<Self> {
        // As in upstream, an empty field does not count, so those behind it move up.
        let fields: Vec<&[u8]> =
            line.split(|byte| *byte == b'|').filter(|field| !field.is_empty()).map(<[u8]>::trim_ascii).collect();
        let [url, name, size, seeders, leechers, site, more @ ..] = fields.as_slice() else { return None };
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        let number = |bytes: &[u8]| str::from_utf8(bytes).ok()?.parse::<i64>().ok();
        let count = |bytes| number(bytes).filter(|count| *count >= 0).unwrap_or(-1);
        let site_url = text(site);
        Some(Self {
            file_name: text(&decode(name)),
            file_url: text(url),
            file_size: number(size).unwrap_or(0),
            seeders: count(seeders),
            leechers: count(leechers),
            engine: engine(&site_url),
            site_url,
            description_url: more.first().map(|url| text(url)).unwrap_or_default(),
            published: more.get(1).and_then(|date| number(date)).filter(|date| *date > 0),
        })
    }
}

/// `QByteArray::fromPercentEncoding`, which does not check that two digits follow.
fn decode(text: &[u8]) -> Vec<u8> {
    let digit = |byte: u8| char::from(byte).to_digit(16).and_then(|digit| u8::try_from(digit).ok()).unwrap_or(byte);
    let mut decoded = Vec::with_capacity(text.len());
    let mut rest = text;
    while let [first, tail @ ..] = rest {
        if let (b'%', [high, low, tail @ ..]) = (first, tail) {
            decoded.push(digit(*high) << 4 | digit(*low));
            rest = tail;
        } else {
            decoded.push(*first);
            rest = tail;
        }
    }
    decoded
}

/// Splits output into lines, however it arrives.
#[derive(Default)]
pub struct Lines(Vec<u8>);

impl Lines {
    /// Returns the lines that are complete now. A last line without an end never is, as in upstream.
    pub fn push(&mut self, output: &[u8]) -> Vec<Vec<u8>> {
        self.0.extend_from_slice(output);
        let Some(end) = self.0.iter().rposition(|byte| *byte == b'\n') else { return Vec::new() };
        let rest = self.0.split_off(end + 1);
        let complete = std::mem::replace(&mut self.0, rest);
        complete[..end].split(|byte| *byte == b'\n').map(<[u8]>::to_vec).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::{Lines, SearchResult};

    fn parse(line: &str) -> Option<SearchResult> {
        SearchResult::parse(line.as_bytes(), |url| if url == "http://s" { "s".to_owned() } else { String::new() })
    }

    /// The expected values are upstream's, from `tests/parity/recorded/api/search-results.json`.
    #[test]
    fn fields() {
        let full = parse(" http://a | %C3%A9%20b | 10 | 20 | 30 | http://s | http://a/d | 1700000000 \r");
        let expected = SearchResult {
            file_name: "é b".to_owned(),
            file_url: "http://a".to_owned(),
            file_size: 10,
            seeders: 20,
            leechers: 30,
            engine: "s".to_owned(),
            site_url: "http://s".to_owned(),
            description_url: "http://a/d".to_owned(),
            published: Some(1_700_000_000),
        };
        assert_eq!(full, Some(expected));
        let wrong = parse("http://a|n|x|-6|1.5|http://t|http://a/d|0").unwrap();
        assert_eq!((wrong.file_size, wrong.seeders, wrong.leechers), (0, -1, -1));
        assert_eq!((wrong.engine.as_str(), wrong.published), ("", None));
        assert_eq!(parse("http://a|n|1|2|3|http://s||17").unwrap().description_url, "17");
        for line in ["", "|||||||", "http://a|n|1|2|3", "http://a|n||||http://s|d|1"] {
            assert_eq!(parse(line), None, "{line:?}");
        }
    }

    #[test]
    fn names_are_decoded_as_in_qt() {
        let name = |name: &str| parse(&format!("u|{name}|1|2|3|s")).unwrap().file_name;
        for (encoded, decoded) in
            [("50%zz 100% %4", "50\u{fffd} 100%4"), ("%41%4", "A%4"), ("%4142%41", "A42A"), ("a+%e4%b8%ad", "a+中")]
        {
            assert_eq!(name(encoded), decoded);
        }
    }

    #[test]
    fn lines() {
        let mut lines = Lines::default();
        assert!(lines.push(b"a").is_empty());
        assert_eq!(lines.push(b"b\n\nc\nd"), [&b"ab"[..], b"", b"c"]);
        assert_eq!(lines.push(b"\n"), [b"d"]);
        assert!(lines.push(b"").is_empty());
    }
}
