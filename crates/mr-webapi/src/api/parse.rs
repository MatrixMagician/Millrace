//! Numbers and JSON in parameters, read as Qt reads them.

use percent_encoding::percent_decode;
use serde_json::{Map, Value};

const SPACE: [char; 6] = [' ', '\t', '\n', '\u{b}', '\u{c}', '\r'];

/// `QString::toInt`
pub fn int(text: &str) -> Option<i32> {
    text.trim_matches(SPACE).parse().ok()
}

/// `QString::toLongLong`
pub fn long(text: &str) -> Option<i64> {
    text.trim_matches(SPACE).parse().ok()
}

/// `QString::toDouble`
pub fn double(text: &str) -> Option<f64> {
    let text = text.trim_matches(SPACE);
    let number: f64 = text.parse().ok()?;
    if text.bytes().any(|byte| byte.is_ascii_digit()) {
        return Some(number).filter(|number| number.is_finite());
    }
    matches!(text.to_ascii_lowercase().as_str(), "inf" | "+inf" | "-inf" | "nan").then_some(number)
}

/// `QString::toLatin1`
pub fn to_latin1(text: &str) -> Vec<u8> {
    text.chars().map(|c| u8::try_from(c).unwrap_or(b'?')).collect()
}

/// `QUrl::fromPercentEncoding` after `QString::toLatin1`
pub fn decode_percent(text: &str) -> String {
    percent_decode(&to_latin1(text)).decode_utf8_lossy().into_owned()
}

/// `QString::fromLatin1`
pub fn from_latin1(bytes: &[u8]) -> String {
    bytes.iter().copied().map(char::from).collect()
}

/// `QJsonDocument::fromJson`, which takes only an array or an object, with the text of its error.
/// It accepts more than the standard allows, such as `.5` and unknown escapes.
pub fn json(text: &str) -> Result<Value, &'static str> {
    let mut parser = Json { rest: text.strip_prefix('\u{feff}').unwrap_or(text), depth: 0 };
    let value = match parser.token() {
        Some('[') => parser.array()?,
        Some('{') => parser.object()?,
        _ => return Err("illegal value"),
    };
    parser.skip_space();
    if parser.rest.is_empty() { Ok(value) } else { Err("garbage at the end of the document") }
}

struct Json<'a> {
    rest: &'a str,
    depth: usize,
}

impl Json<'_> {
    /// Returns false at the end.
    fn skip_space(&mut self) -> bool {
        self.rest = self.rest.trim_start_matches([' ', '\t', '\n', '\r']);
        !self.rest.is_empty()
    }

    fn char(&mut self) -> Option<char> {
        let mut chars = self.rest.chars();
        let c = chars.next()?;
        self.rest = chars.as_str();
        Some(c)
    }

    /// The next character that is not space.
    fn token(&mut self) -> Option<char> {
        self.skip_space();
        self.char()
    }

    fn descend(&mut self) -> Result<(), &'static str> {
        self.depth += 1;
        if self.depth > 1024 { Err("too deeply nested document") } else { Ok(()) }
    }

    fn object(&mut self) -> Result<Value, &'static str> {
        self.descend()?;
        let mut members = Map::new();
        let mut token = self.token();
        while token == Some('"') {
            let name = self.string()?;
            if self.token() != Some(':') {
                return Err("missing name separator");
            }
            if !self.skip_space() {
                return Err("unterminated object");
            }
            members.insert(name, self.value()?);
            token = self.token();
            if token != Some(',') {
                break;
            }
            token = self.token();
            if token == Some('}') {
                return Err("object is missing after a comma");
            }
        }
        self.depth -= 1;
        if token == Some('}') { Ok(Value::Object(members)) } else { Err("unterminated object") }
    }

    fn array(&mut self) -> Result<Value, &'static str> {
        self.descend()?;
        let mut items = Vec::new();
        if self.skip_space() && self.rest.starts_with(']') {
            self.char();
        } else {
            loop {
                if !self.skip_space() {
                    return Err("unterminated array");
                }
                items.push(self.value()?);
                match self.token() {
                    Some(']') => break,
                    Some(',') => {}
                    _ if self.skip_space() => return Err("missing value separator"),
                    _ => return Err("unterminated array"),
                }
            }
        }
        self.depth -= 1;
        Ok(Value::Array(items))
    }

    fn value(&mut self) -> Result<Value, &'static str> {
        const WORDS: [(&str, Value); 3] =
            [("null", Value::Null), ("true", Value::Bool(true)), ("false", Value::Bool(false))];
        let before = self.rest;
        match self.char() {
            Some('"') => self.string().map(Value::String),
            Some('[') => self.array(),
            Some('{') => self.object(),
            Some(',') => Err("illegal value"),
            Some(']' | '}') => Err("object is missing after a comma"),
            Some('n' | 't' | 'f') => {
                let (word, value) =
                    WORDS.into_iter().find(|(word, _)| before.starts_with(word)).ok_or("illegal value")?;
                self.rest = &before[word.len()..];
                Ok(value)
            }
            _ => {
                self.rest = before;
                self.number()
            }
        }
    }

    fn skip_digits(&mut self) {
        self.rest = self.rest.trim_start_matches(|c: char| c.is_ascii_digit());
    }

    fn number(&mut self) -> Result<Value, &'static str> {
        let start = self.rest;
        let skip = |parser: &mut Self, any: &[char]| {
            let rest = parser.rest.strip_prefix(any);
            parser.rest = rest.unwrap_or(parser.rest);
            rest.is_some()
        };
        skip(self, &['-']);
        if !skip(self, &['0']) {
            self.skip_digits();
        }
        if skip(self, &['.']) {
            self.skip_digits();
        }
        if skip(self, &['e', 'E']) {
            skip(self, &['+', '-']);
            self.skip_digits();
        }
        if self.rest.is_empty() {
            return Err("invalid termination by number");
        }
        let text = &start[..start.len() - self.rest.len()];
        match text.parse::<i64>() {
            Ok(number) => Ok(number.into()),
            Err(_) => double(text).map(Value::from).ok_or("illegal number"),
        }
    }

    /// Reads on after the opening quote.
    fn string(&mut self) -> Result<String, &'static str> {
        // Escapes stand for halves of a character.
        let mut units: Vec<u16> = Vec::new();
        loop {
            match self.char().ok_or("unterminated string")? {
                '"' => break,
                '\\' => units.push(self.escape().ok_or("invalid escape sequence")?),
                c => units.extend_from_slice(c.encode_utf16(&mut [0; 2])),
            }
        }
        if self.rest.is_empty() { Err("unterminated string") } else { Ok(String::from_utf16_lossy(&units)) }
    }

    fn escape(&mut self) -> Option<u16> {
        let c = match self.char()? {
            'b' => '\u{8}',
            'f' => '\u{c}',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'u' => {
                let digits = self.rest.get(..4).filter(|text| text.bytes().all(|byte| byte.is_ascii_hexdigit()))?;
                self.rest = &self.rest[4..];
                return u16::from_str_radix(digits, 16).ok();
            }
            c => c,
        };
        u16::try_from(u32::from(c)).ok()
    }
}

