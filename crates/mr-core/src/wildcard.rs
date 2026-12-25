/// `QRegularExpression::wildcardToRegularExpression`, not anchored and not for paths. The result is
/// for PCRE, as in Qt.
pub fn wildcard_to_regex(wildcard: &str) -> String {
    let mut regex = String::new();
    let mut letters = wildcard.chars().peekable();
    while let Some(letter) = letters.next() {
        match letter {
            '*' => {
                while letters.next_if_eq(&'*').is_some() {}
                regex += r"[\d\D]*";
            }
            '?' => regex += r"[\d\D]",
            '\\' | '$' | '(' | ')' | '+' | '.' | '^' | '{' | '|' | '}' => regex.extend(['\\', letter]),
            '[' => {
                regex.push('[');
                if letters.next_if_eq(&'!').is_some() {
                    regex.push('^');
                }
                regex.extend(letters.next_if_eq(&']'));
                while let Some(letter) = letters.next_if(|letter| *letter != ']') {
                    if letter == '\\' {
                        regex.push('\\');
                    }
                    regex.push(letter);
                }
            }
            other => regex.push(other),
        }
    }
    regex
}
