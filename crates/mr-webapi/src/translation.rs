//! Translates the files of the WebUI. Ported from `translateDocument` in upstream's `webapplication.cpp`.

use std::collections::HashMap;
use std::fs;
use std::io::Read;

use flate2::read::ZlibDecoder;
use mr_config::{Utf8Path, Utf8PathBuf};

use crate::files::Root;
use crate::languages::LANGUAGES;

mod embedded {
    include!(concat!(env!("OUT_DIR"), "/catalogues.rs"));
    pub static KEYS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/keys.z"));
}

/// Translations by context and source text.
#[derive(Debug, Default)]
pub struct Catalogue(HashMap<(String, String), String>);

impl Catalogue {
    /// Falls back from `de_DE` to `de`, as `QTranslator::load` does.
    pub fn load(root: &Root, locale: &str) -> Option<Self> {
        let mut name = locale;
        loop {
            let found = match root {
                Root::Embedded => Self::embedded(name),
                Root::Folder(folder) => Self::from_folder(folder, name),
            };
            if found.is_some() {
                return found;
            }
            name = &name[..name.rfind(['_', '.'])?];
        }
    }

    fn embedded(language: &str) -> Option<Self> {
        let (_, translations) = embedded::CATALOGUES.iter().find(|(name, _)| *name == language)?;
        let (keys, translations) = (unpack(embedded::KEYS)?, unpack(translations)?);
        let mut keys = keys.split('\0');
        let mut catalogue = HashMap::new();
        for translation in translations.split('\0') {
            let (Some(context), Some(source)) = (keys.next(), keys.next()) else {
                break;
            };
            if !translation.is_empty() {
                catalogue.insert((context.to_owned(), source.to_owned()), translation.to_owned());
            }
        }
        Some(Self(catalogue))
    }

    fn from_folder(folder: &Utf8Path, language: &str) -> Option<Self> {
        let path = folder.join(format!("translations/webui_{language}"));
        let with_extension = Utf8PathBuf::from(format!("{path}.qm"));
        let bytes = fs::read(with_extension).or_else(|_| fs::read(path)).ok()?;
        parse_qm(&bytes).map(Self)
    }

    fn get(&self, context: &str, source: &str) -> Option<&str> {
        self.0.get(&(context.to_owned(), source.to_owned())).map(String::as_str).filter(|text| !text.is_empty())
    }
}

fn unpack(bytes: &[u8]) -> Option<String> {
    let mut text = String::new();
    ZlibDecoder::new(bytes).read_to_string(&mut text).ok()?;
    Some(text)
}

/// Reads the messages of a `.qm` file, the form in which an alternative WebUI brings its translations.
fn parse_qm(bytes: &[u8]) -> Option<HashMap<(String, String), String>> {
    const MAGIC: [u8; 16] = *b"\x3c\xb8\x64\x18\xca\xef\x9c\x95\xcd\x21\x1c\xbf\x60\xa1\xbd\xdd";
    const HASHES: u8 = 0x42;
    const MESSAGES: u8 = 0x69;

    let mut rest = Reader(bytes.strip_prefix(&MAGIC)?);
    let (mut hashes, mut messages) = (&[][..], &[][..]);
    while let Some(tag) = rest.byte() {
        let section = rest.block()?;
        match tag {
            HASHES => hashes = section,
            MESSAGES => messages = section,
            _ => {}
        }
    }
    let mut catalogue = HashMap::new();
    for entry in hashes.as_chunks::<8>().0 {
        let offset = usize::try_from(Reader(&entry[4..]).number()?).ok()?;
        if let Some((key, translation)) = parse_message(messages.get(offset..)?) {
            catalogue.insert(key, translation);
        }
    }
    Some(catalogue)
}

/// `None` for a message without a translation, and for one with a comment. Two messages that differ only
/// in it are rare, and the first of them is stored without.
fn parse_message(bytes: &[u8]) -> Option<((String, String), String)> {
    let mut rest = Reader(bytes);
    let (mut context, mut source, mut translation) = (None, None, None);
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    loop {
        match rest.byte()? {
            1 => return Some(((context?, source?), translation?)),
            3 => {
                let units: Vec<u16> =
                    rest.block()?.as_chunks().0.iter().map(|unit| u16::from_be_bytes(*unit)).collect();
                // Later ones are plural forms.
                translation.get_or_insert_with(|| String::from_utf16_lossy(&units));
            }
            5 => {
                rest.number()?;
            }
            6 => source = Some(text(rest.block()?)),
            7 => context = Some(text(rest.block()?)),
            8 if !rest.block()?.is_empty() => return None,
            8 => {}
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

/// The options of the menu that selects a language.
pub fn language_options() -> String {
    let options = LANGUAGES.iter().map(|(code, name)| format!("<option value=\"{code}\">{name}</option>"));
    options.collect::<Vec<_>>().join("\n")
}

/// Replaces every `QBT_TR(source)QBT_TR[CONTEXT=context]` with its translation.
pub fn translate(document: &str, catalogue: Option<&Catalogue>) -> String {
    const START: &str = "QBT_TR(";
    let mut output = String::with_capacity(document.len());
    let mut rest = document;
    while let Some(start) = rest.find(START) {
        output += &rest[..start];
        let Some((source, context, after)) = split_marked(&rest[start + START.len()..]) else {
            output += START;
            rest = &rest[start + START.len()..];
            continue;
        };
        let translation = catalogue.and_then(|catalogue| catalogue.get(context, source)).unwrap_or(source);
        // Many of the texts end up in attributes.
        output += &translation.replace('"', "&#34;");
        rest = after;
    }
    output + rest
}

/// Source, context and the rest of the document.
fn split_marked(text: &str) -> Option<(&str, &str, &str)> {
    let (source, rest) = text.split_once(")QBT_TR")?;
    let (context, rest) = rest.strip_prefix("[CONTEXT=")?.split_once(']')?;
    let is_name = context.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && context.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    (is_name && !source.is_empty()).then_some((source, context, rest))
}

/// The locale of the system in Qt's form, such as `de_DE`, or `C`.
pub fn system_locale() -> String {
    let variables = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().filter_map(|name| std::env::var(name).ok());
    let value = variables.into_iter().find(|value| !value.is_empty()).unwrap_or_default();
    let name = value.split(['.', '@']).next().unwrap_or_default();
    if name.is_empty() || name == "POSIX" { "C".to_owned() } else { name.to_owned() }
}
