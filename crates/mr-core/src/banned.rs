//! Addresses that the user banned. Ported from `parseIPRange` in upstream's `net.cpp`, which reads
//! them as Qt's `QHostAddress` does.

use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};

use mr_engine::IpFilter;
use mr_net::parse_ipv4;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Address {
    V4(Ipv4Addr),
    /// With the name of an interface, which means nothing to the filter.
    V6(Ipv6Addr, Option<String>),
}

impl Address {
    fn parse(text: &str) -> Option<Self> {
        if !text.contains(':') {
            return parse_ipv4(text).map(Self::V4);
        }
        let (address, scope) = text.split_once('%').unwrap_or((text, ""));
        Some(Self::V6(address.parse().ok()?, Some(scope.to_owned()).filter(|scope| !scope.is_empty())))
    }
}

impl fmt::Display for Address {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (address, scope) = match self {
            Self::V4(address) => return address.fmt(formatter),
            Self::V6(address, scope) => (address, scope),
        };
        match address.segments() {
            [0, 0, 0, 0, 0, 0, high, _] if high != 0 => {
                let [.., a, b, c, d] = address.octets();
                write!(formatter, "::{a}.{b}.{c}.{d}")?;
            }
            _ => write!(formatter, "{address}")?,
        }
        scope.as_ref().map_or(Ok(()), |scope| write!(formatter, "%{scope}"))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Range {
    first: Address,
    last: Address,
}

impl Range {
    /// One address, `first - last`, `address/prefix` or `address/mask`.
    fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if let Some((first, last)) = text.split_once('-') {
            return Self::new(Address::parse(first.trim())?, Address::parse(last.trim())?);
        }
        if let Some((address, prefix)) = text.split_once('/') {
            return if address.contains(':') { subnet_v6(address, prefix) } else { subnet_v4(address, prefix) };
        }
        let address = Address::parse(text)?;
        Some(Self { first: address.clone(), last: address })
    }

    fn new(first: Address, last: Address) -> Option<Self> {
        let is_ordered = match (&first, &last) {
            (Address::V4(first), Address::V4(last)) => first <= last,
            // Upstream looks at the first byte only.
            (Address::V6(first, _), Address::V6(last, _)) => first.octets()[0] <= last.octets()[0],
            _ => false,
        };
        is_ordered.then_some(Self { first, last })
    }

    fn is_single(&self) -> bool {
        match (&self.first, &self.last) {
            (Address::V6(first, _), Address::V6(last, _)) => first == last,
            (first, last) => first == last,
        }
    }
}

/// Qt allows spaces and a plus sign here.
fn parse_decimal(text: &str) -> Option<u32> {
    text.trim().parse().ok()
}

/// Missing numbers are 0 here, unlike in a single address.
fn subnet_v4(address: &str, prefix: &str) -> Option<Range> {
    let prefix = if prefix.contains('.') {
        let mask = parse_ipv4(prefix)?.to_bits();
        (mask.count_ones() == mask.leading_ones()).then(|| mask.leading_ones())?
    } else {
        parse_decimal(prefix).filter(|prefix| *prefix <= 32)?
    };
    let numbers = address.strip_suffix('.').unwrap_or(address).split('.').map(parse_decimal);
    let numbers = numbers.collect::<Option<Vec<u32>>>()?;
    if numbers.len() > 4 || numbers.iter().any(|number| *number > 255) {
        return None;
    }
    let address = numbers.iter().zip([24, 16, 8, 0]).fold(0, |address, (number, shift)| address | number << shift);
    // Upstream takes a prefix of 0 for the single address 0.0.0.0.
    let host = if prefix == 0 { 0 } else { u32::MAX.checked_shr(prefix).unwrap_or(0) };
    let network = if prefix == 0 { 0 } else { address & !host };
    let address = |bits: u32| Address::V4(bits.into());
    Some(Range { first: address(network), last: address(network | host) })
}

fn subnet_v6(address: &str, prefix: &str) -> Option<Range> {
    let prefix = parse_decimal(prefix).filter(|prefix| *prefix <= 128)?;
    let address = Address::parse(address)?;
    let bits = match &address {
        Address::V6(bits, _) if prefix < 128 => bits.to_bits(),
        _ => return Some(Range { first: address.clone(), last: address }),
    };
    let host = u128::MAX >> prefix;
    let address = |bits: u128| Address::V6(bits.into(), None);
    Some(Range { first: address(bits & !host), last: address(bits | host) })
}

impl fmt::Display for Range {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_single() { self.first.fmt(formatter) } else { write!(formatter, "{} - {}", self.first, self.last) }
    }
}

/// The entries as upstream stores them, sorted and each once, and those that are no address.
pub(crate) fn clean_list(entries: &[String]) -> (Vec<String>, Vec<String>) {
    let (mut clean, mut rejected) = (Vec::new(), Vec::new());
    for entry in entries {
        match Range::parse(entry) {
            Some(range) => clean.push(range.to_string()),
            None => rejected.push(entry.clone()),
        }
    }
    clean.sort_unstable();
    clean.dedup();
    (clean, rejected)
}

/// The stored form of an address or a range that the user wrote. Unlike `clean_list`, it only takes IPv4 addresses with
/// four numbers, as upstream's dialog does.
pub fn parse_ban(text: &str) -> Option<String> {
    let is_strict = |address: &str| {
        let numbers: Vec<_> = address.split('.').filter(|number| !number.is_empty()).collect();
        let is_number = |number: &&str| {
            number.bytes().all(|byte| byte.is_ascii_digit()) && (*number == "0" || !number.starts_with('0'))
        };
        numbers.len() == 4 && numbers.iter().all(is_number)
    };
    let range = Range::parse(text)?;
    let addresses = text.split_once('/').map_or(text, |(address, _)| address);
    let is_v4 = matches!(range.first, Address::V4(_));
    (!is_v4 || addresses.split('-').all(|address| is_strict(address.trim()))).then(|| range.to_string())
}

