use std::net::Ipv4Addr;

/// As `QHostAddress`, which reads one to four numbers and lets the last fill the rest of the address.
pub fn parse_ipv4(text: &str) -> Option<Ipv4Addr> {
    let mut numbers = text.split('.').map(parse_number).collect::<Option<Vec<u32>>>()?;
    let last = numbers.pop().filter(|_| numbers.len() < 4)?;
    let rest = 32 - 8 * numbers.len();
    if numbers.iter().any(|number| *number > 255) || u64::from(last) >> rest != 0 {
        return None;
    }
    let head = numbers.iter().zip([24, 16, 8]).fold(0, |head, (number, shift)| head | number << shift);
    Some((head | last).into())
}

/// The prefix picks the base, as in C.
fn parse_number(text: &str) -> Option<u32> {
    let (digits, base) = match text.get(..2).map(str::to_ascii_lowercase).as_deref() {
        Some("0x") => (&text[2..], 16),
        Some("0b") => (&text[2..], 2),
        Some(_) if text.starts_with('0') => (&text[1..], 8),
        _ => (text, 10),
    };
    let is_plain = digits.bytes().all(|byte| byte.is_ascii_alphanumeric());
    is_plain.then(|| u32::from_str_radix(digits, base).ok())?
}

/// The expected values come from Qt 6.8.
#[cfg(test)]
mod tests {
    use super::parse_ipv4;

    #[test]
    fn short_ipv4_addresses() {
        for (text, expected) in [
            ("1", "0.0.0.1"),
            ("1.2", "1.0.0.2"),
            ("1.65535", "1.0.255.255"),
            ("0x1.2.3.4", "1.2.3.4"),
            ("010.1.1.1", "8.1.1.1"),
            ("4294967295", "255.255.255.255"),
        ] {
            assert_eq!(parse_ipv4(text).map(|ip| ip.to_string()).as_deref(), Some(expected), "{text}");
        }
        for text in ["", "1.", "256.1.1.1", "1.2.3.4.5", "1.2.3.256", "host"] {
            assert_eq!(parse_ipv4(text), None, "{text}");
        }
    }
}
