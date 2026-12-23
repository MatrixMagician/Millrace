//! Evaluates `#if` blocks the way upstream's Linux build does, so that Windows, macOS and
//! libtorrent 1.2 code never reaches the inventory.

use anyhow::{Context, Result, bail};

const DEFINED: &[(&str, i64)] = &[
    ("Q_OS_LINUX", 1),
    ("Q_OS_UNIX", 1),
    ("ENABLE_PLUGINS", 1),
    ("QBT_APP_64BIT", 1),
    ("QBT_HAS_COLORSCHEME_OPTION", 1),
    ("QBT_USES_DBUS", 1),
    ("QBT_USES_LIBTORRENT2", 1),
    ("STACKTRACE", 1),
    ("TORRENT_USE_I2P", 1),
    ("TORRENT_USE_RTC", 1),
    // Qt 6.8.0 as QT_VERSION_CHECK encodes it.
    ("QT_VERSION", 0x060800),
];

/// Returns `source` with inactive lines blanked, so line numbers stay valid.
/// `gui` is false for `qbittorrent-nox`, which upstream builds with `DISABLE_GUI`.
pub fn linux(source: &str, libtorrent: i64, gui: bool) -> Result<String> {
    struct Block {
        parent_active: bool,
        taken: bool,
        active: bool,
    }
    let lookup = |name: &str| match name {
        "LIBTORRENT_VERSION_NUM" => Some(libtorrent),
        "DISABLE_GUI" if !gui => Some(1),
        _ => DEFINED
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| *value),
    };
    let mut blocks: Vec<Block> = Vec::new();
    let mut out = String::with_capacity(source.len());
    for (index, line) in source.lines().enumerate() {
        let context = || format!("line {}: {line}", index + 1);
        let active = blocks.last().is_none_or(|block| block.active);
        let directive = line
            .trim_start()
            .strip_prefix('#')
            .map(str::trim_start)
            .unwrap_or("");
        let word_end = directive
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(directive.len());
        let (word, rest) = directive.split_at(word_end);
        match word {
            "if" | "ifdef" | "ifndef" => {
                let value = active
                    && match word {
                        "if" => evaluate(rest, &lookup).with_context(context)?,
                        "ifdef" => lookup(first_word(rest)).is_some(),
                        _ => lookup(first_word(rest)).is_none(),
                    };
                blocks.push(Block {
                    parent_active: active,
                    taken: value,
                    active: value,
                });
            }
            "elif" | "else" => {
                let block = blocks.last_mut().with_context(context)?;
                let candidate = block.parent_active && !block.taken;
                block.active = candidate
                    && (word == "else" || evaluate(rest, &lookup).with_context(context)?);
                block.taken |= block.active;
            }
            "endif" => {
                blocks.pop().with_context(context)?;
            }
            _ if active => out.push_str(line),
            _ => {}
        }
        out.push('\n');
    }
    if !blocks.is_empty() {
        bail!("{} unterminated #if blocks", blocks.len());
    }
    Ok(out)
}

fn first_word(text: &str) -> &str {
    text.split_whitespace().next().unwrap_or("")
}

fn evaluate(text: &str, lookup: &dyn Fn(&str) -> Option<i64>) -> Result<bool> {
    let text = text.split("//").next().unwrap_or("");
    let mut parser = Parser {
        tokens: tokenize(text)?,
        position: 0,
        lookup,
    };
    let value = parser.binary(0)?;
    if let Some(token) = parser.peek() {
        bail!("unexpected {token:?}");
    }
    Ok(value != 0)
}

fn tokenize(text: &str) -> Result<Vec<String>> {
    let mut tokens = Vec::new();
    let mut rest = text.trim_start();
    while let Some(first) = rest.chars().next() {
        let length = if first.is_ascii_alphanumeric() || first == '_' {
            rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(rest.len())
        } else if ["&&", "||", ">=", "<=", "==", "!="]
            .iter()
            .any(|op| rest.starts_with(op))
        {
            2
        } else if "()!<>,".contains(first) {
            1
        } else {
            bail!("unsupported token at {rest:?}");
        };
        tokens.push(rest[..length].to_owned());
        rest = rest[length..].trim_start();
    }
    Ok(tokens)
}

struct Parser<'a> {
    tokens: Vec<String>,
    position: usize,
    lookup: &'a dyn Fn(&str) -> Option<i64>,
}

