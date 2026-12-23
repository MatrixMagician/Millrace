//! Passwords and API keys. Ported from upstream's `src/base/utils/{password,apikey}.cpp`.

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use pbkdf2::pbkdf2_hmac_array;
use rand::Rng;
use sha2::Sha512;
use subtle::ConstantTimeEq;

const ROUNDS: u32 = 100_000;
const API_KEY_PREFIX: &str = "qbt_";
const API_KEY_LENGTH: usize = 28;

/// The form that the settings hold. It takes a noticeable time.
pub fn hash_password(password: &str) -> Vec<u8> {
    let salt: [u8; 16] = rand::random();
    let key = derive(password, &salt);
    format!("{}:{}", BASE64_STANDARD.encode(salt), BASE64_STANDARD.encode(key)).into_bytes()
}

/// It takes a noticeable time.
pub fn verify_password(hash: &[u8], password: &str) -> bool {
    let Some((salt, key)) = std::str::from_utf8(hash).ok().and_then(|hash| hash.split_once(':')) else {
        return false;
    };
    let (Ok(salt), Ok(key)) = (BASE64_STANDARD.decode(salt), BASE64_STANDARD.decode(key)) else {
        return false;
    };
    is_equal(&key, &derive(password, &salt))
}

fn derive(password: &str, salt: &[u8]) -> [u8; 64] {
    pbkdf2_hmac_array::<Sha512, 64>(password.as_bytes(), salt, ROUNDS)
}

/// The time it takes does not depend on where the difference is.
pub fn is_equal(left: &[u8], right: &[u8]) -> bool {
    left.ct_eq(right).into()
}

/// Letters and digits that are hard to confuse.
pub fn generate_password(length: usize) -> String {
    const ALPHABET: &[u8] = b"23456789ABCDEFGHIJKLMNPQRSTUVWXYZabcdefghjkmnpqrstuvwxyz";
    let mut random = rand::rng();
    (0..length).map(|_| char::from(ALPHABET[random.random_range(..ALPHABET.len())])).collect()
}

pub fn generate_api_key() -> String {
    API_KEY_PREFIX.to_owned() + &generate_password(API_KEY_LENGTH)
}

pub fn is_valid_api_key(key: &str) -> bool {
    key.strip_prefix(API_KEY_PREFIX).is_some_and(|rest| rest.encode_utf16().count() == API_KEY_LENGTH)
}

#[cfg(test)]
mod tests {
    use super::{generate_api_key, hash_password, is_valid_api_key, verify_password};

    #[test]
    fn verifies_what_upstream_wrote() {
        // From a settings file of upstream, with the password "parity-harness".
        let hash = b"BwcHBwcHBwcHBwcHBwcHBw==:\
            qtUwKauIbYfdR5LzK553lCcfpO17JIFmPPZAQMhcjlfau5zWWdFyURF867n2x9anyPbgi4IAOXQjQfgXylSLHw==";
        assert!(verify_password(hash, "parity-harness"));
        assert!(!verify_password(hash, "parity-harnesS"));
        for broken in [&b""[..], b"x", b":", b"BwcHBwcHBwcHBwcHBwcHBw==:", b"BwcH:BwcH:BwcH", b"\xff:\xff"] {
            assert!(!verify_password(broken, ""), "{broken:?}");
        }
    }

    #[test]
    fn a_new_hash_and_key_are_valid() {
        let hash = hash_password("\u{e9} secret");
        assert!(verify_password(&hash, "\u{e9} secret"));
        assert_ne!(hash, hash_password("\u{e9} secret"));
        assert!(is_valid_api_key(&generate_api_key()));
        assert!(!is_valid_api_key("qbt_short"));
    }
}
