//! Qt's plural rules. Ported from `numerus.cpp` in Qt's linguist and from `numerusHelper` in `qtranslator.cpp`.
//!
//! A rule is a condition on the number, and the first one that holds selects its form. If none holds, the last form is
//! meant, which has no rule.

use anyhow::{Result, bail};

const EQUAL: u8 = 1;
const LESS: u8 = 2;
const AT_MOST: u8 = 3;
const BETWEEN: u8 = 4;
const OPERATORS: u8 = 7;

const NOT: u8 = 8;
const MOD_10: u8 = 0x10;
const MOD_100: u8 = 0x20;
const LEADING_THOUSANDS: u8 = 0x40;

const AND: u8 = 0xfd;
const OR: u8 = 0xfe;
const NEXT_RULE: u8 = 0xff;

/// The rules for a language as a `.ts` file names it. Qt knows none for names such as `sr@latin`, and these then have
/// one form.
#[rustfmt::skip]
pub fn rules(language: &str) -> Result<&'static [u8]> {
    Ok(match language {
        "az@latin" | "fa" | "hu" | "id" | "ja" | "ko" | "ltg" | "ms_MY" | "sr@latin" | "th" | "tr" | "uz@Latn"
        | "vi" | "zh" | "zh_HK" | "zh_TW" => &[],
        "bg" | "ca" | "da" | "de" | "el" | "en" | "en_AU" | "en_GB" | "eo" | "es" | "et" | "eu" | "fi" | "gl"
        | "he" | "hi_IN" | "it" | "ka" | "kk" | "mn_MN" | "nb" | "ne_NP" | "nl" | "oc" | "sq" | "sv" => &[EQUAL, 1],
        "fr" | "hy" | "pt" | "pt_BR" => &[AT_MOST, 1],
        "cs" | "sk" => &[EQUAL, 1, NEXT_RULE, BETWEEN, 2, 4],
        "is" => &[MOD_10 | EQUAL, 1, AND, MOD_100 | NOT | EQUAL, 11],
        "lv_LV" => &[MOD_10 | EQUAL, 1, AND, MOD_100 | NOT | EQUAL, 11, NEXT_RULE, NOT | EQUAL, 0],
        "lt" => &[
            MOD_10 | EQUAL, 1, AND, MOD_100 | NOT | EQUAL, 11, NEXT_RULE,
            MOD_10 | NOT | EQUAL, 0, AND, MOD_100 | NOT | BETWEEN, 10, 19,
        ],
        "be" | "bs" | "hr" | "ru" | "sr" | "uk" => &[
            MOD_10 | EQUAL, 1, AND, MOD_100 | NOT | EQUAL, 11, NEXT_RULE,
            MOD_10 | BETWEEN, 2, 4, AND, MOD_100 | NOT | BETWEEN, 10, 19,
        ],
        "pl" => &[EQUAL, 1, NEXT_RULE, MOD_10 | BETWEEN, 2, 4, AND, MOD_100 | NOT | BETWEEN, 10, 19],
        "ro" => &[EQUAL, 1, NEXT_RULE, EQUAL, 0, OR, MOD_100 | BETWEEN, 1, 19],
        "sl" => &[MOD_100 | EQUAL, 1, NEXT_RULE, MOD_100 | EQUAL, 2, NEXT_RULE, MOD_100 | BETWEEN, 3, 4],
        "ar" => &[
            EQUAL, 0, NEXT_RULE, EQUAL, 1, NEXT_RULE, EQUAL, 2, NEXT_RULE,
            MOD_100 | BETWEEN, 3, 10, NEXT_RULE, MOD_100 | NOT | LESS, 11,
        ],
        _ => bail!("the plural rules for {language} are missing"),
    })
}

/// How many forms a language with these rules has.
pub fn forms(rules: &[u8]) -> usize {
    if rules.is_empty() { 1 } else { rules.split(|&byte| byte == NEXT_RULE).count() + 1 }
}

/// Which form belongs to `n`. The operands are all smaller than the codes that separate the conditions.
pub fn form(rules: &[u8], n: usize) -> usize {
    if rules.is_empty() {
        return 0;
    }
    let mut rules_in_order = rules.split(|&byte| byte == NEXT_RULE);
    let holds_all = |conditions: &[u8]| conditions.split(|&byte| byte == AND).all(|condition| holds(condition, n));
    let found = rules_in_order.position(|rule| rule.split(|&byte| byte == OR).any(holds_all));
    found.unwrap_or(forms(rules) - 1)
}

fn holds(condition: &[u8], mut n: usize) -> bool {
    let &[code, first, ref rest @ ..] = condition else {
        return false;
    };
    if code & MOD_10 != 0 {
        n %= 10;
    } else if code & MOD_100 != 0 {
        n %= 100;
    } else if code & LEADING_THOUSANDS != 0 {
        while n >= 1000 {
            n /= 1000;
        }
    }
    let first = usize::from(first);
    let is_true = match code & OPERATORS {
        EQUAL => n == first,
        LESS => n < first,
        AT_MOST => n <= first,
        BETWEEN => rest.first().is_some_and(|&last| (first..=usize::from(last)).contains(&n)),
        _ => false,
    };
    is_true != (code & NOT != 0)
}

#[cfg(test)]
mod tests {
    use super::{form, forms, rules};

    /// Qt's own choices for 0 to 1200 things, by the oracle `plural-forms`.
    #[test]
    fn chooses_the_plural_form_that_qt_chooses() {
        let recorded = include_str!("../testdata/plural-forms.tsv");
        for line in recorded.lines() {
            let (language, expected) = line.split_once('\t').unwrap();
            let rules = rules(language).unwrap();
            let chosen: String = (0..=1200).map(|n| form(rules, n).to_string()).collect();
            assert_eq!(chosen, expected, "{language}");
            let highest = expected.bytes().max().unwrap() - b'0';
            assert!(usize::from(highest) < forms(rules), "{language}");
        }
        assert_eq!(recorded.lines().count(), 61);
    }

    #[test]
    fn a_language_without_known_rules_stops_the_build() {
        assert!(rules("tlh").is_err());
    }

    /// The rules of a `.qm` file can be anything.
    #[test]
    fn damaged_rules_do_not_panic() {
        for rules in [&[0xff][..], &[0xfd, 0xfe, 0xff], &[4, 1], &[1], &[0, 0], &[0x7f, 0xff, 1]] {
            assert!(form(rules, 5) < forms(rules), "{rules:?}");
        }
    }
}
