//! Turns upstream's `.ts` files into catalogues.

use std::path::{Path, PathBuf};
use std::{env, fs};

use anyhow::{Context, Result};
use mr_linguist::Catalogue;

/// Upstream's window has these from Qt, whose translations are not part of it. Its WebUI translates them itself.
const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

fn main() -> Result<()> {
    let upstream = Path::new(&env::var("CARGO_MANIFEST_DIR")?).join("../../vendor/upstream/src").canonicalize()?;
    let (lang, web) = (upstream.join("lang"), upstream.join("webui/www/translations"));
    println!("cargo::rerun-if-changed={}", lang.display());
    println!("cargo::rerun-if-changed={}", web.display());
    mr_linguist::convert_with(&lang, "lang.qrc", &PathBuf::from(env::var("OUT_DIR")?), |language, catalogue| {
        let file = web.join(format!("webui_{language}.ts"));
        let xml = fs::read_to_string(&file).with_context(|| file.display().to_string())?;
        let web = Catalogue::from_ts(&xml)?;
        DAYS.iter().for_each(|day| catalogue.copy_from(&web, "HttpServer", day));
        Ok(())
    })
}
