//! Starts the programs that the user wants to run for a torrent. Ported from
//! `Application::runExternalProgram` and `Utils::String::splitCommand`.

use mr_config::SettingsStore;
use mr_core::{Log, LogKind, Tag, TorrentView};
use mr_engine::close_descriptors_on_exec;
use tokio::process::Command;

pub fn torrent_added(settings: &SettingsStore, log: &Log, torrent: &TorrentView) {
    if settings.get("AutoRun/OnTorrentAdded/Enabled", false) {
        run(&settings.get("AutoRun/OnTorrentAdded/Program", String::new()), log, torrent);
    }
}

pub fn torrent_finished(settings: &SettingsStore, log: &Log, torrent: &TorrentView) {
    if settings.get("AutoRun/enabled", false) {
        run(&settings.get("AutoRun/program", String::new()), log, torrent);
    }
}

/// There is no shell in between, because the name of a torrent could hold commands for it.
fn run(template: &str, log: &Log, torrent: &TorrentView) {
    let template = template.trim();
    let fill = |text: &str| fill(text, |letter| value(torrent, letter));
    let mut arguments = split(template).into_iter().map(|argument| fill(without_quotes(&argument)));
    let Some(program) = arguments.next() else { return };
    let what = if start(&program, arguments) { "Running external program" } else { "Failed to run external program" };
    log.add(LogKind::Normal, format!("{what}. Torrent: \"{}\". Command: `{}`", torrent.name, fill(template)));
}

/// Runs a command of a plugin. Returns false if it did not start.
pub fn execute(command: &str) -> bool {
    let mut arguments = split(command).into_iter().map(|argument| without_quotes(&argument).to_owned());
    arguments.next().is_some_and(|program| start(&program, arguments))
}

fn start(program: &str, arguments: impl Iterator<Item = String>) -> bool {
    close_descriptors_on_exec();
    // In a group of its own, Ctrl+C in our terminal does not end it.
    let Ok(mut program) = Command::new(program).args(arguments).process_group(0).spawn() else { return false };
    // Only to clear it from the list of processes.
    tokio::spawn(async move { program.wait().await });
    true
}

fn value(torrent: &TorrentView, letter: char) -> Option<String> {
    let hash = |is_known: bool, hash: &[u8]| {
        if is_known { hash.iter().map(|byte| format!("{byte:02x}")).collect() } else { "-".to_owned() }
    };
    let metadata = torrent.metadata.as_ref();
    Some(match letter {
        'C' => metadata.map_or("-1".to_owned(), |_| torrent.files.len().to_string()),
        'D' => torrent.save_path.to_string(),
        'F' => torrent.content_path().to_string(),
        'G' => torrent.tags.iter().map(Tag::as_str).collect::<Vec<_>>().join(","),
        'I' => hash(torrent.hashes.has_v1, &torrent.hashes.v1),
        'J' => hash(torrent.hashes.has_v2, &torrent.hashes.v2),
        'K' => torrent.id.to_string(),
        'L' => torrent.category.clone(),
        'M' => torrent.comment.clone(),
        'N' => torrent.name.clone(),
        'R' => torrent.root_path().to_string(),
        'T' => torrent.current_tracker().to_owned(),
        'Z' => metadata.map_or(-1, |metadata| metadata.total_size).to_string(),
        _ => return None,
    })
}

/// Goes from the end to the start, so that `%%N` is a percent sign and the name.
fn fill(template: &str, value: impl Fn(char) -> Option<String>) -> String {
    let mut letters: Vec<char> = template.chars().collect();
    let mut next = letters.len().checked_sub(2);
    while let Some(index) = next {
        let is_mark = letters[index] == '%';
        if is_mark && let Some(value) = value(letters[index + 1]) {
            letters.splice(index..index + 2, value.chars());
        }
        next = index.checked_sub(if is_mark { 2 } else { 1 });
    }
    letters.into_iter().collect()
}

/// Splits at spaces outside of quotes. The quotes stay.
fn split(command: &str) -> Vec<String> {
    let mut parts = vec![String::new()];
    let mut in_quotes = false;
    for letter in command.chars() {
        in_quotes ^= letter == '"';
        if letter == ' ' && !in_quotes {
            parts.push(String::new());
        } else if let Some(part) = parts.last_mut() {
            part.push(letter);
        }
    }
    parts.retain(|part| !part.is_empty());
    parts
}

fn without_quotes(argument: &str) -> &str {
    if argument.starts_with('"') && argument.ends_with('"') {
        argument.get(1..argument.len() - 1).unwrap_or_default()
    } else {
        argument
    }
}

#[cfg(test)]
mod tests {
    use super::{fill, split, without_quotes};

    #[test]
    fn a_command_is_split_as_in_upstream() {
        let parts = |command| split(command).iter().map(|part| without_quotes(part).to_owned()).collect::<Vec<_>>();
        assert_eq!(parts("  a  b "), ["a", "b"]);
        assert_eq!(parts(r#""/a b/c" "" "%N""#), ["/a b/c", "", "%N"]);
        assert_eq!(parts(r#"a --name="b c" "d"e"#), ["a", r#"--name="b c""#, r#""d"e"#]);
        assert_eq!(parts(r#"a "b c"#), ["a", r#""b c"#]);
        assert_eq!(parts(r#"a ""#), ["a", ""]);
        assert!(parts("").is_empty() && parts("  ").is_empty());
    }

    #[test]
    fn values_are_filled_in_once() {
        let value = |letter| match letter {
            'N' => Some("%L é".to_owned()),
            'L' => Some("N".to_owned()),
            _ => None,
        };
        let cases = [
            ("%N", "%L é"),
            ("é%N-%L", "é%L é-N"),
            ("%%N", "%%L é"),
            ("%%%L", "%%N"),
            ("%%L", "%N"),
            ("%x %", "%x %"),
            ("%", "%"),
            ("", ""),
        ];
        for (template, filled) in cases {
            assert_eq!(fill(template, value), filled, "{template}");
        }
    }
}
