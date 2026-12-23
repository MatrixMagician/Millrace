//! The INI dialect of `QSettings`. Behaviour is checked against Qt itself, see `tests/qsettings.rs`.

use std::collections::BTreeMap;
use std::fmt::Write;

use crate::value::Value;

/// Settings by full key, such as `BitTorrent/Session/Port`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settings(pub BTreeMap<String, Value>);

impl Settings {
    /// Never fails. Qt skips the lines it cannot read and upstream ignores the error status.
    pub fn parse(bytes: &[u8]) -> Self {
        let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
        let mut settings = BTreeMap::new();
        let mut section = String::new();
        let mut position = 0;
        while let Some(line) = next_line(bytes, &mut position) {
            let text = bytes[line.start..line.end].trim_ascii();
            if let Some(name) = text.strip_prefix(b"[") {
                let end = name
                    .iter()
                    .position(|&byte| byte == b']')
                    .unwrap_or(name.len());
                section = section_prefix(name[..end].trim_ascii());
            } else if let Some(equals) = line.equals {
                let key = unescape_key(bytes[line.start..equals].trim_ascii());
                let value = unescape_value(&bytes[equals + 1..line.end]);
                let key = format!("{section}{key}");
                // Qt lists such a key but cannot look it up, so upstream drops it.
                if !key.split('/').any(str::is_empty) {
                    settings.insert(key, value);
                }
            }
        }
        Self(settings)
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut sections: BTreeMap<&str, Vec<(&str, &Value)>> = BTreeMap::new();
        for (key, value) in &self.0 {
            let (section, name) = key.split_once('/').unwrap_or(("", key));
            sections.entry(section).or_default().push((name, value));
        }
        let mut out = String::new();
        for (section, entries) in sections {
            if !out.is_empty() {
                out.push('\n');
            }
            match section {
                "" => out.push_str("[General]\n"),
                _ if section.eq_ignore_ascii_case("general") => out.push_str("[%General]\n"),
                _ => writeln!(out, "[{}]", escape_key(section)).expect("writing to a string"),
            }
            for (name, value) in entries {
                writeln!(out, "{}={}", escape_key(name), escape_value(value))
                    .expect("writing to a string");
            }
        }
        out.into_bytes()
    }
}

struct Line {
    start: usize,
    end: usize,
    /// The first `=` outside quotes.
    equals: Option<usize>,
}

/// Finds the next logical line. Quotes and a trailing backslash both carry a line over a newline.
fn next_line(bytes: &[u8], position: &mut usize) -> Option<Line> {
    while bytes.get(*position).is_some_and(u8::is_ascii_whitespace) {
        *position += 1;
    }
    let start = *position;
    bytes.get(start)?;
    let mut line = Line {
        start,
        end: bytes.len(),
        equals: None,
    };
    let mut quoted = false;
    let mut index = start;
    while let Some(&byte) = bytes.get(index) {
        match byte {
            b'=' if !quoted && line.equals.is_none() => line.equals = Some(index),
            b'"' => quoted = !quoted,
            b'\\' => {
                index += 1;
                let pair = bytes.get(index..index + 2);
                if pair == Some(b"\r\n") || pair == Some(b"\n\r") {
                    index += 1;
                }
            }
            b'\n' | b'\r' if !quoted => {
                line.end = index;
                break;
            }
            b';' if !quoted => {
                line.end = index;
                while bytes
                    .get(index)
                    .is_some_and(|&byte| byte != b'\n' && byte != b'\r')
                {
                    index += 1;
                }
                break;
            }
            _ => {}
        }
        index += 1;
    }
    *position = index.min(bytes.len());
    Some(line)
}

fn section_prefix(name: &[u8]) -> String {
    if name.eq_ignore_ascii_case(b"general") {
        return String::new();
    }
    let name = match name.strip_prefix(b"%") {
        Some(rest) if rest.eq_ignore_ascii_case(b"general") => {
            String::from_utf8_lossy(rest).into_owned()
        }
        _ => unescape_key(name),
    };
    format!("{name}/")
}

fn escape_key(key: &str) -> String {
    let mut out = String::with_capacity(key.len());
    for unit in key.encode_utf16() {
        match u8::try_from(unit) {
            Ok(b'/') => out.push('\\'),
            Ok(byte) if byte.is_ascii_alphanumeric() || b"_-.".contains(&byte) => {
                out.push(char::from(byte))
            }
            Ok(byte) => write!(out, "%{byte:02X}").expect("writing to a string"),
            Err(_) => write!(out, "%U{unit:04X}").expect("writing to a string"),
        }
    }
    out
}

fn unescape_key(key: &[u8]) -> String {
    let mut units: Vec<u16> = Vec::with_capacity(key.len());
    let mut index = 0;
    while let Some(&byte) = key.get(index) {
        index += 1;
        if byte == b'\\' {
            units.push(u16::from(b'/'));
            continue;
        }
        if byte == b'%' {
            let (start, digits) = if key.get(index) == Some(&b'U') {
                (index + 1, 4)
            } else {
                (index, 2)
            };
            let code = key
                .get(start..start + digits)
                .and_then(|digits| std::str::from_utf8(digits).ok());
            if let Some(unit) = code.and_then(|digits| u16::from_str_radix(digits, 16).ok()) {
                units.push(unit);
                index = start + digits;
                continue;
            }
        }
        let rest = &key[index - 1..];
        let run = 1 + rest[1..]
            .iter()
            .take_while(|byte| !b"\\%".contains(byte))
            .count();
        units.extend(String::from_utf8_lossy(&rest[..run]).encode_utf16());
        index += run - 1;
    }
    String::from_utf16_lossy(&units)
}

