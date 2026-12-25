//! Names and places of a torrent's files. Paths inside a torrent are relative and use `/`.

use std::fs;

use mr_config::{Utf8Path, Utf8PathBuf, clean_path};
use regex::{Regex, RegexBuilder};

use crate::ContentLayout;

/// Marks a file that is not complete. Upstream's literal, because it is part of the on-disk format.
pub const INCOMPLETE_EXTENSION: &str = ".!qB";
const UNWANTED_FOLDER: &str = ".unwanted";

/// The first path component that all files share.
pub fn root_folder<'a>(paths: impl IntoIterator<Item = &'a (impl AsRef<Utf8Path> + ?Sized + 'a)>) -> Option<String> {
    let mut root = None;
    for path in paths {
        let (first, _) = path.as_ref().as_str().split_once('/')?;
        match root {
            None => root = Some(first),
            Some(root) if root == first => {}
            Some(_) => return None,
        }
    }
    root.map(str::to_owned)
}

pub fn apply_layout(layout: ContentLayout, paths: &mut [Utf8PathBuf]) {
    let root = root_folder(&*paths);
    match (layout, root) {
        (ContentLayout::NoSubfolder, Some(root)) => {
            for path in paths {
                *path = path.as_str()[root.len() + 1..].into();
            }
        }
        (ContentLayout::Subfolder, None) => {
            let Some(first) = paths.first() else { return };
            let folder = without_extension(first).to_owned();
            for path in paths {
                *path = folder.join(&path);
            }
        }
        _ => {}
    }
}

/// Characters that file names cannot have.
pub fn is_reserved(c: char) -> bool {
    c.is_ascii_control() || c == '/'
}

/// Ported from `Utils::Fs::isValidFileName`.
pub fn is_valid_file_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && name.len() <= 255 && !name.contains(is_reserved)
}

/// The file that gets a new path. An error has upstream's text.
/// Ported from `TorrentContentHandler::renameFile`.
pub fn plan_file_rename<'a>(
    paths: impl Iterator<Item = &'a Utf8Path> + Clone,
    old: &Utf8Path,
    new: &Utf8Path,
) -> Result<(usize, Utf8PathBuf), String> {
    let (old, new) = check_paths(old, new)?;
    let index = paths.clone().position(|path| path == old);
    if paths.zip(0..).any(|(path, other)| Some(other) != index && path == new) {
        return Err(format!("The file already exists: '{new}'."));
    }
    index.map(|index| (index, new)).ok_or_else(|| format!("No such file: '{old}'."))
}

/// The files that get a new path. Ported from `TorrentContentHandler::renameFolder`.
pub fn plan_folder_rename<'a>(
    paths: impl Iterator<Item = &'a Utf8Path> + Clone,
    old: &Utf8Path,
    new: &Utf8Path,
) -> Result<Vec<(usize, Utf8PathBuf)>, String> {
    let (old, new) = check_paths(old, new)?;
    if paths.clone().any(|path| below(path, &new).is_some()) {
        return Err(format!("The folder already exists: '{new}'."));
    }
    let inside = paths.zip(0..).filter_map(|(path, index)| Some((index, below(path, &old)?)));
    let renames: Vec<_> = inside.map(|(index, rest)| (index, clean_path(new.join(rest).as_str()))).collect();
    if renames.is_empty() { Err(format!("No such folder: '{old}'.")) } else { Ok(renames) }
}

/// What upstream demands of both kinds of rename. The names are those of its texts.
fn check_paths(old: &Utf8Path, new: &Utf8Path) -> Result<(Utf8PathBuf, Utf8PathBuf), String> {
    let (old, new) = (clean_path(old.as_str()), clean_path(new.as_str()));
    let is_valid = |path: &Utf8Path| {
        let name_is_valid = |part: &str| part.len() <= 255 && !part.bytes().any(|byte| byte.is_ascii_control());
        !path.as_str().is_empty() && path.as_str().split('/').all(name_is_valid)
    };
    if old.as_str().is_empty() {
        Err(format!("The old path is invalid: '{old}'."))
    } else if !is_valid(&new) {
        Err(format!("The new path is invalid: '{new}'."))
    } else if new.is_absolute() {
        Err(format!("Absolute path isn't allowed: '{new}'."))
    } else {
        Ok((old, new))
    }
}

/// The rest of a path below a folder.
fn below<'a>(path: &'a Utf8Path, folder: &Utf8Path) -> Option<&'a str> {
    path.as_str().strip_prefix(folder.as_str())?.strip_prefix('/')
}

