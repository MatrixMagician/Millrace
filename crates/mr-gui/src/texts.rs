//! The texts of the window in the language of the user.
//!
//! Contexts, sources and comments are those of upstream, `&` and `%1` included, or its translations would not be found.
//! The test below looks up every use of [`tr`], [`tr_as`], [`tr_plural`] and [`phrase`], so all have to be literals.

// Goes once every file uses these.
#![allow(dead_code, unused_imports)]

use std::borrow::Cow;

use gtk4::{TextDirection, Widget};
use mr_config::SettingsStore;

pub use mr_i18n::fill;

const LOCALE: &str = "Preferences/General/Locale";

/// Has to run before the first widget exists, because a window keeps its language and direction.
pub fn choose_language(settings: &SettingsStore) {
    mr_i18n::init(&settings.get(LOCALE, String::new()));
    let is_mirrored = mr_i18n::is_right_to_left();
    Widget::set_default_direction(if is_mirrored { TextDirection::Rtl } else { TextDirection::Ltr });
}

/// The translations speak of the program that they were written for.
fn renamed(text: Cow<'static, str>) -> Cow<'static, str> {
    const NAME: &str = "qBittorrent";
    // Some languages have the mnemonic inside the name, as in `qBitt_orrent`. It moves to the front.
    let marked = (1..NAME.len()).map(|at| format!("{}_{}", &NAME[..at], &NAME[at..])).find(|name| text.contains(name));
    let text = marked.map_or(text.clone(), |name| text.replace(&name, "_Millrace").into());
    // Two translations spell it in their own way. The one in small letters is part of links.
    let spellings = [NAME, "qBitTorrent", "qBIttorrent"];
    spellings.into_iter().fold(
        text,
        |text, name| {
            if text.contains(name) { text.replace(name, "Millrace").into() } else { text }
        },
    )
}

/// If `source` has a mnemonic, then the widget needs `use_underline`.
pub fn tr(context: &str, source: &'static str) -> Cow<'static, str> {
    renamed(mr_i18n::tr(context, source))
}

/// For a source with several meanings. `comment` is the one of upstream.
pub fn tr_as(context: &str, source: &'static str, comment: &str) -> Cow<'static, str> {
    renamed(mr_i18n::tr_as(context, source, comment))
}

/// The form for `n` things.
pub fn tr_plural(context: &str, source: &'static str, comment: &str, n: usize) -> String {
    renamed(mr_i18n::tr_plural(context, source, comment, n).into()).into_owned()
}

/// For a tooltip or a title, which show no mnemonic. Languages without Latin letters add theirs as `(_F)`.
pub fn plain(text: &str) -> String {
    let mut output = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('_') {
        let (before, after) = (&rest[..at], &rest[at + 1..]);
        let end = after.char_indices().nth(1).map_or(after.len(), |(end, _)| end);
        if let (Some(before), Some(tail)) = (before.strip_suffix('('), after[end..].strip_prefix(')')) {
            output += before;
            rest = tail;
        } else {
            // The letter after the mark can be an underscore itself.
            output += before;
            output += &after[..end];
            rest = &after[end..];
        }
    }
    output + rest
}

/// Upstream has HTML in a few texts, of which GTK knows only little. Paragraphs get an empty line between them.
pub fn without_tags(text: &str) -> String {
    let text = text.replace("</p><p>", "\n\n");
    text.split('<').map(|part| part.split_once('>').map_or(part, |(_, text)| text)).collect()
}

/// A text in a constant, which is translated when it is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Phrase {
    context: &'static str,
    source: &'static str,
    comment: &'static str,
}

/// `comment` is the one of upstream, or empty.
pub const fn phrase(context: &'static str, source: &'static str, comment: &'static str) -> Phrase {
    Phrase { context, source, comment }
}

impl Phrase {
    pub fn tr(self) -> Cow<'static, str> {
        tr_as(self.context, self.source, self.comment)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::fs;
    use std::path::Path;

    use pcre2::bytes::Regex;

    use super::{phrase, plain, renamed, tr, without_tags};

    const ROOT: &str = env!("CARGO_MANIFEST_DIR");

    #[test]
    fn the_program_has_its_own_name() {
        assert_eq!(tr("AboutDialog", "About qBittorrent"), "About Millrace");
        assert_eq!(phrase("MainWindow", "&File", "").tr(), "_File");
    }

    #[test]
    fn the_name_changes_with_a_mnemonic_inside_too() {
        let cases = [
            ("_qBittorrent", "_Millrace"),
            ("qBitt_orrent sperren", "_Millrace sperren"),
            ("_Lock", "_Lock"),
            ("O qBitTorrent", "O Millrace"),
            ("github.com/qbittorrent", "github.com/qbittorrent"),
        ];
        for (text, expected) in cases {
            assert_eq!(renamed(text.into()), expected);
        }
    }

    #[test]
    fn tags_go_and_paragraphs_stay() {
        assert_eq!(without_tags("<html><p>One <b>two</b></p><p>three</p></html>"), "One two\n\nthree");
    }

    #[test]
    fn a_plain_text_has_no_mnemonic() {
        for (text, expected) in
            [("_File", "File"), ("ファイル(_F)", "ファイル"), ("a__b _c", "a_b c"), ("a (b)", "a (b)")]
        {
            assert_eq!(plain(text), expected, "{text}");
        }
    }

    /// Undoes the escapes of a literal, also the one that joins two lines.
    fn unescape(literal: &str) -> String {
        let mut output = String::new();
        let mut rest = literal.chars().peekable();
        while let Some(letter) = rest.next() {
            match (letter, rest.peek().copied()) {
                ('\\', Some('\n')) => while rest.next_if(|next| next.is_whitespace()).is_some() {},
                ('\\', Some(escaped)) => {
                    rest.next();
                    output.push(if escaped == 'n' { '\n' } else { escaped });
                }
                _ => output.push(letter),
            }
        }
        output
    }

    #[test]
    fn upstream_has_every_text() -> Result<(), Box<dyn std::error::Error>> {
        let sources = |file: &str| -> Result<Vec<[String; 3]>, Box<dyn std::error::Error>> {
            let xml = fs::read_to_string(Path::new(ROOT).join("../../vendor/upstream/src").join(file))?;
            Ok(mr_linguist::sources(&xml)?)
        };
        // Of the texts of the WebUI, only the days are in the catalogues of the window.
        let days = sources("webui/www/translations/webui_en.ts")?;
        let days = days.into_iter().filter(|[context, source, _]| context == "HttpServer" && source.ends_with("day"));
        let known: HashSet<_> = sources("lang/qbittorrent_en.ts")?.into_iter().chain(days).collect();
        const LITERAL: &str = r#""((?:[^"\\]|\\[\s\S])*)""#;
        let call = format!(r"\b(tr|tr_as|tr_plural|phrase)\(\s*{LITERAL},\s*{LITERAL}(?:,\s*{LITERAL})?");
        let call = Regex::new(&call)?;
        let (mut found, mut unknown) = (0, Vec::new());
        let folders =
            ["src", "../mr-net/src", "../mr-search/src"].map(|folder| fs::read_dir(Path::new(ROOT).join(folder)));
        for file in folders.into_iter().collect::<Result<Vec<_>, _>>()?.into_iter().flatten() {
            let path = file?.path();
            if path.extension().is_none_or(|extension| extension != "rs") {
                continue;
            }
            let code = fs::read_to_string(&path)?;
            for call in call.captures_iter(code.as_bytes()) {
                let call = call?;
                let part = |index: usize| -> Result<String, std::str::Utf8Error> {
                    Ok(unescape(std::str::from_utf8(call.get(index).map_or(b"", |part| part.as_bytes()))?))
                };
                let text = [part(2)?, part(3)?, part(4)?];
                found += 1;
                if !known.contains(&text) {
                    unknown.push(format!("{}: {text:?}", path.display()));
                }
            }
        }
        assert!(found > 0 && unknown.is_empty(), "not in upstream:\n{}", unknown.join("\n"));
        Ok(())
    }
}