pub(crate) fn ip_filter(entries: &[String]) -> IpFilter {
    let mut filter = IpFilter::default();
    for range in entries.iter().filter_map(|entry| Range::parse(entry)) {
        match (range.first, range.last) {
            (Address::V4(first), Address::V4(last)) => filter.v4.push(first..=last),
            // The engine refuses a reversed range, which upstream lets through.
            (Address::V6(first, _), Address::V6(last, _)) if first <= last => filter.v6.push(first..=last),
            _ => {}
        }
    }
    filter
}

#[cfg(test)]
mod tests {
    use super::{clean_list, ip_filter, parse_ban};

    /// What qBittorrent 5.3.1 made of each entry in `banned_IPs`. Empty stands for a rejected one.
    #[test]
    fn entries_are_read_like_upstream() {
        for (entry, stored) in [
            (" 127.0.0.1 ", "127.0.0.1"),
            ("1.2.3", "1.2.0.3"),
            ("010.1.1.1", "8.1.1.1"),
            ("10", "0.0.0.10"),
            ("1.65536", "1.1.0.0"),
            ("0x7f.1", "127.0.0.1"),
            ("0b11.1.1.1", "3.1.1.1"),
            ("0", "0.0.0.0"),
            ("4294967295", "255.255.255.255"),
            ("4294967296", ""),
            ("0x", ""),
            ("08.1.1.1", ""),
            ("1.2.3.", ""),
            ("1..2", ""),
            ("1.2.3.4.5", ""),
            ("256.1.1.1", ""),
            ("1.2.3.4a", ""),
            ("-1", ""),
            ("1 2", ""),
            ("", ""),
            ("10/8", "10.0.0.0 - 10.255.255.255"),
            ("10.1.2.3/8", "10.0.0.0 - 10.255.255.255"),
            ("010.1.1.1/8", "10.0.0.0 - 10.255.255.255"),
            ("1.2.3./24", "1.2.3.0 - 1.2.3.255"),
            ("1.2.3.4 /+8", "1.0.0.0 - 1.255.255.255"),
            ("1.2.3.4/255.255.0.0", "1.2.0.0 - 1.2.255.255"),
            ("1.2.3.4/255.0.255.0", ""),
            ("1.2.3.4/0", "0.0.0.0"),
            ("1.2.3.4/32", "1.2.3.4"),
            ("1.2.3.4/33", ""),
            ("1.2.3.4/", ""),
            ("10.0.0.1-10.0.0.1", "10.0.0.1"),
            ("1.2.3 - 1.2.4", "1.2.0.3 - 1.2.0.4"),
            ("10.0.0.2 - 10.0.0.1", ""),
            ("10.0.0.1 - ::1", ""),
            ("fe80::1%lo", "fe80::1%lo"),
            ("fe80::1%", "fe80::1"),
            ("fe80::1%lo/64", "fe80:: - fe80::ffff:ffff:ffff:ffff"),
            ("fe80::1%lo/128", "fe80::1%lo"),
            ("fe80::1%lo - fe80::9%lo", "fe80::1%lo - fe80::9%lo"),
            ("fe80::1%lo - fe80::1", "fe80::1%lo"),
            ("::1/0", ":: - ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff"),
            ("::1/129", ""),
            ("::ffff:1.2.3.4/120", "::ffff:1.2.3.0 - ::ffff:1.2.3.255"),
            ("::1.2.3.4", "::1.2.3.4"),
            ("::a:1.2.3.4", "::a:102:304"),
            ("1:0:0:0:2:0:0:3", "1::2:0:0:3"),
            ("1:0:2:3:4:5:6:7", "1:0:2:3:4:5:6:7"),
            ("2::1 - 1::5", "2::1 - 1::5"),
            ("[::1]", ""),
        ] {
            let (clean, rejected) = clean_list(&[entry.to_owned()]);
            assert_eq!(clean.first().map_or("", String::as_str), stored, "{entry:?}");
            assert_eq!(rejected.len(), usize::from(stored.is_empty()));
        }
    }

    #[test]
    fn the_user_has_to_write_whole_addresses() {
        for (text, stored) in [
            ("1.2.3.4", Some("1.2.3.4")),
            (" 10.0.0.1 - 10.0.0.9 ", Some("10.0.0.1 - 10.0.0.9")),
            ("10.1.2.3/8", Some("10.0.0.0 - 10.255.255.255")),
            ("0.0.0.0", Some("0.0.0.0")),
            ("::1", Some("::1")),
            ("1.2.3", None),
            ("010.1.1.1", None),
            ("0x7f.0.0.1", None),
            ("10/8", None),
            ("1.2.3 - 1.2.4", None),
            ("", None),
        ] {
            assert_eq!(parse_ban(text).as_deref(), stored, "{text:?}");
        }
    }

    #[test]
    fn a_list_is_sorted_and_becomes_a_filter() {
        let entries = ["b", "9.9.9.9", "10.0.0.1", "9.9.9.9/32"].map(str::to_owned);
        let (clean, _) = clean_list(&entries);
        assert_eq!(clean, ["10.0.0.1", "9.9.9.9"]);
        let filter = ip_filter(&["fe80::1%lo", "10.0.0.0/8", "2::1 - 1::5"].map(str::to_owned));
        assert_eq!((filter.v4.len(), filter.v6.len()), (1, 1));
    }
}