/// Extensions with a dot of their own that the shared MIME database knows, as Qt uses it.
const LONG_EXTENSIONS: &str = "7z.001 abw.crashed abw.gz confext.raw cpio.gz dvi.bz2 dvi.gz eps.bz2 eps.gz \
    epsf.bz2 epsf.gz epsi.bz2 epsi.gz fb2.zip geo.json img.xz pcf.gz pcf.z pdf.bz2 pdf.gz pdf.lz pdf.xz ps.bz2 ps.gz \
    psf.gz qti.gz raw-disk-image.xz src.rpm svg.gz sysext.raw tar.bz tar.bz2 tar.bz3 tar.gz tar.lrz tar.lz tar.lz4 \
    tar.lzma tar.lzo tar.xz tar.z tar.zst xcf.bz2 xcf.gz";

/// `Path::removedExtension`, or the whole path if the name has no extension.
pub fn without_extension(path: &Utf8Path) -> &Utf8Path {
    let name = path.file_name().unwrap_or_default();
    let lower = name.to_ascii_lowercase();
    let long = LONG_EXTENSIONS.split_whitespace().find_map(|long| lower.strip_suffix(long)?.strip_suffix('.'));
    // A dot at the very end starts no extension.
    let last = || name.char_indices().next_back().and_then(|(end, _)| name[..end].rfind('.'));
    match long.map(str::len).or_else(last) {
        Some(dot) => Utf8Path::new(&path.as_str()[..path.as_str().len() - (name.len() - dot)]),
        None => path,
    }
}

/// The name a file has on disk while it is incomplete or unwanted.
pub fn actual_path(path: &Utf8Path, incomplete: bool, unwanted: bool) -> Utf8PathBuf {
    let mut actual =
        Utf8PathBuf::from(if incomplete { format!("{path}{INCOMPLETE_EXTENSION}") } else { path.to_string() });
    if unwanted && let Some(name) = actual.file_name().map(str::to_owned) {
        actual.pop();
        actual.push(UNWANTED_FOLDER);
        actual.push(name);
    }
    actual
}

/// The name shown to the user. The inverse of `actual_path`.
pub fn user_path(actual: &Utf8Path) -> Utf8PathBuf {
    let path = strip_incomplete(actual);
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) if parent.file_name() == Some(UNWANTED_FOLDER) => {
            parent.parent().unwrap_or(Utf8Path::new("")).join(name)
        }
        _ => path.to_owned(),
    }
}

pub fn is_in_unwanted_folder(path: &Utf8Path) -> bool {
    path.parent().and_then(Utf8Path::file_name) == Some(UNWANTED_FOLDER)
}

pub fn strip_incomplete(path: &Utf8Path) -> &Utf8Path {
    let text = path.as_str();
    match text.len().checked_sub(INCOMPLETE_EXTENSION.len()) {
        Some(end) if text.is_char_boundary(end) && text[end..].eq_ignore_ascii_case(INCOMPLETE_EXTENSION) => {
            Utf8Path::new(&text[..end])
        }
        _ => path,
    }
}

/// Where to look for files that an earlier download left behind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileSearch {
    pub save_path: Utf8PathBuf,
    /// Empty when incomplete torrents stay in `save_path`.
    pub download_path: Utf8PathBuf,
    pub paths: Vec<Utf8PathBuf>,
    pub append_extension: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoundFiles {
    pub save_path: Utf8PathBuf,
    pub paths: Vec<Utf8PathBuf>,
}

impl FileSearch {
    /// Blocking. Checks each path on disk. Ported from upstream's `filesearcher.cpp`.
    pub fn run(self) -> FoundFiles {
        let mut paths = self.paths;
        let separate = !self.download_path.as_str().is_empty();
        let found = find_in(&self.save_path, &mut paths, self.append_extension && !separate);
        if found || !separate {
            return FoundFiles { save_path: self.save_path, paths };
        }
        find_in(&self.download_path, &mut paths, self.append_extension);
        FoundFiles { save_path: self.download_path, paths }
    }
}

fn find_in(directory: &Utf8Path, paths: &mut [Utf8PathBuf], append_extension: bool) -> bool {
    let mut found = false;
    for path in paths {
        if fs::exists(directory.join(&path)).unwrap_or(false) {
            found = true;
            continue;
        }
        let incomplete = actual_path(path, true, false);
        let exists = fs::exists(directory.join(&incomplete)).unwrap_or(false);
        found |= exists;
        if exists || append_extension {
            *path = incomplete;
        }
    }
    found
}

/// File and folder name patterns whose files are not downloaded.
#[derive(Clone, Debug, Default)]
pub struct ExcludedNames(Vec<Regex>);

impl ExcludedNames {
    pub fn new(patterns: &[String]) -> Self {
        let compile = |pattern: &String| {
            RegexBuilder::new(&wildcard_to_regex(pattern))
                .case_insensitive(true)
                .dot_matches_new_line(true)
                .build()
                .ok()
        };
        Self(patterns.iter().filter_map(compile).collect())
    }

    /// Whether the file name or the name of any folder above it matches.
    pub fn matches(&self, path: &Utf8Path) -> bool {
        self.0.iter().any(|pattern| path.components().any(|part| pattern.is_match(part.as_str())))
    }
}

