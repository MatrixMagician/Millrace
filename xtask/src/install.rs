//! Puts the programs and their files where a distribution expects them. Adapted from upstream's `dist/unix`.

use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use clap::ValueEnum;
use walkdir::WalkDir;

use crate::upstream::repo_root;

const ID: &str = "org.millrace.Millrace";

#[derive(Clone, Copy, PartialEq, ValueEnum)]
pub enum Program {
    Millrace,
    MillraceNox,
}

impl Program {
    const ALL: [Self; 2] = [Self::Millrace, Self::MillraceNox];

    fn name(self) -> &'static str {
        match self {
            Self::Millrace => "millrace",
            Self::MillraceNox => "millrace-nox",
        }
    }
}

pub struct Places {
    /// Where the files are once the package is installed.
    pub prefix: PathBuf,
    /// Stands before every path while a package is made, and is not known to the installed files.
    pub destdir: Option<PathBuf>,
    /// The folder with the built programs.
    pub binaries: PathBuf,
    /// The program to install, with only the files it needs. Both if there is none.
    pub only: Option<Program>,
}

pub fn run(places: &Places) -> Result<()> {
    ensure!(places.prefix.is_absolute(), "the prefix has to be an absolute path");
    let root = match &places.destdir {
        Some(destdir) => destdir.join(places.prefix.strip_prefix("/")?),
        None => places.prefix.clone(),
    };
    let dist = repo_root().join("dist");
    let share = root.join("share");

    for program in Program::ALL.into_iter().filter(|program| places.only.is_none_or(|only| only == *program)) {
        let name = program.name();
        let built = places.binaries.join(name);
        ensure!(built.is_file(), "{} is missing. Run `cargo build --release --workspace` first.", built.display());
        write(&root.join("bin").join(name), &fs::read(built)?, 0o755)?;
        let page = format!("{name}.1");
        copy(&dist.join("man").join(&page), &share.join("man/man1").join(&page))?;
        copy(&dist.join("man/ru").join(&page), &share.join("man/ru/man1").join(&page))?;
        match program {
            Program::Millrace => {
                metainfo(&dist, &share, ID)?;
                let entry = format!("{ID}.desktop");
                copy(&dist.join(&entry), &share.join("applications").join(&entry))?;
                icons(&share.join("icons/hicolor"))?;
            }
            Program::MillraceNox => {
                metainfo(&dist, &share, &format!("{ID}-nox"))?;
                let unit = fs::read_to_string(dist.join("millrace-nox@.service.in"))?;
                let binaries = places.prefix.join("bin");
                let unit = unit.replace("@BINDIR@", binaries.to_str().context("the prefix is not UTF-8")?);
                write(&root.join("lib/systemd/system/millrace-nox@.service"), unit.as_bytes(), 0o644)?;
            }
        }
    }
    Ok(())
}

fn metainfo(dist: &Path, share: &Path, id: &str) -> Result<()> {
    let name = format!("{id}.metainfo.xml");
    copy(&dist.join(&name), &share.join("metainfo").join(&name))
}

/// The tray draws its own picture, so only the icons of the program are needed.
fn icons(target: &Path) -> Result<()> {
    let source = repo_root().join("vendor/upstream/dist/unix/menuicons");
    for found in WalkDir::new(&source) {
        let found = found?;
        let path = found.path();
        if path.file_stem().is_some_and(|name| name == "qbittorrent") {
            let folder = path.strip_prefix(&source)?.parent().context("an icon is in a folder")?;
            let extension = path.extension().and_then(|extension| extension.to_str()).context("an icon has a type")?;
            copy(path, &target.join(folder).join(format!("{ID}.{extension}")))?;
        }
    }
    Ok(())
}

fn copy(from: &Path, to: &Path) -> Result<()> {
    write(to, &fs::read(from).with_context(|| from.display().to_string())?, 0o644)
}

