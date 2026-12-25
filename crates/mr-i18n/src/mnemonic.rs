//! Qt marks the letter for the keyboard with `&`, GTK with `_`.

use std::borrow::Cow;

/// An entity such as `&quot;` is none. Rich text has only these, some of them damaged by translators.
fn has_mnemonic(text: &str) -> bool {
    let is_entity = |rest: &str| rest.trim_start_matches(|c: char| c.is_ascii_alphanumeric()).starts_with(';');
    let mut after = text.split('&').skip(1);
    !text.contains('<') && after.any(|rest| rest.starts_with(char::is_alphanumeric) && !is_entity(rest))
}

/// `source` decides whether the text belongs to a widget with a mnemonic, because some translations have a `&` that
/// means "and", and a few have a mnemonic where upstream shows none.
pub fn to_gtk(source: &str, text: &'static str) -> Cow<'static, str> {
    let marker = match (has_mnemonic(source), has_mnemonic(text)) {
        (true, _) => "_",
        (false, true) => "",
        (false, false) => return Cow::Borrowed(text),
    };
    let mut output = String::with_capacity(text.len() + 1);
    let mut rest = text.chars().peekable();
    while let Some(letter) = rest.next() {
        match letter {
            '&' if rest.next_if_eq(&'&').is_some() => output.push('&'),
            // Qt hides one in front of a space too, but a space is no key.
            '&' if rest.peek().is_some_and(|next| next.is_alphanumeric()) => output += marker,
            '&' => {}
            '_' if !marker.is_empty() => output += "__",
            _ => output.push(letter),
        }
    }
    Cow::Owned(output)
}

#[cfg(test)]
mod tests {
    use super::to_gtk;

    #[test]
    fn the_marker_changes_and_literal_characters_stay_visible() {
        for (source, text, expected) in [
            ("&File", "&Datei", "_Datei"),
            ("&File", "ファイル(&F)", "ファイル(_F)"),
            ("E&xit", "Завершить", "Завершить"),
            ("&Save as", "a_b && &c", "a__b & _c"),
            ("&Always Yes", "& Betik Bai", " Betik Bai"),
        ] {
            assert_eq!(to_gtk(source, text), expected, "{text}");
        }
    }

    #[test]
    fn a_text_without_a_mnemonic_stays_as_it_is() {
        for text in [
            "reads & writes",
            "total_wanted=%1",
            "<b>&quot;foo&quot;</b> &ldquo;a&rdquo;",
            "<b>&ldquoa</b>",
            "&lt;p&gt;Om",
            "AT&",
        ] {
            assert_eq!(to_gtk("Plain", text), text);
        }
    }

    #[test]
    fn a_mnemonic_that_only_the_translation_has_is_dropped() {
        assert_eq!(to_gtk("Check for Updates", "&Skontrolovať a_b"), "Skontrolovať a_b");
    }
}
