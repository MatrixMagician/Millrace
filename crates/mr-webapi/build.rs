//! Embeds the files of upstream's WebUI and turns its `.ts` files into catalogues.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::{env, fs};

use anyhow::{Context, Result, bail};
use flate2::Compression;
use flate2::write::ZlibEncoder;
use quick_xml::Reader;
use quick_xml::events::Event;

fn main() -> Result<()> {
    let www = Path::new(&env::var("CARGO_MANIFEST_DIR")?).join("../../vendor/upstream/src/webui/www").canonicalize()?;
    let out = PathBuf::from(env::var("OUT_DIR")?);
    println!("cargo::rerun-if-changed={}", www.display());
    fs::write(out.join("www.rs"), files(&www)?)?;
    catalogues(&www.join("translations"), &out)
}

/// The program serves the files that upstream lists, and no others.
fn files(www: &Path) -> Result<String> {
    let mut names = listed(&www.join("webui.qrc"))?;
    names.sort();
    let mut code = String::from("/// Sorted by name.\npub static FILES: &[(&str, &[u8])] = &[\n");
    for name in names {
        writeln!(code, "({name:?}, include_bytes!({:?})),", www.join(&name))?;
    }
    Ok(code + "];\n")
}

fn listed(resources: &Path) -> Result<Vec<String>> {
    let text = fs::read_to_string(resources)?;
    Ok(text.split("<file>").skip(1).filter_map(|rest| Some(rest.split_once("</file>")?.0.to_owned())).collect())
}

/// Every language translates the same texts, so `keys.z` holds these once. `<language>.z` holds the
/// translations in the same order, empty where there is none.
fn catalogues(directory: &Path, out: &Path) -> Result<()> {
    let mut languages = BTreeMap::new();
    for name in listed(&directory.join("webui_translations.qrc"))? {
        let language = name.trim_start_matches("webui_").trim_end_matches(".qm").to_owned();
        let source = directory.join(format!("webui_{language}.ts"));
        let messages = messages(&source).with_context(|| source.display().to_string())?;
        languages.insert(language, messages);
    }
    let mut keys: Vec<&Key> = languages.values().flat_map(HashMap::keys).collect();
    keys.sort();
    keys.dedup();
    pack(&out.join("keys.z"), keys.iter().flat_map(|key| [key.context.as_str(), &key.source]))?;
    let mut code = String::from("pub static CATALOGUES: &[(&str, &[u8])] = &[\n");
    for (language, messages) in &languages {
        let file = out.join(format!("{language}.z"));
        pack(&file, keys.iter().map(|&key| messages.get(key).map_or("", String::as_str)))?;
        writeln!(code, "({language:?}, include_bytes!({file:?})),")?;
    }
    fs::write(out.join("catalogues.rs"), code + "];\n")?;
    Ok(())
}

fn pack<'a>(file: &Path, texts: impl Iterator<Item = &'a str>) -> Result<()> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::best());
    for text in texts {
        encoder.write_all(text.as_bytes())?;
        encoder.write_all(b"\0")?;
    }
    fs::write(file, encoder.finish()?)?;
    Ok(())
}

#[derive(Clone, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct Key {
    context: String,
    source: String,
}

/// Keeps what `lrelease` keeps: unfinished translations too, but none of texts that are gone. The
/// WebUI asks without a comment, so the first of several messages that differ in it wins.
fn messages(file: &Path) -> Result<HashMap<Key, String>> {
    let xml = fs::read_to_string(file)?;
    let mut reader = Reader::from_str(&xml);
    let mut messages = HashMap::new();
    let (mut key, mut text, mut is_gone) = (Key::default(), String::new(), false);
    loop {
        match reader.read_event()? {
            Event::Start(tag) => {
                text.clear();
                if tag.name().as_ref() == "translation" {
                    let kind = tag.try_get_attribute("type")?.map(|kind| kind.value.into_owned());
                    is_gone = matches!(kind.as_deref(), Some("vanished" | "obsolete"));
                }
            }
            Event::Text(part) => text += part.as_ref(),
            Event::GeneralRef(name) => text.push(match name.as_ref() {
                "lt" => '<',
                "gt" => '>',
                "amp" => '&',
                "quot" => '"',
                "apos" => '\'',
                other => name.resolve_char_ref()?.with_context(|| format!("unknown entity {other}"))?,
            }),
            Event::End(tag) => match tag.name().as_ref() {
                "name" => key.context.clone_from(&text),
                "source" => key.source.clone_from(&text),
                "translation" if !is_gone && !text.is_empty() => {
                    messages.entry(key.clone()).or_insert_with(|| text.clone());
                }
                "numerusform" => bail!("the WebUI has no plural forms"),
                _ => {}
            },
            Event::Eof => return Ok(messages),
            _ => {}
        }
    }
}
