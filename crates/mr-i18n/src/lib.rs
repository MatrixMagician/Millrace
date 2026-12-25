//! The texts of the program in the language of the user.
//!
//! Contexts and source texts are those of upstream, so that its translations apply. Call [`init`] once at the start.
//! Without it, and for texts without a translation, the source text appears.

mod mnemonic;

use std::borrow::Cow;
use std::sync::OnceLock;

use mr_linguist::{Catalogue, system_locale};

mod embedded {
    include!(concat!(env!("OUT_DIR"), "/catalogues.rs"));
}

static TRANSLATOR: OnceLock<Translator> = OnceLock::new();

/// The setting with the language of the user.
pub const LOCALE: &str = "Preferences/General/Locale";

/// What [`init`] found, for the log.
#[derive(Debug, PartialEq, Eq)]
pub struct Loaded {
    pub locale: String,
    /// Without it the program speaks English.
    pub has_translation: bool,
}

/// Selects the language by the preference `locale`. If that is empty, the system decides. Only the first call counts.
/// Upstream changes the language of new windows at once and asks for a restart for the others. Here all wait for it.
pub fn init(preference: &str) -> Loaded {
    let translator = TRANSLATOR.get_or_init(|| Translator::new(preference));
    Loaded { locale: translator.locale.clone(), has_translation: translator.catalogue.is_some() }
}