fn write(path: &Path, data: &[u8], mode: u32) -> Result<()> {
    fs::create_dir_all(path.parent().context("a file is in a folder")?)?;
    // A program that runs cannot be written to, but its name can go to a new file.
    if path.exists() {
        fs::remove_file(path)?;
    }
    fs::write(path, data).with_context(|| path.display().to_string())?;
    // The umask of the user must not decide who can read the files.
    Ok(fs::set_permissions(path, Permissions::from_mode(mode))?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(path: &Path) -> String {
        fs::read_to_string(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
    }

    #[test]
    fn a_package_has_every_file_and_no_trace_of_the_folder_it_was_made_in() {
        let folder = tempfile::tempdir().unwrap();
        let binaries = folder.path().join("built");
        fs::create_dir(&binaries).unwrap();
        for program in Program::ALL.map(Program::name) {
            fs::write(binaries.join(program), program).unwrap();
        }
        let destdir = folder.path().join("package");
        let places = Places { prefix: "/usr".into(), destdir: Some(destdir.clone()), binaries, only: None };
        run(&places).unwrap();
        // A second time replaces the files.
        run(&places).unwrap();

        let root = destdir.join("usr");
        let mode = |path: &str| fs::metadata(root.join(path)).unwrap().permissions().mode() & 0o777;
        for program in Program::ALL.map(Program::name) {
            assert_eq!(text(&root.join("bin").join(program)), program);
            assert_eq!(mode(&format!("bin/{program}")), 0o755);
            assert_eq!(mode(&format!("share/man/man1/{program}.1")), 0o644);
            assert!(root.join(format!("share/man/ru/man1/{program}.1")).is_file());
        }
        let unit = text(&root.join("lib/systemd/system/millrace-nox@.service"));
        assert!(unit.contains("\nExecStart=/usr/bin/millrace-nox\n") && !unit.contains('@'), "{unit}");

        let entry = text(&root.join("share/applications/org.millrace.Millrace.desktop"));
        let icon = entry.lines().find_map(|line| line.strip_prefix("Icon=")).unwrap();
        for size in ["16x16", "48x48", "128x128"] {
            assert!(root.join(format!("share/icons/hicolor/{size}/apps/{icon}.png")).is_file(), "{size}");
        }
        assert!(root.join(format!("share/icons/hicolor/scalable/apps/{icon}.svg")).is_file());
        let info = text(&root.join("share/metainfo/org.millrace.Millrace.metainfo.xml"));
        assert!(info.contains("<launchable type=\"desktop-id\">org.millrace.Millrace.desktop</launchable>"));
        assert!(root.join("share/metainfo/org.millrace.Millrace-nox.metainfo.xml").is_file());

        for file in WalkDir::new(&root) {
            let name = file.unwrap().path().strip_prefix(&root).unwrap().display().to_string();
            assert!(!name.to_lowercase().contains("qbittorrent"), "{name}");
        }
    }

    #[test]
    fn one_program_can_be_installed_without_the_other() {
        for (program, other_files) in [
            (Program::Millrace, ["nox", ".service"].as_slice()),
            (Program::MillraceNox, &["bin/millrace", "millrace.1", ".desktop", "Millrace.metainfo", "icons"]),
        ] {
            let folder = tempfile::tempdir().unwrap();
            // The other one does not even have to exist.
            fs::write(folder.path().join(program.name()), "").unwrap();
            let root = folder.path().join("usr");
            let places =
                Places { prefix: root.clone(), destdir: None, binaries: folder.path().into(), only: Some(program) };
            run(&places).unwrap();
            let files = WalkDir::new(&root).into_iter().map(|file| file.unwrap());
            let files: Vec<_> = files.filter(|file| file.file_type().is_file()).collect();
            assert!(files.iter().any(|file| file.path() == root.join("bin").join(program.name())));
            for file in files {
                let name = file.path().strip_prefix(&root).unwrap().display().to_string();
                let is_other = |part: &&str| name.contains(*part) && name != format!("bin/{}", program.name());
                assert!(!other_files.iter().any(is_other), "{name}");
            }
        }
    }

    #[test]
    fn a_program_that_was_not_built_is_named() {
        let folder = tempfile::tempdir().unwrap();
        let binaries = folder.path().into();
        let places = Places { prefix: folder.path().join("usr"), destdir: None, binaries, only: None };
        let error = run(&places).unwrap_err().to_string();
        assert!(error.contains("/millrace is missing"), "{error}");
    }
}
