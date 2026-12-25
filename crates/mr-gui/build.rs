//! Packs upstream's icons into one resource file for GTK, and tells the program which Rust compiles it.

use std::error::Error;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

fn main() -> Result<(), Box<dyn Error>> {
    let version = Command::new(env::var("RUSTC")?).arg("--version").output()?;
    let version = String::from_utf8(version.stdout)?;
    // `rustc 1.88.0 (6b00bc388 2025-06-23)`
    let version = version.split(' ').nth(1).ok_or("rustc has no version")?;
    println!("cargo::rustc-env=MILLRACE_RUST_VERSION={version}");

    let icons = Path::new(&env::var("CARGO_MANIFEST_DIR")?).join("../../vendor/upstream/src/icons").canonicalize()?;
    let out = PathBuf::from(env::var("OUT_DIR")?);
    println!("cargo::rerun-if-changed={}", icons.display());

    // A prefix keeps an icon of the desktop's theme with the same name from taking its place.
    let mut files = String::new();
    for (folder, prefix) in [("", "mr-"), ("flags/", "mr-flag-")] {
        let mut names = Vec::new();
        for entry in fs::read_dir(icons.join(folder))? {
            names.push(entry?.file_name().into_string().map_err(|name| format!("bad file name {name:?}"))?);
        }
        names.sort();
        for name in names.iter().filter(|name| name.ends_with(".svg")) {
            writeln!(files, "<file alias=\"scalable/actions/{prefix}{name}\">{folder}{name}</file>")?;
        }
    }
    let list = out.join("icons.gresource.xml");
    let prefix = "/org/millrace/Millrace/icons";
    fs::write(&list, format!("<gresources><gresource prefix=\"{prefix}\">\n{files}</gresource></gresources>\n"))?;

    let status = Command::new("glib-compile-resources")
        .arg("--sourcedir")
        .arg(&icons)
        .arg("--target")
        .arg(out.join("icons.gresource"))
        .arg(&list)
        .status()
        .map_err(|error| format!("cannot run glib-compile-resources: {error}"))?;
    if status.success() { Ok(()) } else { Err("glib-compile-resources failed".into()) }
}