/// The expected values come from Qt 6.8.
#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{decode_percent, double, int, json as parse, long};

    #[test]
    fn percent_encoding() {
        for (text, expected) in
            [("a%20b+c", "a b+c"), ("a%C3%A4", "aä"), ("a%E4", "a\u{fffd}"), ("%4", "%4"), ("\u{65e5}", "?")]
        {
            assert_eq!(decode_percent(text), expected, "{text}");
        }
    }

    #[test]
    fn numbers() {
        for (text, expected) in [
            (" 5", Some(5)),
            ("\t5\n", Some(5)),
            ("+5", Some(5)),
            ("-5", Some(-5)),
            ("010", Some(10)),
            ("-2147483648", Some(i32::MIN)),
            ("2147483648", None),
            ("", None),
            ("- 5", None),
            ("+-5", None),
            ("1.0", None),
            ("0x10", None),
            ("\u{663}", None),
        ] {
            assert_eq!(int(text), expected, "{text:?}");
        }
        assert_eq!(long("9223372036854775807"), Some(i64::MAX));
        assert_eq!(long("9223372036854775808"), None);
        for (text, expected) in [
            (" 5 ", Some(5.0)),
            ("1.", Some(1.0)),
            ("+.5", Some(0.5)),
            ("1.5e+3", Some(1500.0)),
            ("-INF", Some(f64::NEG_INFINITY)),
            ("infinity", None),
            ("-nan", None),
            ("1e400", None),
            ("1,5", None),
            ("1e", None),
            (".", None),
            ("", None),
        ] {
            assert_eq!(double(text), expected, "{text:?}");
        }
        assert!(double("NaN").is_some_and(f64::is_nan));
    }

    #[test]
    fn documents() {
        for (text, expected) in [
            ("[1.0, -0, 1., .5, 0.1e1]", json!([1.0, 0, 1.0, 0.5, 1.0])),
            ("[9007199254740993,12345678901234567890]", json!([9_007_199_254_740_993_i64, 1.2345678901234567e19])),
            (r#"{"a":1,"a":2} "#, json!({"a": 2})),
            ("[\"a\u{1}\"]", json!(["a\u{1}"])),
            (r#"["\u0000\u00e4\ud83d\ude00\/\b\f\n\r\t\\\"\x"]"#, json!(["\0ä😀/\u{8}\u{c}\n\r\t\\\"x"])),
            ("[ ]", json!([])),
            ("{ }", json!({})),
            ("[null,true,false,[],{}]", json!([null, true, false, [], {}])),
        ] {
            assert_eq!(parse(text), Ok(expected), "{text}");
        }
    }

    #[test]
    fn errors() {
        for (text, expected) in [
            ("", "illegal value"),
            ("1", "illegal value"),
            ("null", "illegal value"),
            ("{", "unterminated object"),
            ("[", "unterminated array"),
            ("[1", "invalid termination by number"),
            ("[1,", "unterminated array"),
            ("[1,]", "object is missing after a comma"),
            (r#"{"a""#, "unterminated string"),
            (r#"{"a":"#, "unterminated object"),
            (r#"{"a":}"#, "object is missing after a comma"),
            (r#"{"a":1,}"#, "object is missing after a comma"),
            ("{a:1}", "unterminated object"),
            ("[tru]", "illegal value"),
            ("[-]", "illegal number"),
            ("[x]", "illegal number"),
            ("[1e999]", "illegal number"),
            ("[01]", "missing value separator"),
            ("[1 2]", "missing value separator"),
            (r#"["a]"#, "unterminated string"),
            (r#"["\u12"]"#, "invalid escape sequence"),
            ("[1] x", "garbage at the end of the document"),
            (r#"{"a" 1}"#, "missing name separator"),
            (r#"{"a":1 "b":2}"#, "unterminated object"),
            ("{]", "unterminated object"),
            ("[,]", "illegal value"),
        ] {
            assert_eq!(parse(text), Err(expected), "{text}");
        }
        let nested = |depth: usize| "[".repeat(depth) + &"]".repeat(depth);
        assert!(parse(&nested(1024)).is_ok());
        assert_eq!(parse(&nested(1025)), Err("too deeply nested document"));
    }
}
