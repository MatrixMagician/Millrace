//! Embeds the files of upstream's WebUI and turns its `.ts` files into catalogues.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::{env, fs};

use anyhow::Result;

fn main() -> Result<()> {
    let www = Path::new(&env::var("CARGO_MANIFEST_DIR")?).join("../../vendor/upstream/src/webui/www").canonicalize()?;
    let out = PathBuf::from(env::var("OUT_DIR")?);
    println!("cargo::rerun-if-changed={}", www.display());
    fs::write(out.join("www.rs"), files(&www)?)?;
    mr_linguist::convert(&www.join("translations"), "webui_translations.qrc", &out)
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
