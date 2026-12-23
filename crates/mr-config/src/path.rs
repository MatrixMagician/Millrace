use camino::{Utf8Component, Utf8Path, Utf8PathBuf};

/// `QDir::cleanPath`: resolves `.` and `..` and drops repeated separators, without touching the disk.
pub fn clean_path(path: &str) -> Utf8PathBuf {
    let mut clean = Utf8PathBuf::new();
    for component in Utf8Path::new(path).components() {
        match component {
            Utf8Component::CurDir => {}
            Utf8Component::ParentDir => match clean.components().next_back() {
                Some(Utf8Component::Normal(_)) => {
                    clean.pop();
                }
                Some(Utf8Component::RootDir) => {}
                _ => clean.push(".."),
            },
            component => clean.push(component),
        }
    }
    if clean.as_str().is_empty() && !path.is_empty() {
        clean.push(".");
    }
    clean
}

/// `QDir::relativeFilePath`: the way from `base` to `path`, both absolute.
pub fn relative_path(base: &Utf8Path, path: &Utf8Path) -> Utf8PathBuf {
    let shared = base.components().zip(path.components()).take_while(|(a, b)| a == b).count();
    let up = base.components().skip(shared).map(|_| Utf8Component::ParentDir);
    let relative: Utf8PathBuf = up.chain(path.components().skip(shared)).collect();
    if relative.as_str().is_empty() { ".".into() } else { relative }
}

#[cfg(test)]
mod tests {
    use super::{clean_path, relative_path};

    #[test]
    fn cleans_like_qt() {
        for (path, clean) in [
            ("", ""),
            ("/", "/"),
            ("a", "a"),
            ("./a", "a"),
            ("/a//b/", "/a/b"),
            ("/a/./b/../c", "/a/c"),
            ("/../a", "/a"),
            ("../a", "../a"),
            ("a/../../b", "../b"),
            ("a/..", "."),
        ] {
            assert_eq!(clean_path(path), clean, "{path:?}");
        }
    }

    #[test]
    fn relative_paths_climb_out_of_the_base() {
        for (path, relative) in [("/p/x/y", "x/y"), ("/p", "."), ("/q/z", "../q/z"), ("/", "..")] {
            assert_eq!(relative_path("/p".into(), path.into()), relative);
        }
    }
}
