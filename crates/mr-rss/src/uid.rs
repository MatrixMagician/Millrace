use std::fmt;

/// Names the files of a feed. Written as Qt writes a `QUuid`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Uid([u8; 16]);

impl Uid {
    pub fn random() -> Self {
        let mut bytes: [u8; 16] = rand::random();
        bytes[6] = bytes[6] & 0x0f | 0x40;
        bytes[8] = bytes[8] & 0x3f | 0x80;
        Self(bytes)
    }

    pub fn parse(text: &str) -> Option<Self> {
        let digits: String = text.trim_start_matches('{').trim_end_matches('}').split('-').collect();
        if digits.len() != 32 || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        let number = u128::from_str_radix(&digits, 16).ok().filter(|number| *number != 0)?;
        Some(Self(number.to_be_bytes()))
    }

    pub fn hex(self) -> String {
        self.0.iter().map(|byte| format!("{byte:02x}")).collect()
    }
}

impl fmt::Display for Uid {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let hex = self.hex();
        write!(formatter, "{{{}-{}-{}-{}-{}}}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
    }
}
