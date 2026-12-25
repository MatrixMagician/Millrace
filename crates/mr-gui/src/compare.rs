//! Ported from upstream's `src/base/utils/compare.cpp`.

use std::cmp::Ordering;

/// Ignores case and compares numbers by their value, so that `file 9` comes before `file 10`.
/// Sorting a long list calls this very often, so it does not allocate.
pub fn natural(left: &str, right: &str) -> Ordering {
    let start = same_start(left, right);
    let (mut left, mut right) = (&left[start..], &right[start..]);
    loop {
        let (Some(a), Some(b)) = (left.chars().next(), right.chars().next()) else {
            return left.len().cmp(&right.len());
        };
        let order = if a.is_ascii_digit() && b.is_ascii_digit() {
            let (number_a, number_b);
            (number_a, left) = split_number(left);
            (number_b, right) = split_number(right);
            // Without zeros in front, the longer number is the greater one.
            number_a.len().cmp(&number_b.len()).then_with(|| number_a.cmp(number_b))
        } else {
            (left, right) = (&left[a.len_utf8()..], &right[b.len_utf8()..]);
            if a == b {
                Ordering::Equal
            } else if a.is_ascii() && b.is_ascii() {
                a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase())
            } else {
                a.to_lowercase().cmp(b.to_lowercase())
            }
        };
        if order.is_ne() {
            return order;
        }
    }
}

/// The length of what both texts start with. It ends before a number that may go on, and between two characters.
fn same_start(left: &str, right: &str) -> usize {
    let same = left.bytes().zip(right.bytes()).take_while(|(a, b)| a == b).count();
    let is_end = |end: &usize| {
        let follows_digit = *end > 0 && left.as_bytes()[*end - 1].is_ascii_digit();
        !follows_digit && left.is_char_boundary(*end) && right.is_char_boundary(*end)
    };
    (0..=same).rev().find(is_end).unwrap_or(0)
}

/// The number at the start, without zeros in front, and the rest.
fn split_number(text: &str) -> (&str, &str) {
    let end = text.bytes().position(|byte| !byte.is_ascii_digit()).unwrap_or(text.len());
    let (number, rest) = text.split_at(end);
    (number.trim_start_matches('0'), rest)
}

/// As Qt compares texts that do not count as names.
pub fn ignoring_case(left: &str, right: &str) -> Ordering {
    left.chars().flat_map(char::to_lowercase).cmp(right.chars().flat_map(char::to_lowercase))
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
            ("a02", "a2", Equal),
            ("", "", Equal),
            ("é1", "É2", Less),
            // The first bytes of these letters are the same.
            ("aé", "aè", Greater),
            ("a19", "a110", Less),
            ("a1b", "a10", Less),
            ("a10", "a1", Greater),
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
