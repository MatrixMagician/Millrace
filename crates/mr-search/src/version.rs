//! Ported from `Version<3, 1>` in upstream's `src/base/utils/version.h`.

use std::fmt::{self, Display, Formatter};

/// Up to three numbers. Without a valid version it is 0.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version([i32; 3]);

impl Version {
    pub const fn new(major: i32, minor: i32, revision: i32) -> Self {
        Self([major, minor, revision])
    }

    /// `None` for what upstream calls invalid, which includes 0.
    pub fn parse(text: &str) -> Option<Self> {
        let mut version = Self::default();
        for (index, part) in text.split('.').enumerate() {
            *version.0.get_mut(index)? = part.trim().parse().ok().filter(|number| *number >= 0)?;
        }
        Some(version).filter(|version| *version != Self::default())
    }
}

/// Without zeros at the end.
impl Display for Version {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        let [major, minor, revision] = self.0;
        write!(formatter, "{major}")?;
        if minor != 0 || revision != 0 {
            write!(formatter, ".{minor}")?;
        }
        if revision != 0 {
            write!(formatter, ".{revision}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::Version;

    #[test]
    fn versions() {
        let shown = |text: &str| Version::parse(text).map(|version| version.to_string());
        for (text, expected) in [("1.2\n", "1.2"), ("3.0", "3"), ("1.0.1", "1.0.1"), ("+1. 2", "1.2")] {
            assert_eq!(shown(text).as_deref(), Some(expected), "{text:?}");
        }
        for text in ["", "0", "0.0", "1.", "1.x", "1.2.3.4", "-1.2", "99999999999"] {
            assert_eq!(shown(text), None, "{text:?}");
        }
        assert!(Version::parse("1.10") > Version::parse("1.9.9"));
        assert_eq!(Version::default().to_string(), "0");
    }
}
