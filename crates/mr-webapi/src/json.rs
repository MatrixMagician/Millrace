//! JSON as Qt writes it: keys in order, and doubles without a fraction as integers.

use std::io;

use serde::Serialize;
use serde_json::Value;
use serde_json::ser::{Formatter, Serializer};

struct Qt;

impl Formatter for Qt {
    fn write_f64<W: ?Sized + io::Write>(&mut self, writer: &mut W, value: f64) -> io::Result<()> {
        if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
            return write!(writer, "{}", value as i64);
        }
        // The shortest text that reads back as the same number, as in Qt.
        write!(writer, "{value}")
    }
}

pub fn to_bytes(mut value: Value) -> Vec<u8> {
    value.sort_all_objects();
    let mut bytes = Vec::new();
    value.serialize(&mut Serializer::with_formatter(&mut bytes, Qt)).expect("a JSON value always serialises");
    bytes
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::to_bytes;

    #[test]
    fn numbers_and_keys_look_like_qts() {
        let value = json!({"b": 1.0, "a": {"d": -2.0, "c": 0.5}});
        assert_eq!(to_bytes(value), br#"{"a":{"c":0.5,"d":-2},"b":1}"#);
    }
}
