//! The files of the WebUI, from the program itself or from a folder of the user.
//! Ported from `sendWebUIFile` and `sendFile` in upstream's `webapplication.cpp`.

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::sync::{Mutex, PoisonError};
use std::time::SystemTime;

use hyper::body::Bytes;
use mr_config::{Utf8Path, Utf8PathBuf};

use crate::http::describe;
use crate::mime;
use crate::translation::{Catalogue, language_options, translate};

mod embedded {
    include!(concat!(env!("OUT_DIR"), "/www.rs"));
}

const INDEX: &str = "index.html";
const MAX_SIZE: u64 = 10 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Root {
    Embedded,
    Folder(Utf8PathBuf),
}

#[derive(Clone, Debug)]
pub struct WebFile {
    pub kind: &'static str,
    pub bytes: Bytes,
}

#[derive(Debug, PartialEq, Eq)]
pub enum FileError {
    /// The path has parts that no link of a page has.
    BadPath,
    NotFound,
    /// The folder of the user breaks the rules. If this concerns the start page, no page works.
    Unacceptable {
        text: &'static str,
        is_index: bool,
    },
    Unreadable(String),
}

struct Translated {
    file: WebFile,
    modified: SystemTime,
}

/// All files for one locale.
pub struct Files {
    root: Root,
    locale: String,
    catalogue: Option<Catalogue>,
    /// Part of the links to scripts and styles, so that browsers load them again after an update.
    cache_id: String,
    translated: Mutex<HashMap<String, Translated>>,
}

impl Files {
    pub fn new(root: Root, locale: String, cache_id: String) -> Self {
        let catalogue = Catalogue::load(&root, &locale);
        Self { root, locale, catalogue, cache_id, translated: Mutex::default() }
    }

    pub fn root(&self) -> &Root {
        &self.root
    }

    pub fn locale(&self) -> &str {
        &self.locale
    }

    pub fn has_translation(&self) -> bool {
        self.catalogue.is_some()
    }

    /// Without a session only the public files exist. It blocks.
    pub fn get(&self, path: &str, has_session: bool) -> Result<WebFile, FileError> {
        let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
        if path.contains('\\') || parts.iter().any(|part| [".", ".."].contains(part)) {
            return Err(FileError::BadPath);
        }
        let path = if path == "/" { INDEX.to_owned() } else { parts.join("/") };
        let in_private = format!("private/{path}");
        let name = if has_session && self.exists(&in_private) { in_private } else { format!("public/{path}") };
        match &self.root {
            Root::Embedded => self.embedded(name),
            Root::Folder(folder) => {
                check(folder, &name).map_err(|text| FileError::Unacceptable { text, is_index: path == INDEX })?;
                self.on_disk(folder, name)
            }
        }
    }

    fn exists(&self, name: &str) -> bool {
        match &self.root {
            Root::Embedded => find_embedded(name).is_some(),
            Root::Folder(folder) => folder.join(name).exists(),
        }
    }

    fn embedded(&self, name: String) -> Result<WebFile, FileError> {
        const MODIFIED: SystemTime = SystemTime::UNIX_EPOCH;
        if let Some(file) = self.cached(&name, MODIFIED) {
            return Ok(file);
        }
        let bytes = find_embedded(&name).ok_or(FileError::NotFound)?;
        Ok(self.prepare(name, MODIFIED, Bytes::from_static(bytes)))
    }

    fn on_disk(&self, folder: &Utf8Path, name: String) -> Result<WebFile, FileError> {
        let path = folder.join(&name);
        let modified = fs::metadata(&path).and_then(|metadata| metadata.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
        if let Some(file) = self.cached(&name, modified) {
            return Ok(file);
        }
        let bytes = read(&path)?;
        Ok(self.prepare(name, modified, bytes.into()))
    }

    fn cached(&self, name: &str, modified: SystemTime) -> Option<WebFile> {
        let translated = self.translated.lock().unwrap_or_else(PoisonError::into_inner);
        translated.get(name).filter(|known| modified <= known.modified).map(|known| known.file.clone())
    }

    fn prepare(&self, name: String, modified: SystemTime, bytes: Bytes) -> WebFile {
        let kind = mime::of_file(&name, &bytes);
        if !mime::is_translatable(kind) {
            return WebFile { kind, bytes };
        }
        let language: String = self.locale.chars().take(2).collect();
        let text = String::from_utf8_lossy(&bytes);
        let text = text.replace("${LANG}", &language).replace("${CACHEID}", &self.cache_id);
        let mut text = translate(&text, self.catalogue.as_ref());
        if name == "private/views/preferences.html" {
            text = text.replace("${LANGUAGE_OPTIONS}", &language_options());
        }
        let file = WebFile { kind, bytes: text.into() };
        let mut translated = self.translated.lock().unwrap_or_else(PoisonError::into_inner);
        translated.insert(name, Translated { file: file.clone(), modified });
        file
    }
}

fn find_embedded(name: &str) -> Option<&'static [u8]> {
    let from = |name: &str| embedded::FILES.partition_point(|(known, _)| *known < name);
    if let Some((_, bytes)) = embedded::FILES.get(from(name)).filter(|(known, _)| *known == name) {
        return Some(bytes);
    }
    // Qt opens a directory among its resources as an empty file.
    let directory = format!("{name}/");
    embedded::FILES.get(from(&directory)).filter(|(known, _)| known.starts_with(&directory)).map(|_| &[][..])
}

/// Nothing but regular files, and no way out of the folder through a linked directory.
fn check(folder: &Utf8Path, name: &str) -> Result<(), &'static str> {
    if !folder.join(name).is_file() {
        return Err("Unacceptable file type, only regular file is allowed.");
    }
    let directories = Utf8Path::new(name).ancestors().skip(1).filter(|directory| directory.components().count() > 1);
    for directory in directories {
        if folder.join(directory).is_symlink() {
            return Err("Symlinks inside alternative UI folder are forbidden.");
        }
    }
    Ok(())
}

fn read(path: &Utf8Path) -> Result<Vec<u8>, FileError> {
    let file = fs::File::open(path).map_err(|_| FileError::NotFound)?;
    let unreadable =
        |error| FileError::Unreadable(format!("File read error. File: \"{path}\". Error: \"{}\"", describe(&error)));
    let size = file.metadata().map_err(unreadable)?.len();
    if size > MAX_SIZE {
        let text = format!("File size exceeds limit. File: \"{path}\". File size: {size}. Size limit: {MAX_SIZE}");
        return Err(FileError::Unreadable(text));
    }
    let mut bytes = Vec::new();
    file.take(MAX_SIZE).read_to_end(&mut bytes).map_err(unreadable)?;
    Ok(bytes)
}