/// The translation of `source`, with a mnemonic in GTK's form.
///
/// If `source` has a `&` in front of a letter, then the widget needs `use_underline`.
pub fn tr(context: &str, source: &'static str) -> Cow<'static, str> {
    tr_as(context, source, "")
}

/// As [`tr`], for a source text that has several meanings. `comment` is the one that upstream passes to its own `tr`.
pub fn tr_as(context: &str, source: &'static str, comment: &str) -> Cow<'static, str> {
    match TRANSLATOR.get() {
        Some(translator) => translator.text(context, source, comment),
        None => mnemonic::to_gtk(source, source),
    }
}

/// The form for `n` things, with `n` in place of `%n`.
pub fn tr_plural(context: &str, source: &'static str, comment: &str, n: usize) -> String {
    match TRANSLATOR.get() {
        Some(translator) => translator.plural(context, source, comment, n),
        None => with_number(source, n),
    }
}

/// Puts the name of this program in place of upstream's, of which the translations speak.
pub fn renamed(text: Cow<'static, str>) -> Cow<'static, str> {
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

/// Whether the windows are mirrored.
pub fn is_right_to_left() -> bool {
    TRANSLATOR.get().is_some_and(Translator::is_right_to_left)
}

/// Puts `values` in place of `%1`, `%2` and so on. A placeholder without a value stays, and values are not searched
/// for placeholders.
pub fn fill(text: &str, values: &[&str]) -> String {
    let mut parts = text.split('%');
    let mut output = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        // Qt reads two digits at most.
        let digits = part.bytes().take(2).take_while(u8::is_ascii_digit).count();
        let place = part[..digits].parse::<usize>().ok().and_then(|number| number.checked_sub(1));
        match place.and_then(|place| values.get(place)) {
            Some(value) => {
                output += value;
                output += &part[digits..];
            }
            None => {
                output.push('%');
                output += part;
            }
        }
    }
    output
}

fn with_number(text: &str, n: usize) -> String {
    text.replace("%n", &n.to_string())
}

struct Translator {
    locale: String,
    catalogue: Option<Catalogue>,
}

impl Translator {
    fn new(preference: &str) -> Self {
        let locale = if preference.is_empty() { system_locale() } else { preference.to_owned() };
        let catalogue = embedded::CATALOGUES.load(&locale);
        Self { locale, catalogue }
    }

    fn text(&'static self, context: &str, source: &'static str, comment: &str) -> Cow<'static, str> {
        let found = self.catalogue.as_ref().and_then(|catalogue| catalogue.get(context, source, comment));
        mnemonic::to_gtk(source, found.unwrap_or(source))
    }

    fn plural(&self, context: &str, source: &str, comment: &str, n: usize) -> String {
        let found = self.catalogue.as_ref().and_then(|catalogue| catalogue.plural(context, source, comment, n));
        with_number(found.unwrap_or(source), n)
    }

    /// Upstream tests the same two prefixes, so Persian is not mirrored.
    fn is_right_to_left(&self) -> bool {
        ["ar", "he"].iter().any(|language| self.locale.starts_with(language))
    }
}

#[cfg(test)]
mod tests {
    use super::{Translator, embedded, fill, init, is_right_to_left, renamed, tr, tr_as, tr_plural};

    fn translator(locale: &str) -> &'static Translator {
        Box::leak(Box::new(Translator::new(locale)))
    }

    #[test]
    fn a_text_appears_in_the_language_of_the_locale() {
        for (locale, text) in [
            ("de", "Über qBittorrent"),
            ("de_AT", "Über qBittorrent"),
            ("en", "About qBittorrent"),
            ("C", "About qBittorrent"),
            ("tlh_XX", "About qBittorrent"),
        ] {
            assert_eq!(translator(locale).text("AboutDialog", "About qBittorrent", ""), text, "{locale}");
        }
        assert_eq!(translator("de").text("NoSuchContext", "About qBittorrent", ""), "About qBittorrent");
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
    fn the_days_come_from_the_webui() {
        const COMMENT: &str = "Schedule the use of alternative rate limits on ...";
        // Nobody has translated them into Albanian.
        for (locale, text) in [("de", "Montag"), ("fr", "Lundi"), ("sq", "Monday"), ("en", "Monday")] {
            assert_eq!(translator(locale).text("HttpServer", "Monday", COMMENT), text, "{locale}");
        }
    }

    #[test]
    fn every_language_of_upstream_is_there() {
        assert_eq!(embedded::CATALOGUES.languages.len(), 61);
        for (language, ..) in embedded::CATALOGUES.languages {
            assert!(translator(language).catalogue.is_some(), "{language}");
        }
        assert!(translator("C").catalogue.is_none());
    }

    #[test]
    fn mnemonics_are_those_of_gtk_with_and_without_a_translation() {
        for (locale, text) in [("ja", "ファイル(_F)"), ("en", "_File")] {
            assert_eq!(translator(locale).text("MainWindow", "&File", ""), text, "{locale}");
        }
        assert_eq!(translator("en").text("AdvancedSettings", "Coalesce reads & writes", ""), "Coalesce reads & writes");
    }

    #[test]
    fn the_number_selects_the_plural_form() {
        const LEFT: &str = "There are %n more renaming error(s).";
        const COMMENT: &str = "There are 5 more renaming errors.";
        for (locale, n, text) in [
            ("ru", 1, "Ещё 1 ошибка переименования."),
            ("ru", 3, "Ещё 3 ошибки переименования."),
            ("ru", 11, "Ещё 11 ошибок переименования."),
            ("ru", 21, "Ещё 21 ошибка переименования."),
            ("fr", 0, "Il y a 0 autre erreur de renommage."),
            ("fr", 2, "Il y a 2 autres erreurs de renommage."),
            ("en", 2, "There are 2 more renaming error(s)."),
        ] {
            assert_eq!(translator(locale).plural("TorrentContentLayoutDialog", LEFT, COMMENT, n), text, "{locale} {n}");
        }
    }

    #[test]
    fn placeholders_stay_until_they_are_filled() {
        const MISSING: &str = "Missing required parameters: %1";
        let text = translator("de").text("APIController", MISSING, "");
        assert_eq!(text, "Erforderliche Parameter fehlen: %1");
        assert_eq!(fill(&text, &["a"]), "Erforderliche Parameter fehlen: a");
        for (text, values, filled) in [
            ("%2 of %1", &["%2", "b"][..], "b of %2"),
            ("%1% and 100%", &["5"], "5% and 100%"),
            ("%1 %2", &["a"], "a %2"),
            ("%0 %n %é", &["a"], "%0 %n %é"),
            ("%123", &["a"], "%123"),
        ] {
            assert_eq!(fill(text, values), filled, "{text}");
        }
    }

    #[test]
    fn arabic_and_hebrew_are_mirrored() {
        for (locale, expected) in [("ar", true), ("he_IL", true), ("fa", false), ("de", false)] {
            assert_eq!(translator(locale).is_right_to_left(), expected, "{locale}");
        }
    }

    /// The only test that touches the language of the whole program.
    #[test]
    fn the_first_language_stays_until_a_restart() {
        assert_eq!(tr("MainWindow", "&File"), "_File");
        assert_eq!(tr_plural("C", "%n file(s)", "", 2), "2 file(s)");
        let loaded = init("ja");
        assert!(loaded.has_translation);
        assert_eq!(init("de"), loaded);
        assert_eq!(loaded.locale, "ja");
        assert_eq!(tr("MainWindow", "&File"), "ファイル(_F)");
        assert_eq!(tr_as("misc", "Unknown", "Unknown (size)"), "不明");
        assert!(!is_right_to_left());
    }
}
