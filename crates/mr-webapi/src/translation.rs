//! Translates the files of the WebUI. Ported from `translateDocument` in upstream's `webapplication.cpp`.

use std::fs;

use mr_config::{Utf8Path, Utf8PathBuf};
use mr_linguist::{Catalogue, fallbacks};

use crate::files::Root;
use crate::languages::LANGUAGES;

mod embedded {
    include!(concat!(env!("OUT_DIR"), "/catalogues.rs"));
}

pub fn load(root: &Root, locale: &str) -> Option<Catalogue> {
    match root {
        Root::Embedded => embedded::CATALOGUES.load(locale),
        Root::Folder(folder) => fallbacks(locale).find_map(|name| from_folder(folder, name)),
    }
}

/// An alternative WebUI brings its translations as `.qm` files.
fn from_folder(folder: &Utf8Path, language: &str) -> Option<Catalogue> {
    let path = folder.join(format!("translations/webui_{language}"));
    let with_extension = Utf8PathBuf::from(format!("{path}.qm"));
    Catalogue::from_qm(&fs::read(with_extension).or_else(|_| fs::read(path)).ok()?)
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
        let translation = catalogue.and_then(|catalogue| catalogue.get(context, source, "")).unwrap_or(source);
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
