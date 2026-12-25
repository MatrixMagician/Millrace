//! Reads `.qm` files, which Qt's `lrelease` makes from `.ts` files.

use std::collections::HashMap;

use crate::{Catalogue, key};

const MAGIC: [u8; 16] = *b"\x3c\xb8\x64\x18\xca\xef\x9c\x95\xcd\x21\x1c\xbf\x60\xa1\xbd\xdd";
const HASHES: u8 = 0x42;
const MESSAGES: u8 = 0x69;
const PLURAL_RULES: u8 = 0x88;

impl Catalogue {
    pub fn from_qm(bytes: &[u8]) -> Option<Self> {
        let mut rest = Reader(bytes.strip_prefix(&MAGIC)?);
        let (mut hashes, mut messages, mut plural_rules) = (&[][..], &[][..], &[][..]);
        while let Some(tag) = rest.byte() {
            let section = rest.block()?;
            match tag {
                HASHES => hashes = section,
                MESSAGES => messages = section,
                PLURAL_RULES => plural_rules = section,
                _ => {}
            }
        }
        let mut found = HashMap::new();
        for entry in hashes.as_chunks::<8>().0 {
            let offset = usize::try_from(Reader(&entry[4..]).number()?).ok()?;
            if let Some((key, translations)) = parse_message(messages.get(offset..)?) {
                found.insert(key, translations);
            }
        }
        Some(Self { messages: found, plural_rules: plural_rules.to_vec() })
    }
}

/// `None` for a message without a translation.
fn parse_message(bytes: &[u8]) -> Option<(String, Vec<String>)> {
    let mut rest = Reader(bytes);
    let (mut context, mut source) = (None::<String>, None::<String>);
    let (mut comment, mut translations) = (String::new(), Vec::new());
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    loop {
        match rest.byte()? {
            1 if translations.is_empty() => return None,
            1 => return Some((key(&context?, &source?, &comment), translations)),
            3 => {
                let units: Vec<u16> =
                    rest.block()?.as_chunks().0.iter().map(|unit| u16::from_be_bytes(*unit)).collect();
                translations.push(String::from_utf16_lossy(&units));
            }
            5 => {
                rest.number()?;
            }
            6 => source = Some(text(rest.block()?)),
            7 => context = Some(text(rest.block()?)),
            8 => comment = text(rest.block()?),
            _ => return None,
        }
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn byte(&mut self) -> Option<u8> {
        let (&byte, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(byte)
    }

    fn number(&mut self) -> Option<u32> {
        let (number, rest) = self.0.split_first_chunk()?;
        self.0 = rest;
        Some(u32::from_be_bytes(*number))
    }

    /// Bytes behind their length.
    fn block(&mut self) -> Option<&'a [u8]> {
        let length = usize::try_from(self.number()?).ok()?;
        let (block, rest) = self.0.split_at_checked(length)?;
        self.0 = rest;
        Some(block)
    }
}
