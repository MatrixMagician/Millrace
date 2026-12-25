//! Reads `.ts` files, the form in which translators work.

use std::collections::{HashMap, HashSet};

use anyhow::{Context, Result};
use quick_xml::Reader;
use quick_xml::events::Event;

use crate::{Catalogue, key, plural};

#[derive(Default)]
struct Message {
    context: String,
    source: String,
    comment: String,
    /// The text is no longer in the program.
    is_gone: bool,
    is_plural: bool,
    translations: Vec<String>,
}

impl Catalogue {
    /// Keeps what upstream's build keeps, which runs `lrelease -removeidentical`. Unfinished translations count too.
    /// Ported from `saveQM` in Qt's `qm.cpp`.
    pub fn from_ts(xml: &str) -> Result<Self> {
        let (language, mut messages) = read(xml)?;
        let plural_rules = plural::rules(&language)?.to_vec();
        messages.retain(|message| message.translations != [message.source.as_str()]);
        // Also those without a translation, as in Qt.
        let without_comment: HashSet<String> = messages
            .iter()
            .filter(|message| message.comment.is_empty())
            .map(|message| key(&message.context, &message.source, ""))
            .collect();

        let mut kept = HashMap::new();
        for Message { context, source, comment, is_gone, is_plural, mut translations } in messages {
            if is_gone || translations.first().is_none_or(String::is_empty) {
                continue;
            }
            if is_plural {
                translations.resize(plural::forms(&plural_rules), String::new());
            }
            let short = key(&context, &source, "");
            let needs_comment = without_comment.contains(&short) || kept.contains_key(&short);
            let key = if needs_comment { key(&context, &source, &comment) } else { short };
            kept.entry(key).or_insert(translations);
        }
        Ok(Self { messages: kept, plural_rules })
    }
}

/// The context, the source and the comment of every text that is still in the program, translated or not.
pub fn sources(xml: &str) -> Result<Vec<[String; 3]>> {
    let messages = read(xml)?.1.into_iter().filter(|message| !message.is_gone);
    Ok(messages.map(|message| [message.context, message.source, message.comment]).collect())
}

/// The language and every message.
fn read(xml: &str) -> Result<(String, Vec<Message>)> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().expand_empty_elements = true;
    let (mut language, mut messages) = (String::new(), Vec::new());
    let (mut context, mut message, mut text) = (String::new(), Message::default(), String::new());
    loop {
        match reader.read_event()? {
            Event::Start(tag) => {
                text.clear();
                let attribute = |name| -> Result<Option<String>> {
                    Ok(tag.try_get_attribute(name)?.map(|attribute| attribute.value.into_owned()))
                };
                match tag.name().as_ref() {
                    "TS" => language = attribute("language")?.context("the file names no language")?,
                    "message" => {
                        let is_plural = attribute("numerus")?.as_deref() == Some("yes");
                        message = Message { context: context.clone(), is_plural, ..Message::default() };
                    }
                    "translation" => {
                        message.is_gone = matches!(attribute("type")?.as_deref(), Some("vanished" | "obsolete"));
                    }
                    _ => {}
                }
            }
            Event::Text(part) => text += part.as_ref(),
            Event::GeneralRef(name) => text.push(match name.as_ref() {
                "lt" => '<',
                "gt" => '>',
                "amp" => '&',
                "quot" => '"',
                "apos" => '\'',
                other => name.resolve_char_ref()?.with_context(|| format!("unknown entity {other}"))?,
            }),
            Event::End(tag) => match tag.name().as_ref() {
                "name" => context.clone_from(&text),
                "source" => message.source.clone_from(&text),
                "comment" => message.comment.clone_from(&text),
                "numerusform" => message.translations.push(text.clone()),
                "translation" if !message.is_plural => message.translations.push(text.clone()),
                "message" => messages.push(std::mem::take(&mut message)),
                _ => {}
            },
            Event::Eof => return Ok((language, messages)),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::Catalogue;

    fn catalogue(messages: &str) -> Catalogue {
        let xml = format!("<TS language=\"ru\"><context><name>C</name>{messages}</context></TS>");
        Catalogue::from_ts(&xml).unwrap()
    }

    fn message(source: &str, comment: &str, translation: &str) -> String {
        format!("<message><source>{source}</source><comment>{comment}</comment>{translation}</message>")
    }

    #[test]
    fn a_text_that_is_gone_or_untranslated_or_the_same_is_left_out() {
        let catalogue = catalogue(
            &[
                message("gone", "", "<translation type=\"vanished\">a</translation>"),
                message("old", "", "<translation type=\"obsolete\">b</translation>"),
                message("open", "", "<translation type=\"unfinished\"/>"),
                message("RSS", "", "<translation>RSS</translation>"),
                message("draft", "", "<translation type=\"unfinished\">d</translation>"),
            ]
            .concat(),
        );
        assert_eq!(catalogue.listing(), "C\0draft\0\0d\0\0");
    }

    #[test]
    fn the_first_comment_is_dropped_unless_the_text_also_exists_without_one() {
        let only_with = [
            message("High", "priority", "<translation>1</translation>"),
            message("High", "tide", "<translation>2</translation>"),
        ]
        .concat();
        let found = catalogue(&only_with);
        assert_eq!(found.get("C", "High", ""), Some("1"));
        assert_eq!(found.get("C", "High", "priority"), Some("1"));
        assert_eq!(found.get("C", "High", "tide"), Some("2"));

        // An untranslated text counts as well, so nobody mistakes the priority for it.
        let found = catalogue(&(only_with + &message("High", "", "<translation type=\"unfinished\"/>")));
        assert_eq!(found.get("C", "High", ""), None);
        assert_eq!(found.get("C", "High", "priority"), Some("1"));
    }

    #[test]
    fn a_number_selects_its_form() {
        let forms = "<numerusform>%n a</numerusform><numerusform>%n b</numerusform><numerusform>%n c</numerusform>";
        let found = catalogue(&format!(
            "<message numerus=\"yes\"><source>%n file(s)</source><translation>\n {forms}\n</translation></message>"
        ));
        for (n, text) in [(1, "%n a"), (3, "%n b"), (5, "%n c"), (11, "%n c"), (21, "%n a")] {
            assert_eq!(found.plural("C", "%n file(s)", "", n), Some(text), "{n}");
        }
    }

    #[test]
    fn a_text_has_as_many_forms_as_the_language() {
        for (forms, expected) in [("1", "1\0\0"), ("1234", "1\x002\x003")] {
            let forms: String = forms.chars().map(|form| format!("<numerusform>{form}</numerusform>")).collect();
            let found = catalogue(&format!(
                "<message numerus=\"yes\"><source>%n</source><translation>{forms}</translation></message>"
            ));
            assert_eq!(found.listing(), format!("C\0%n\0\0{expected}\0\0"));
        }
    }

    #[test]
    fn entities_become_their_characters() {
        let found =
            catalogue(&message("a &amp; &apos;b&apos;", "", "<translation>&lt;&#x41;&gt; &quot;</translation>"));
        assert_eq!(found.get("C", "a & 'b'", ""), Some("<A> \""));
    }
}