fn escape_value(value: &Value) -> String {
    match value {
        Value::List(items) if !items.is_empty() => items
            .iter()
            .map(|item| escape_text(&item.to_text()))
            .collect::<Vec<_>>()
            .join(", "),
        _ => escape_text(&value.to_text()),
    }
}

fn escape_text(text: &str) -> String {
    let binary = ["@ByteArray(", "@Variant(", "@DateTime("]
        .iter()
        .any(|tag| text.starts_with(tag));
    let mut out = String::with_capacity(text.len());
    // A digit straight after `\x1` would extend the escape, so it is escaped too.
    let mut after_escape = false;
    for c in text.chars() {
        if after_escape && c.is_ascii_hexdigit() {
            write!(out, "\\x{:x}", u32::from(c)).expect("writing to a string");
            continue;
        }
        after_escape = false;
        match c {
            '\0' => {
                out.push_str("\\0");
                after_escape = true;
            }
            '\x07' => out.push_str("\\a"),
            '\x08' => out.push_str("\\b"),
            '\x0C' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x0B' => out.push_str("\\v"),
            '"' | '\\' => out.extend(['\\', c]),
            _ if c <= '\x1F' || (binary && c >= '\x7F') => {
                write!(out, "\\x{:x}", u32::from(c)).expect("writing to a string");
                after_escape = true;
            }
            _ => out.push(c),
        }
    }
    if text.contains([';', ',', '=']) || out.starts_with(' ') || out.ends_with(' ') {
        return format!("\"{out}\"");
    }
    out
}

fn unescape_value(bytes: &[u8]) -> Value {
    let mut items = Vec::new();
    let mut item = Item::default();
    let mut quoted = false;
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        index += 1;
        match byte {
            b'"' => {
                quoted = !quoted;
                item.protect();
            }
            b'\\' => {
                index = unescape(bytes, index, &mut item);
                item.protect();
            }
            b',' if !quoted => items.push(std::mem::take(&mut item).finish()),
            b' ' | b'\t' if !quoted && item.is_blank() => {}
            _ => {
                item.bytes.push(byte);
                if quoted {
                    item.protect();
                }
            }
        }
    }
    let last = item.finish();
    if items.is_empty() {
        return last;
    }
    items.push(last);
    Value::List(items)
}

/// One list item while it is read, as UTF-8.
#[derive(Default)]
struct Item {
    bytes: Vec<u8>,
    /// Bytes before this offset came from quotes or escapes, so trimming must not touch them.
    protected: usize,
    started: bool,
}

impl Item {
    fn protect(&mut self) {
        self.protected = self.bytes.len();
        self.started = true;
    }

    fn is_blank(&self) -> bool {
        self.bytes.is_empty() && !self.started
    }

    fn finish(mut self) -> Value {
        while self.bytes.len() > self.protected && matches!(self.bytes.last(), Some(b' ' | b'\t')) {
            self.bytes.pop();
        }
        Value::from_text(String::from_utf8_lossy(&self.bytes).into_owned())
    }

    fn push(&mut self, code: u32) {
        let c = char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER);
        self.bytes.extend(c.encode_utf8(&mut [0; 4]).as_bytes());
    }
}

/// Handles the escape whose letter is at `index` and returns the offset after it.
fn unescape(bytes: &[u8], index: usize, item: &mut Item) -> usize {
    let Some(&byte) = bytes.get(index) else {
        return index;
    };
    let numeric = |start: usize, radix: u32| {
        let digits = bytes[start..]
            .iter()
            .take_while(|&&digit| char::from(digit).is_digit(radix))
            .count();
        let code = bytes[start..start + digits]
            .iter()
            .filter_map(|&digit| char::from(digit).to_digit(radix))
            .fold(0_u32, |code, digit| {
                (code.wrapping_mul(radix) + digit) & 0xFFFF
            });
        (code, start + digits)
    };
    match byte {
        b'x' => {
            let (code, end) = numeric(index + 1, 16);
            if end > index + 1 {
                item.push(code);
            }
            return end;
        }
        b'0'..=b'7' => {
            let (code, end) = numeric(index, 8);
            item.push(code);
            return end;
        }
        b'a' => item.push(0x07),
        b'b' => item.push(0x08),
        b'f' => item.push(0x0C),
        b'n' => item.push(0x0A),
        b'r' => item.push(0x0D),
        b't' => item.push(0x09),
        b'v' => item.push(0x0B),
        b'"' | b'?' | b'\'' | b'\\' => item.bytes.push(byte),
        // An escaped line break joins two lines. Qt drops any other unknown escape.
        b'\r' if bytes.get(index + 1) == Some(&b'\n') => return index + 2,
        b'\n' if bytes.get(index + 1) == Some(&b'\r') => return index + 2,
        _ => {}
    }
    index + 1
}
