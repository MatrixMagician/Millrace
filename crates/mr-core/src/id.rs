use std::fmt;
use std::str::FromStr;

use mr_engine::InfoHashes;

/// What upstream calls a torrent on disk and in the Web API.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TorrentId([u8; 20]);

impl TorrentId {
    /// The truncated v2 hash if there is one, else the v1 hash. The ID of a hybrid torrent that
    /// started from a v1 magnet link therefore changes when its metadata arrives.
    pub fn new(hashes: &InfoHashes) -> Self {
        if hashes.has_v2 {
            let mut id = [0; 20];
            id.copy_from_slice(&hashes.v2[..20]);
            Self(id)
        } else {
            Self(hashes.v1)
        }
    }

    /// The ID that a hybrid torrent has while only its v1 hash is known.
    pub fn from_v1(hash: [u8; 20]) -> Self {
        Self(hash)
    }
}

/// Bytes in hexadecimal digits. The Web API writes thousands of hashes for one answer.
pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let digits = bytes.iter().flat_map(|byte| [byte >> 4, byte & 15]);
    digits.map(|digit| char::from(DIGITS[usize::from(digit)])).collect()
}

impl fmt::Display for TorrentId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&hex(&self.0))
    }
}

impl fmt::Debug for TorrentId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, formatter)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("a torrent ID has 40 hexadecimal digits")]
pub struct ParseIdError;

impl FromStr for TorrentId {
    type Err = ParseIdError;

    fn from_str(text: &str) -> Result<Self, ParseIdError> {
        if text.len() != 40 || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(ParseIdError);
        }
        let mut id = [0; 20];
        for (byte, digits) in id.iter_mut().zip(0..) {
            *byte = u8::from_str_radix(&text[2 * digits..2 * digits + 2], 16).map_err(|_| ParseIdError)?;
        }
        Ok(Self(id))
    }
}