/// `QRegularExpression::wildcardToRegularExpression` for a name without separators.
fn wildcard_to_regex(pattern: &str) -> String {
    let mut regex = String::from(r"\A(?:");
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '*' => regex.push_str("[^/]*"),
            '?' => regex.push_str("[^/]"),
            '[' => {
                regex.push('[');
                if chars.next_if_eq(&'!').is_some() {
                    regex.push('^');
                }
                if chars.next_if_eq(&']').is_some() {
                    regex.push_str(r"\]");
                }
                for c in chars.by_ref() {
                    if matches!(c, '[' | '\\' | '&' | '~') {
                        regex.push('\\');
                    }
                    regex.push(c);
                    if c == ']' {
                        break;
                    }
                }
            }
            c => regex.push_str(&regex::escape(c.encode_utf8(&mut [0; 4]))),
        }
    }
    regex + r")\z"
}

#[cfg(test)]
mod tests {
    use std::fs;

    use mr_config::Utf8PathBuf;

    use super::{ExcludedNames, FileSearch, actual_path, apply_layout, root_folder, user_path};
    use crate::ContentLayout;

    fn paths(names: &[&str]) -> Vec<Utf8PathBuf> {
        names.iter().map(Utf8PathBuf::from).collect()
    }

    #[test]
    fn extensions_follow_upstream() {
        for (path, expected) in [
            ("a/release.tar.gz", "a/release"),
            ("A.TAR.GZ", "A"),
            ("film.1080p.mkv", "film.1080p"),
            ("none", "none"),
            ("ends.", "ends."),
            ("a.b.", "a"),
        ] {
            assert_eq!(super::without_extension(path.into()), expected, "{path}");
        }
    }

    #[test]
    fn layouts_add_and_strip_the_root_folder() {
        let folder = paths(&["r/a.bin", "r/s/b"]);
        assert_eq!(root_folder(&folder).as_deref(), Some("r"));
        assert_eq!(root_folder(&paths(&["r/a", "q/b"])), None);
        assert_eq!(root_folder(&paths(&["r/a", "b"])), None);
        for (layout, before, after) in [
            (ContentLayout::NoSubfolder, folder.clone(), paths(&["a.bin", "s/b"])),
            (ContentLayout::Subfolder, folder.clone(), folder.clone()),
            (ContentLayout::Original, folder.clone(), folder),
            (ContentLayout::Subfolder, paths(&["film.x.mkv"]), paths(&["film.x/film.x.mkv"])),
            (ContentLayout::NoSubfolder, paths(&["film.mkv"]), paths(&["film.mkv"])),
        ] {
            let mut changed = before;
            apply_layout(layout, &mut changed);
            assert_eq!(changed, after);
        }
    }

    #[test]
    fn disk_names_convert_back() {
        for (incomplete, unwanted, actual) in [
            (false, false, "d/a.bin"),
            (true, false, "d/a.bin.!qB"),
            (false, true, "d/.unwanted/a.bin"),
            (true, true, "d/.unwanted/a.bin.!qB"),
        ] {
            assert_eq!(actual_path("d/a.bin".into(), incomplete, unwanted), actual);
            assert_eq!(user_path(actual.into()), "d/a.bin");
        }
        assert_eq!(actual_path("a".into(), false, true), ".unwanted/a");
        assert_eq!(user_path(".unwanted/a".into()), "a");
        assert_eq!(user_path("\u{e9}\u{e9}".into()), "\u{e9}\u{e9}");
    }

    #[test]
    fn earlier_files_decide_the_location() {
        let root = tempfile::tempdir().unwrap();
        let at = |name: &str| Utf8PathBuf::from_path_buf(root.path().join(name)).unwrap();
        fs::create_dir_all(at("down")).unwrap();
        fs::write(at("down/b.!qB"), "").unwrap();
        let search = |append_extension| FileSearch {
            save_path: at("save"),
            download_path: at("down"),
            paths: paths(&["a", "b"]),
            append_extension,
        };
        let found = search(false).run();
        assert_eq!((found.save_path, found.paths), (at("down"), paths(&["a", "b.!qB"])));
        assert_eq!(search(true).run().paths, paths(&["a.!qB", "b.!qB"]));
        fs::create_dir_all(at("save")).unwrap();
        fs::write(at("save/a"), "").unwrap();
        let found = search(true).run();
        assert_eq!((found.save_path, found.paths), (at("save"), paths(&["a", "b"])));
    }

    #[test]
    fn excluded_names_cover_folders() {
        let names = ExcludedNames::new(&["*.EXE".to_owned(), "sample".to_owned(), "x[!0-9]".to_owned()]);
        for (path, excluded) in [
            ("a/b.exe", true),
            ("Sample/a.mkv", true),
            ("samples/a", false),
            ("xa", true),
            ("x1", false),
            ("a.exe.txt", false),
        ] {
            assert_eq!(names.matches(path.into()), excluded, "{path}");
        }
    }
}
