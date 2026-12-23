use std::cmp::Ordering;

/// A label on a torrent. Tags sort without regard to case and with numbers by value.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Tag(String);

impl Tag {
    /// `None` for blank text and for text with a comma, which separates tags in lists.
    pub fn new(text: &str) -> Option<Self> {
        let text = text.trim();
        (!text.is_empty() && !text.contains(',')).then(|| Self(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Ord for Tag {
    fn cmp(&self, other: &Self) -> Ordering {
        // Upstream treats tags that differ only in case as different tags.
        natural_cmp(&self.0, &other.0).then_with(|| self.0.cmp(&other.0))
    }
}

impl PartialOrd for Tag {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Compares runs of digits by value and everything else character by character, ignoring case.
pub fn natural_cmp(left: &str, right: &str) -> Ordering {
    let (mut left, mut right) = (left, right);
    loop {
        let (Some(a), Some(b)) = (left.chars().next(), right.chars().next()) else {
            return left.len().cmp(&right.len());
        };
        if a.is_ascii_digit() && b.is_ascii_digit() {
            let (number_a, rest_a) = split_number(left);
            let (number_b, rest_b) = split_number(right);
            let order = number_a.len().cmp(&number_b.len()).then_with(|| number_a.cmp(number_b));
            if order != Ordering::Equal {
                return order;
            }
            (left, right) = (rest_a, rest_b);
            continue;
        }
        let order = a.to_lowercase().cmp(b.to_lowercase());
        if order != Ordering::Equal {
            return order;
        }
        (left, right) = (&left[a.len_utf8()..], &right[b.len_utf8()..]);
    }
}

fn split_number(text: &str) -> (&str, &str) {
    text.split_at(text.find(|c: char| !c.is_ascii_digit()).unwrap_or(text.len()))
}

#[cfg(test)]
mod tests {
    use super::{Tag, natural_cmp};

    #[test]
    fn tags_are_trimmed_and_reject_commas() {
        assert_eq!(Tag::new("  a b ").unwrap().as_str(), "a b");
        assert!(Tag::new(" ").is_none() && Tag::new("a,b").is_none());
    }

    #[test]
    fn numbers_sort_by_value() {
        let mut names = ["b", "a10", "A2", "a", "a2b", "a02"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(names, ["a", "A2", "a2b", "a02", "a10", "b"]);
    }
}
