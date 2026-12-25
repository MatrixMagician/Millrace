//! Records what Qt's `lrelease` makes of upstream's translations, for the tests of `mr-linguist`.

use std::fs;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use mr_linguist::Catalogue;
use serde_json::{Map, json};
use sha2::{Digest, Sha256};

use crate::upstream::repo_root;

const RECORDING: &str = "crates/mr-linguist/testdata/lrelease.json";

/// Reads every `.qm` file in `folder`.
pub fn record(folder: &Path) -> Result<()> {
    let mut recording = Map::new();
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        if path.extension().is_none_or(|extension| extension != "qm") {
            continue;
        }
        let name = path.file_stem().and_then(|name| name.to_str()).context("a name is not UTF-8")?;
        let catalogue = Catalogue::from_qm(&fs::read(&path)?).with_context(|| format!("{name}.qm is damaged"))?;
        let hash: String = Sha256::digest(catalogue.listing()).iter().map(|byte| format!("{byte:02x}")).collect();
        let rules = catalogue.plural_rules();
        recording.insert(name.to_owned(), json!({"messages": catalogue.len(), "plural_rules": rules, "sha256": hash}));
    }
    ensure!(!recording.is_empty(), "{} has no .qm files", folder.display());
    recording.sort_keys();
    let lines: Vec<_> = recording.iter().map(|(name, reference)| format!("{}: {reference}", json!(name))).collect();
    fs::write(repo_root().join(RECORDING), format!("{{\n{}\n}}\n", lines.join(",\n")))?;
    println!("{} files recorded", recording.len());
    Ok(())
}
