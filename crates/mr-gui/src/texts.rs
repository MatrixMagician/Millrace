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
    if text.contains("qBittorrent") { text.replace("qBittorrent", "Millrace").into() } else { text }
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

    use super::{phrase, tr};

    const ROOT: &str = env!("CARGO_MANIFEST_DIR");

    #[test]
    fn the_program_has_its_own_name() {
        assert_eq!(tr("AboutDialog", "About qBittorrent"), "About Millrace");
        assert_eq!(phrase("MainWindow", "&File", "").tr(), "_File");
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
        let xml = fs::read_to_string(Path::new(ROOT).join("../../vendor/upstream/src/lang/qbittorrent_en.ts"))?;
        let known: HashSet<_> = mr_linguist::sources(&xml)?.into_iter().collect();
        const LITERAL: &str = r#""((?:[^"\\]|\\[\s\S])*)""#;
        let call = format!(r"\b(tr|tr_as|tr_plural|phrase)\(\s*{LITERAL},\s*{LITERAL}(?:,\s*{LITERAL})?");
        let call = Regex::new(&call)?;
        let (mut found, mut unknown) = (0, Vec::new());
        for file in fs::read_dir(Path::new(ROOT).join("src"))? {
            let path = file?.path();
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
