//! Runs a test in another language. A process keeps its language, so such a test gets a process of its own.

use std::process::Command;

use super::Outcome;

const LANGUAGE: &str = "MILLRACE_TEST_LANGUAGE";

/// Has to run before the first widget exists.
pub fn choose() -> Outcome {
    let Ok(locale) = std::env::var(LANGUAGE) else { return Ok(()) };
    let loaded = mr_i18n::init(&locale);
    if loaded.has_translation { Ok(()) } else { Err(format!("no translation for {locale}").into()) }
}

/// Runs `body` in the language `locale`. `name` is the one that the test has in the list.
pub fn in_language(locale: &str, name: &str, body: impl FnOnce() -> Outcome) -> Outcome {
    if std::env::var_os(LANGUAGE).is_some() {
        return body();
    }
    let status =
        Command::new(std::env::current_exe()?).env(LANGUAGE, locale).env("MILLRACE_TEST_ONLY", name).status()?;
    if status.success() { Ok(()) } else { Err(format!("failed in the language {locale}: {status}").into()) }
}
