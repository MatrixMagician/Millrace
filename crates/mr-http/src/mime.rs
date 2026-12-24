//! The type of a file as `QMimeDatabase` finds it on Linux, for files that occur in a WebUI or a torrent.

/// `of_file` looks at no more than this.
pub const LONGEST_SIGNATURE: u64 = 128;

const PLAIN: &str = "text/plain";

/// Types that are text themselves, so that the WebUI translates such files.
const TEXTS: &[(&str, &str)] = &[
    ("ass", "text/x-ssa"),
    ("css", "text/css"),
    ("csv", "text/csv"),
    ("cue", "application/x-cue"),
    ("desktop", "application/x-desktop"),
    ("htm", "text/html"),
    ("html", "text/html"),
    ("js", "text/javascript"),
    ("json", "application/json"),
    ("log", "text/x-log"),
    ("m3u", "audio/x-mpegurl"),
    ("m3u8", "audio/x-mpegurl"),
    ("md", "text/markdown"),
    ("mjs", "text/javascript"),
    ("nfo", "text/x-nfo"),
    ("php", "application/x-php"),
    ("ps", "application/postscript"),
    ("py", "text/x-python"),
    ("rtf", "application/rtf"),
    ("sh", "application/x-shellscript"),
    ("sql", "application/sql"),
    ("srt", "application/x-subrip"),
    ("ssa", "text/x-ssa"),
    ("svg", "image/svg+xml"),
    ("toml", "application/toml"),
    ("ts", "text/vnd.trolltech.linguist"),
    ("txt", PLAIN),
    ("url", "application/x-mswinurl"),
    ("vtt", "text/vtt"),
    ("xml", "application/xml"),
    ("yaml", "application/yaml"),
    ("yml", "application/yaml"),
];

