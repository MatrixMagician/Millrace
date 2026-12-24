//! Ported from upstream's `src/base/utils/compare.cpp`.

use std::cmp::Ordering;
use std::iter::Peekable;
use std::str::Chars;

/// Ignores case and compares numbers by their value, so that `file 9` comes before `file 10`.
pub fn natural(left: &str, right: &str) -> Ordering {
    let (mut left, mut right) = (left.chars().peekable(), right.chars().peekable());
    loop {
        let (Some(&a), Some(&b)) = (left.peek(), right.peek()) else {
            return left.peek().is_some().cmp(&right.peek().is_some());
        };
        let order = if a.is_ascii_digit() && b.is_ascii_digit() {
            let (a, b) = (number(&mut left), number(&mut right));
            // Without zeros in front, the longer number is the greater one.
            a.len().cmp(&b.len()).then_with(|| a.cmp(&b))
        } else {
            left.next();
            right.next();
            if a == b { Ordering::Equal } else { a.to_lowercase().cmp(b.to_lowercase()) }
        };
        if order.is_ne() {
            return order;
        }
    }
}

fn number(text: &mut Peekable<Chars<'_>>) -> String {
    let mut digits = String::new();
    while let Some(digit) = text.next_if(char::is_ascii_digit) {
        if digit != '0' || !digits.is_empty() {
            digits.push(digit);
        }
    }
    digits
}

/// A negative value is unknown and comes last.
pub fn known_first<T: PartialOrd + Default>(left: T, right: T) -> Ordering {
    let is_known = |value: &T| *value >= T::default();
    match (is_known(&left), is_known(&right)) {
        (true, true) => left.partial_cmp(&right).unwrap_or(Ordering::Equal),
        (left, right) => right.cmp(&left),
    }
}

#[cfg(test)]
mod tests {
    use std::cmp::Ordering::{Equal, Greater, Less};

    use super::{known_first, natural};

    #[test]
    fn names() {
        for (left, right, order) in [
            ("file 9", "file 10", Less),
            ("File", "file", Equal),
            ("a", "ab", Less),
            ("b", "a10", Greater),
            ("a2b", "a2a", Greater),
            ("", "", Equal),
            ("é1", "É2", Less),
        ] {
            assert_eq!((natural(left, right), natural(right, left)), (order, order.reverse()), "{left} {right}");
        }
    }

    #[test]
    fn unknown_values_come_last() {
        assert_eq!(
            [known_first(1, 2), known_first(-1, 2), known_first(2, -1), known_first(-1, -2)],
            [Less, Greater, Less, Equal]
        );
        assert_eq!(known_first(f64::INFINITY, 1.0), Greater);
    }
}
