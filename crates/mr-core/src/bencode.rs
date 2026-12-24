//! Just enough bencoding to edit the top level of a dictionary. Values stay as the bytes they came
//! as, because an `info` dictionary that is decoded and encoded again may get a different hash.

use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct BencodeError(&'static str);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Dictionary(BTreeMap<Vec<u8>, Vec<u8>>);

impl Dictionary {
    pub fn parse(bytes: &[u8]) -> Result<Self, BencodeError> {
        let mut rest = bytes.strip_prefix(b"d").ok_or(BencodeError("expected a dictionary"))?;
        let mut entries = BTreeMap::new();
        while !rest.starts_with(b"e") {
            let (key, after_key) = split_string(rest)?;
            let (value, after_value) = after_key.split_at(value_length(after_key)?);
            entries.insert(key.to_vec(), value.to_vec());
            rest = after_value;
        }
        Ok(Self(entries))
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = vec![b'd'];
        for (key, value) in &self.0 {
            out.extend(encode_string(key));
            out.extend(value);
        }
        out.push(b'e');
        out
    }

    #[cfg(test)]
    pub fn keys(&self) -> impl Iterator<Item = String> {
        self.0.keys().map(|key| String::from_utf8_lossy(key).into_owned())
    }

    #[cfg(test)]
    pub fn raw(&self, key: &str) -> Option<&[u8]> {
        self.0.get(key.as_bytes()).map(Vec::as_slice)
    }

    pub fn contains(&self, key: &str) -> bool {
        self.0.contains_key(key.as_bytes())
    }

    pub fn integer(&self, key: &str) -> Option<i64> {
        let digits = self.0.get(key.as_bytes())?.strip_prefix(b"i")?.strip_suffix(b"e")?;
        std::str::from_utf8(digits).ok()?.parse().ok()
    }

    pub fn string(&self, key: &str) -> Option<&[u8]> {
        split_string(self.0.get(key.as_bytes())?).ok().map(|(string, _)| string)
    }

    /// Lossy UTF-8, or an empty string when the key is missing.
    pub fn text(&self, key: &str) -> String {
        self.string(key).map(|bytes| String::from_utf8_lossy(bytes).into_owned()).unwrap_or_default()
    }

    /// The strings of a list. Other items are skipped.
    pub fn strings(&self, key: &str) -> Vec<String> {
        let mut found = Vec::new();
        let mut rest = self.0.get(key.as_bytes()).and_then(|value| value.strip_prefix(b"l")).unwrap_or_default();
        while let Ok(length) = value_length(rest) {
            if let Ok((string, _)) = split_string(rest) {
                found.push(String::from_utf8_lossy(string).into_owned());
            }
            rest = &rest[length..];
        }
        found
    }

    pub fn set_integer(&mut self, key: &str, value: i64) {
        self.0.insert(key.into(), format!("i{value}e").into_bytes());
    }

    pub fn set_string(&mut self, key: &str, value: impl AsRef<[u8]>) {
        self.0.insert(key.into(), encode_string(value.as_ref()));
    }

    pub fn set_strings<'a>(&mut self, key: &str, values: impl IntoIterator<Item = &'a str>) {
        let items: Vec<u8> = values.into_iter().flat_map(|value| encode_string(value.as_bytes())).collect();
        self.0.insert(key.into(), [b"l", &items[..], b"e"].concat());
    }

    pub fn set_dictionaries(&mut self, key: &str, values: impl IntoIterator<Item = Self>) {
        let items: Vec<u8> = values.into_iter().flat_map(|value| value.encode()).collect();
        self.0.insert(key.into(), [b"l", &items[..], b"e"].concat());
    }

    /// Moves an entry to another dictionary, if it exists.
    pub fn move_to(&mut self, other: &mut Self, key: &str) {
        if let Some((key, value)) = self.0.remove_entry(key.as_bytes()) {
            other.0.insert(key, value);
        }
    }
}

fn encode_string(bytes: &[u8]) -> Vec<u8> {
    [format!("{}:", bytes.len()).as_bytes(), bytes].concat()
}

fn split_string(bytes: &[u8]) -> Result<(&[u8], &[u8]), BencodeError> {
    let colon = bytes.iter().position(|&byte| byte == b':').ok_or(BencodeError("expected a string"))?;
    let digits = std::str::from_utf8(&bytes[..colon]).ok().filter(|digits| digits.bytes().all(|b| b.is_ascii_digit()));
    let length: usize = digits.and_then(|digits| digits.parse().ok()).ok_or(BencodeError("bad string length"))?;
    bytes[colon + 1..].split_at_checked(length).ok_or(BencodeError("unexpected end"))
}

/// The length of the value at the start of `bytes`. It loops instead of recursing, so nesting in a
/// hostile file cannot exhaust the stack.
fn value_length(bytes: &[u8]) -> Result<usize, BencodeError> {
    let mut rest = bytes;
    let mut depth = 0_usize;
    loop {
        rest = match rest.first() {
            Some(b'l' | b'd') => {
                depth += 1;
                &rest[1..]
            }
            Some(b'e') if depth > 0 => {
                depth -= 1;
                &rest[1..]
            }
            Some(b'i') => {
                let end = rest.iter().position(|&byte| byte == b'e').ok_or(BencodeError("unterminated integer"))?;
                &rest[end + 1..]
            }
            Some(_) => split_string(rest)?.1,
            None => return Err(BencodeError("unexpected end")),
        };
        if depth == 0 {
            return Ok(bytes.len() - rest.len());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Dictionary;

    #[test]
    fn untouched_values_keep_their_bytes() {
        // The inner dictionary is out of order, which a decoder would repair.
        let source = b"d1:ai-5e4:infod1:zi1e1:ai2ee4:listl1:xi3e2:yzee";
        let mut dictionary = Dictionary::parse(source).unwrap();
        assert_eq!(dictionary.encode(), source);
        assert_eq!(dictionary.integer("a"), Some(-5));
        assert_eq!(dictionary.strings("list"), ["x", "yz"]);
        dictionary.set_string("b", "\u{e9}");
        dictionary.set_strings("list", []);
        let mut info = Dictionary::default();
        dictionary.move_to(&mut info, "info");
        assert_eq!(info.encode(), b"d4:infod1:zi1e1:ai2eee");
        assert_eq!(dictionary.encode(), "d1:ai-5e1:b2:\u{e9}4:listlee".as_bytes());
    }

    #[test]
    fn damaged_input_is_refused() {
        for bytes in
            [&b""[..], b"i1e", b"d", b"d1:a", b"d1:ai1", b"d1:a5:xe", b"d1:al", b"d-1:ae", b"d99999999999999999999:"]
        {
            assert!(Dictionary::parse(bytes).is_err(), "{bytes:?}");
        }
        assert!(Dictionary::parse(&[&b"d1:a"[..], &vec![b'l'; 1 << 20]].concat()).is_err());
    }
}
