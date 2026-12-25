//! Translations in the formats of Qt Linguist.
//!
//! The build scripts of `mr-i18n` and `mr-webapi` turn upstream's `.ts` files into packed catalogues with [`convert`].
//! The programs read these with [`Embedded::load`], and `.qm` files of the user with [`Catalogue::from_qm`].

mod pack;
mod plural;
mod qm;
mod ts;

use std::collections::HashMap;
use std::iter::successors;

pub use pack::{Embedded, convert, convert_with};
pub use ts::sources;

/// The translations into one language.
#[derive(Debug, Default)]
pub struct Catalogue {
    /// The plural forms by [`key`]. A text without a number has one.
    messages: HashMap<String, Vec<String>>,
    plural_rules: Vec<u8>,
}

/// One string, so that a lookup allocates once.
fn key(context: &str, source: &str, comment: &str) -> String {
    [context, source, comment].join("\0")
}

impl Catalogue {
    /// `comment` tells apart texts that are the same in English. It may be empty.
    pub fn get(&self, context: &str, source: &str, comment: &str) -> Option<&str> {
        self.form(context, source, comment, 0)
    }

    /// The form for `n` things.
    pub fn plural(&self, context: &str, source: &str, comment: &str, n: usize) -> Option<&str> {
        self.form(context, source, comment, plural::form(&self.plural_rules, n))
    }

    /// `lrelease` drops comments that nothing needs, so a text is also looked up without its own.
    fn form(&self, context: &str, source: &str, comment: &str, form: usize) -> Option<&str> {
        let find = |comment| self.messages.get(&key(context, source, comment))?.get(form);
        let text = find(comment).or_else(|| find(""))?;
        (!text.is_empty()).then_some(text)
    }

    /// Takes over the translation of a text without plural forms, if `other` has one.
    pub fn copy_from(&mut self, other: &Self, context: &str, source: &str) {
        if let Some(text) = other.get(context, source, "") {
            self.messages.insert(key(context, source, ""), vec![text.to_owned()]);
        }
    }

    pub fn len(&self) -> usize {
        self.messages.len()
    }

    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }

    /// Qt's byte code for the choice of the plural form.
    pub fn plural_rules(&self) -> &[u8] {
        &self.plural_rules
    }

    /// Every message in a fixed order, to compare two catalogues.
    pub fn listing(&self) -> String {
        let mut lines: Vec<_> =
            self.messages.iter().map(|(key, forms)| format!("{key}\0{}\0\0", forms.join("\0"))).collect();
        lines.sort();
        lines.concat()
    }
}

/// `de_DE`, then `de`. `QTranslator::load` shortens names in the same way.
pub fn fallbacks(locale: &str) -> impl Iterator<Item = &str> {
    successors(Some(locale), |name| Some(&name[..name.rfind(['_', '.'])?]))
}

/// The locale of the system in Qt's form, such as `de_DE`, or `C`.
pub fn system_locale() -> String {
    let variables = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().filter_map(|name| std::env::var(name).ok());
    let value = variables.into_iter().find(|value| !value.is_empty()).unwrap_or_default();
    let name = value.split(['.', '@']).next().unwrap_or_default();
    if name.is_empty() || name == "POSIX" { "C".to_owned() } else { name.to_owned() }
}