impl Parser<'_> {
    const LEVELS: [&'static [&'static str]; 4] =
        [&["||"], &["&&"], &["==", "!="], &["<", ">", "<=", ">="]];

    fn peek(&self) -> Option<&str> {
        self.tokens.get(self.position).map(String::as_str)
    }

    fn next(&mut self) -> Result<String> {
        let token = self
            .tokens
            .get(self.position)
            .context("unexpected end of expression")?;
        self.position += 1;
        Ok(token.clone())
    }

    fn expect(&mut self, wanted: &str) -> Result<()> {
        let token = self.next()?;
        if token != wanted {
            bail!("expected {wanted:?}, found {token:?}");
        }
        Ok(())
    }

    fn binary(&mut self, level: usize) -> Result<i64> {
        let Some(operators) = Self::LEVELS.get(level) else {
            return self.unary();
        };
        let mut left = self.binary(level + 1)?;
        while self.peek().is_some_and(|token| operators.contains(&token)) {
            let operator = self.next()?;
            let right = self.binary(level + 1)?;
            left = i64::from(match operator.as_str() {
                "||" => left != 0 || right != 0,
                "&&" => left != 0 && right != 0,
                "==" => left == right,
                "!=" => left != right,
                "<" => left < right,
                ">" => left > right,
                "<=" => left <= right,
                _ => left >= right,
            });
        }
        Ok(left)
    }

    fn unary(&mut self) -> Result<i64> {
        let token = self.next()?;
        match token.as_str() {
            "!" => Ok(i64::from(self.unary()? == 0)),
            "(" => {
                let value = self.binary(0)?;
                self.expect(")")?;
                Ok(value)
            }
            "defined" => {
                let mut name = self.next()?;
                if name == "(" {
                    name = self.next()?;
                    self.expect(")")?;
                }
                Ok(i64::from((self.lookup)(&name).is_some()))
            }
            "QT_VERSION_CHECK" => {
                self.expect("(")?;
                let mut version = 0;
                for separator in [",", ",", ")"] {
                    version = version << 8 | self.next()?.parse::<i64>()?;
                    self.expect(separator)?;
                }
                Ok(version)
            }
            number if number.starts_with(|c: char| c.is_ascii_digit()) => Ok(number.parse()?),
            // The preprocessor reads an undefined identifier as 0.
            name => Ok((self.lookup)(name).unwrap_or(0)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::linux;

    fn active(source: &str, libtorrent: i64) -> Vec<String> {
        let text = linux(source, libtorrent, true).unwrap();
        text.lines()
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn selects_the_linux_branch() {
        let source =
            "#ifdef Q_OS_WIN\nwin\n#elif defined(Q_OS_MACOS)\nmac\n#else\nlinux\n#endif\nall";
        assert_eq!(active(source, 20011), ["linux", "all"]);
    }

    #[test]
    fn compares_libtorrent_versions() {
        let source =
            "#if (LIBTORRENT_VERSION_NUM >= 20100) && TORRENT_USE_I2P\nnew\n#else\nold\n#endif";
        assert_eq!(active(source, 20011), ["old"]);
        assert_eq!(active(source, 20103), ["new"]);
    }

    #[test]
    fn defined_works_without_parentheses() {
        let source = "#if defined Q_OS_HAIKU\na\n#elif defined Q_OS_LINUX\nb\n#endif";
        assert_eq!(active(source, 20011), ["b"]);
    }

    #[test]
    fn nested_blocks_inside_an_inactive_block_stay_inactive() {
        let source = "#ifdef Q_OS_WIN\n#ifdef Q_OS_LINUX\na\n#else\nb\n#endif\n#endif\nc";
        assert_eq!(active(source, 20011), ["c"]);
    }

    #[test]
    fn only_the_first_true_branch_is_taken() {
        let source = "#if 1\na\n#elif 1\nb\n#else\nc\n#endif";
        assert_eq!(active(source, 20011), ["a"]);
    }

    #[test]
    fn keeps_line_numbers() {
        let text = linux("#ifdef Q_OS_WIN\nx\n#endif\ny", 20011, true).unwrap();
        assert_eq!(text.lines().nth(3), Some("y"));
    }

    #[test]
    fn rejects_an_unterminated_block() {
        assert!(linux("#if 1\nx", 20011, true).is_err());
    }
}
