//! Turns upstream's `.ts` files into catalogues.

use std::env;
use std::path::{Path, PathBuf};

use anyhow::Result;

fn main() -> Result<()> {
    let lang = Path::new(&env::var("CARGO_MANIFEST_DIR")?).join("../../vendor/upstream/src/lang").canonicalize()?;
    println!("cargo::rerun-if-changed={}", lang.display());
    mr_linguist::convert(&lang, "lang.qrc", &PathBuf::from(env::var("OUT_DIR")?))
}