const BINARIES: &[(&str, &str)] = &[
    ("3gp", "video/3gpp"),
    ("7z", "application/x-7z-compressed"),
    ("aac", "audio/aac"),
    ("ac3", "audio/ac3"),
    ("aiff", "audio/x-aiff"),
    ("ape", "audio/x-ape"),
    ("apk", "application/vnd.android.package-archive"),
    ("asf", "application/vnd.ms-asf"),
    ("avi", "video/vnd.avi"),
    ("avif", "image/avif"),
    ("azw3", "application/vnd.amazon.mobi8-ebook"),
    ("bmp", "image/bmp"),
    ("bz2", "application/x-bzip2"),
    ("cbr", "application/vnd.comicbook-rar"),
    ("cbz", "application/vnd.comicbook+zip"),
    ("deb", "application/vnd.debian.binary-package"),
    ("divx", "video/vnd.avi"),
    ("djvu", "image/vnd.djvu"),
    ("dll", "application/x-msdownload"),
    ("dmg", "application/x-apple-diskimage"),
    ("doc", "application/msword"),
    ("docx", "application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
    ("epub", "application/epub+zip"),
    ("exe", "application/x-msdownload"),
    ("flac", "audio/flac"),
    ("flv", "video/x-flv"),
    ("gif", "image/gif"),
    ("gz", "application/gzip"),
    ("ico", "image/vnd.microsoft.icon"),
    ("img", "application/vnd.efi.img"),
    ("iso", "application/vnd.efi.iso"),
    ("jar", "application/java-archive"),
    ("jpeg", "image/jpeg"),
    ("jpg", "image/jpeg"),
    ("m2ts", "video/mp2t"),
    ("m4a", "audio/mp4"),
    ("m4b", "audio/x-m4b"),
    ("m4v", "video/mp4"),
    ("mka", "audio/x-matroska"),
    ("mkv", "video/x-matroska"),
    ("mobi", "application/x-mobipocket-ebook"),
    ("mov", "video/quicktime"),
    ("mp3", "audio/mpeg"),
    ("mp4", "video/mp4"),
    ("mpeg", "video/mpeg"),
    ("mpg", "video/mpeg"),
    ("msi", "application/x-msi"),
    ("mts", "video/mp2t"),
    ("odt", "application/vnd.oasis.opendocument.text"),
    ("oga", "audio/ogg"),
    ("ogg", "audio/ogg"),
    ("ogm", "video/x-ogm+ogg"),
    ("ogv", "video/ogg"),
    ("opus", "audio/ogg"),
    ("otf", "font/otf"),
    ("par2", "application/x-par2"),
    ("pdf", "application/pdf"),
    ("png", "image/png"),
    ("ppt", "application/vnd.ms-powerpoint"),
    ("pptx", "application/vnd.openxmlformats-officedocument.presentationml.presentation"),
    ("psd", "image/vnd.adobe.photoshop"),
    ("rar", "application/vnd.rar"),
    ("rm", "application/vnd.rn-realmedia"),
    ("rmvb", "application/vnd.rn-realmedia"),
    ("rpm", "application/x-rpm"),
    ("so", "application/x-sharedlib"),
    ("tar", "application/x-tar"),
    ("tgz", "application/x-compressed-tar"),
    ("tif", "image/tiff"),
    ("tiff", "image/tiff"),
    ("torrent", "application/x-bittorrent"),
    ("ttf", "font/ttf"),
    ("vob", "video/mpeg"),
    ("wasm", "application/wasm"),
    ("wav", "audio/vnd.wave"),
    ("webm", "video/webm"),
    ("webp", "image/webp"),
    ("wma", "audio/x-ms-wma"),
    ("wmv", "video/x-ms-wmv"),
    ("woff", "font/woff"),
    ("woff2", "font/woff2"),
    ("wv", "audio/x-wavpack"),
    ("xls", "application/vnd.ms-excel"),
    ("xlsx", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
    ("xz", "application/x-xz"),
    ("zip", "application/zip"),
    ("zst", "application/zstd"),
];

/// `start` is the start of the file. It counts when the name says too little.
pub fn of_file(name: &str, start: &[u8]) -> &'static str {
    let extension = name.rsplit_once('.').map_or("", |(_, extension)| extension).to_lowercase();
    // MPEG transport streams share their extension with translation files.
    if extension == "ts" && start.starts_with(b"G") {
        return "video/mp2t";
    }
    let find = |table: &[(&str, &'static str)]| {
        table.binary_search_by_key(&extension.as_str(), |(extension, _)| extension).ok().map(|index| table[index].1)
    };
    find(TEXTS).or_else(|| find(BINARIES)).unwrap_or_else(|| match start {
        [] => "application/x-zerosize",
        start if is_text(start) => PLAIN,
        _ => "application/octet-stream",
    })
}

pub fn is_translatable(kind: &str) -> bool {
    TEXTS.iter().any(|(_, text)| *text == kind)
}

fn is_text(start: &[u8]) -> bool {
    let has_byte_order_mark = start.starts_with(b"\xfe\xff") || start.starts_with(b"\xff\xfe");
    has_byte_order_mark || start.iter().take(128).all(|&byte| byte >= 32 || b"\t\n\r".contains(&byte))
}

#[cfg(test)]
mod tests {
    use super::{BINARIES, TEXTS, of_file};

    #[test]
    fn the_tables_are_sorted() {
        assert!(TEXTS.is_sorted_by_key(|(extension, _)| extension));
        assert!(BINARIES.is_sorted_by_key(|(extension, _)| extension));
    }

    #[test]
    fn content_decides_when_the_name_does_not() {
        for (name, start, kind) in [
            ("a.MKV", &b""[..], "video/x-matroska"),
            ("a.ts", b"<?xml", "text/vnd.trolltech.linguist"),
            ("a.ts", b"G\x40\x00", "video/mp2t"),
            ("a.none", b"text", "text/plain"),
            ("a.none", b"\x00\x01", "application/octet-stream"),
            ("empty", b"", "application/x-zerosize"),
        ] {
            assert_eq!(of_file(name, start), kind, "{name}");
        }
    }
}
