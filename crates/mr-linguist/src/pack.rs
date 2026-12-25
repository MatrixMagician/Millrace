//! The form in which the programs carry their catalogues.
//!
//! Every language translates nearly the same texts, so `keys.z` holds these once. `<language>.z` holds the
//! translations in the same order, empty where there is none.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::io::{Read, Write as _};
use std::path::Path;

use anyhow::{Context, Result};
use flate2::Compression;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;

use crate::{Catalogue, fallbacks, key};

/// Between the plural forms of one text.
const NEXT_FORM: char = '\x01';

/// The catalogues in a program.
pub struct Embedded {
    pub keys: &'static [u8],
    /// Name, plural rules and translations of each.
    pub languages: &'static [(&'static str, &'static [u8], &'static [u8])],
}

impl Embedded {
    /// The catalogue for a locale such as `de_DE`.
    pub fn load(&self, locale: &str) -> Option<Catalogue> {
        fallbacks(locale).find_map(|name| {
            let (_, plural_rules, translations) = self.languages.iter().find(|(language, ..)| *language == name)?;
            unpack(self.keys, translations, plural_rules)
        })
    }
}

/// Converts the `.ts` files that the resource file `list` in `directory` names. Writes `catalogues.rs` to `out`, with
/// an [`Embedded`] named `CATALOGUES`.
pub fn convert(directory: &Path, list: &str, out: &Path) -> Result<()> {
    convert_with(directory, list, out, |_, _| Ok(()))
}

/// As [`convert`]. `change` gets every language with its catalogue before that is written.
pub fn convert_with(
    directory: &Path,
    list: &str,
    out: &Path,
    change: impl Fn(&str, &mut Catalogue) -> Result<()>,
) -> Result<()> {
    let list = fs::read_to_string(directory.join(list))?;
    let mut catalogues = BTreeMap::new();
    for (name, _) in list.split("<file>").skip(1).filter_map(|rest| rest.split_once(".qm</file>")) {
        let file = directory.join(format!("{name}.ts"));
        let read = || Catalogue::from_ts(&fs::read_to_string(&file)?);
        let mut catalogue = read().with_context(|| file.display().to_string())?;
        let language = name.split_once('_').context("the name of a file has no language")?.1;
        change(language, &mut catalogue)?;
        catalogues.insert(language, catalogue);
    }

    let keys: BTreeSet<&str> =
        catalogues.values().flat_map(|catalogue| catalogue.messages.keys()).map(String::as_str).collect();
    fs::write(out.join("keys.z"), pack(keys.iter().copied())?)?;
    let mut code = format!(
        "pub static CATALOGUES: mr_linguist::Embedded = mr_linguist::Embedded {{\n\
         keys: include_bytes!({:?}),\nlanguages: &[\n",
        out.join("keys.z")
    );
    for (language, catalogue) in &catalogues {
        let file = out.join(format!("{language}.z"));
        fs::write(&file, pack_translations(catalogue, &keys)?)?;
        writeln!(code, "({language:?}, &{:?}, include_bytes!({file:?})),", catalogue.plural_rules)?;
    }
    fs::write(out.join("catalogues.rs"), code + "]};\n")?;
    Ok(())
}

fn pack_translations(catalogue: &Catalogue, keys: &BTreeSet<&str>) -> Result<Vec<u8>> {
    let joined =
        |key: &&str| catalogue.messages.get(*key).map_or(String::new(), |forms| forms.join(&NEXT_FORM.to_string()));
    pack(keys.iter().map(joined))
}

fn pack(texts: impl Iterator<Item = impl AsRef<str>>) -> Result<Vec<u8>> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::best());
    for text in texts {
        encoder.write_all(text.as_ref().as_bytes())?;
        encoder.write_all(b"\0")?;
    }
    Ok(encoder.finish()?)
}

fn unpack(keys: &[u8], translations: &[u8], plural_rules: &[u8]) -> Option<Catalogue> {
    let (keys, translations) = (inflate(keys)?, inflate(translations)?);
    let mut keys = keys.split('\0');
    let mut catalogue = Catalogue { plural_rules: plural_rules.to_vec(), ..Catalogue::default() };
    for forms in translations.split('\0') {
        let (Some(context), Some(source), Some(comment)) = (keys.next(), keys.next(), keys.next()) else {
            break;
        };
        if !forms.is_empty() {
            let forms = forms.split(NEXT_FORM).map(str::to_owned).collect();
            catalogue.messages.insert(key(context, source, comment), forms);
        }
    }
    Some(catalogue)
}

fn inflate(bytes: &[u8]) -> Option<String> {
    let mut text = String::new();
    ZlibDecoder::new(bytes).read_to_string(&mut text).ok()?;
    Some(text)
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs;
    use std::path::Path;

    use serde::Deserialize;
    use sha2::{Digest, Sha256};

    use super::{pack, pack_translations, unpack};
    use crate::Catalogue;

    #[derive(Deserialize)]
    struct Reference {
        messages: usize,
        plural_rules: Vec<u8>,
        sha256: String,
    }

    /// `cargo xtask record-translations` records what Qt's `lrelease` makes of the same files.
    #[test]
    fn every_file_becomes_what_lrelease_makes_of_it() {
        let references: BTreeMap<String, Reference> =
            serde_json::from_str(include_str!("../testdata/lrelease.json")).unwrap();
        let upstream = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vendor/upstream/src");
        let mut seen = 0;
        for folder in ["lang", "webui/www/translations"] {
            for entry in fs::read_dir(upstream.join(folder)).unwrap() {
                let path = entry.unwrap().path();
                if path.extension().is_none_or(|extension| extension != "ts") {
                    continue;
                }
                let name = path.file_stem().unwrap().to_str().unwrap();
                let catalogue = Catalogue::from_ts(&fs::read_to_string(&path).unwrap()).unwrap();
                // Also through the form in which the programs carry it.
                let keys: BTreeSet<&str> = catalogue.messages.keys().map(String::as_str).collect();
                let packed = pack_translations(&catalogue, &keys).unwrap();
                let unpacked = unpack(&pack(keys.iter()).unwrap(), &packed, catalogue.plural_rules()).unwrap();
                let reference = &references[name];
                for catalogue in [catalogue, unpacked] {
                    assert_eq!(catalogue.plural_rules(), reference.plural_rules, "{name}");
                    assert_eq!(catalogue.len(), reference.messages, "{name}");
                    let hash = Sha256::digest(catalogue.listing());
                    let hash: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
                    assert_eq!(hash, reference.sha256, "{name}");
                }
                seen += 1;
            }
        }
        assert_eq!((seen, references.len()), (122, 122));
    }
}
