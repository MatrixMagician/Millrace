//! Addresses, read and compared as Qt does. Ported from upstream's `src/base/utils/net.cpp`.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use mr_net::parse_ipv4;
use percent_encoding::percent_decode_str;

/// `QHostAddress::setAddress`. An IPv4 address may leave out parts, as in `127.1`.
pub fn parse_address(text: &str) -> Option<IpAddr> {
    if text.contains(':') { parse_ipv6(text).map(IpAddr::V6) } else { parse_ipv4(text).map(IpAddr::V4) }
}

/// The name of an interface may follow, as in `fe80::1%eth0`.
fn parse_ipv6(text: &str) -> Option<Ipv6Addr> {
    text.split('%').next()?.parse().ok()
}

/// `QHostAddress::isEqual`, which takes both loopback addresses for one, for example.
pub fn is_same(left: IpAddr, right: IpAddr) -> bool {
    match (left, right) {
        (IpAddr::V4(v4), IpAddr::V6(v6)) | (IpAddr::V6(v6), IpAddr::V4(v4)) => as_ipv4(v6) == Some(v4),
        _ => left == right,
    }
}

fn as_ipv4(address: Ipv6Addr) -> Option<Ipv4Addr> {
    if address == Ipv6Addr::LOCALHOST { Some(Ipv4Addr::LOCALHOST) } else { address.to_ipv4() }
}

pub fn is_loopback(address: IpAddr) -> bool {
    address.to_canonical().is_loopback()
}

/// Addresses that share the first `length` bits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Subnet {
    address: IpAddr,
    length: u32,
}

impl Subnet {
    /// `QHostAddress::parseSubnet`. Knows `10.0.0.0/8`, `10.0.0.0/255.0.0.0`, `10.` and `fd00::/8`.
    pub fn parse(text: &str) -> Option<Self> {
        let (address, length) = text.split_once('/').map_or((text, None), |(address, length)| (address, Some(length)));
        if address.contains(':') {
            let address = parse_ipv6(address)?;
            let length = length.map_or(Some(128), |length| length.parse().ok()).filter(|&length| length <= 128)?;
            return Some(Self { address: IpAddr::V6(address), length });
        }
        let parts: Vec<&str> = address.strip_suffix('.').unwrap_or(address).split('.').collect();
        let mut octets = [0; 4];
        for (index, part) in parts.iter().enumerate() {
            *octets.get_mut(index)? = part.parse().ok()?;
        }
        let length = match length {
            None => 8 * u32::try_from(parts.len()).ok()?,
            Some(mask) if mask.contains('.') => {
                let mask = u32::from(parse_ipv4(mask)?);
                (mask.leading_ones() == mask.count_ones()).then_some(mask.count_ones())?
            }
            Some(length) => length.parse().ok().filter(|&length| length <= 32)?,
        };
        Some(Self { address: IpAddr::V4(octets.into()), length })
    }

    fn contains(&self, address: IpAddr) -> bool {
        let differing_bits = match (self.address, address) {
            (IpAddr::V4(own), IpAddr::V4(other)) => (u32::from(own) ^ u32::from(other)).leading_zeros(),
            (IpAddr::V6(own), IpAddr::V6(other)) => (u128::from(own) ^ u128::from(other)).leading_zeros(),
            _ => return false,
        };
        differing_bits >= self.length
    }
}

/// Without the bits behind the first `length`, such as `10.0.0.0/8`.
impl fmt::Display for Subnet {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let first = match self.address {
            IpAddr::V4(v4) => IpAddr::V4((v4.to_bits() & u32::MAX.checked_shl(32 - self.length).unwrap_or(0)).into()),
            IpAddr::V6(v6) => IpAddr::V6((v6.to_bits() & u128::MAX.checked_shl(128 - self.length).unwrap_or(0)).into()),
        };
        write!(formatter, "{first}/{}", self.length)
    }
}

/// An IPv4 address also counts in the form in which a socket for both protocols shows it.
pub fn is_in_any(address: IpAddr, subnets: &[Subnet]) -> bool {
    let other_form = match address {
        IpAddr::V4(v4) => Some(IpAddr::V6(v4.to_ipv6_mapped())),
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4),
    };
    subnets.iter().any(|subnet| subnet.contains(address) || other_form.is_some_and(|other| subnet.contains(other)))
}

/// Only a trusted proxy may name another client. The nearest address that is not a proxy itself is the
/// client, because everything beyond it may be made up.
pub fn forwarded_client(peer: IpAddr, forwarded_for: &str, trusted: &[Subnet]) -> IpAddr {
    if !is_in_any(peer, trusted) {
        return peer;
    }
    let mut client = peer;
    for hop in forwarded_for.rsplit(',').filter(|hop| !hop.is_empty()) {
        let Some(address) = parse_address(hop.trim()) else {
            return peer;
        };
        client = address;
        if !is_in_any(address, trusted) {
            break;
        }
    }
    client
}

/// Host and port of a URL, as `QUrl` reads them. A URL without a valid host has an empty one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Authority {
    pub host: String,
    pub port: Option<u16>,
}

impl Authority {
    pub fn of_url(url: &str) -> Self {
        let Some((scheme, rest)) = url.split_once("//") else {
            return Self::default();
        };
        let is_scheme = |name: &str| {
            name.starts_with(|c: char| c.is_ascii_alphabetic())
                && name.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
        };
        if !scheme.is_empty() && !scheme.strip_suffix(':').is_some_and(is_scheme) {
            return Self::default();
        }
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        let host_and_port = authority.rsplit_once('@').map_or(authority, |(_, rest)| rest);
        let (host, port) = match host_and_port.rsplit_once(':') {
            Some((host, port)) if !port.ends_with(']') => (host, port),
            _ => (host_and_port, ""),
        };
        match parse_host(host) {
            None => Self::default(),
            Some(host) => Self { host, port: port.parse().ok() },
        }
    }

    /// The value of a `Host` header, which may also be a URL.
    pub fn of_host_header(value: &str) -> Self {
        if value.contains("://") { Self::of_url(value) } else { Self::of_url(&format!("http://{value}")) }
    }
}

fn parse_host(text: &str) -> Option<String> {
    if let Some(address) = text.strip_prefix('[') {
        return address.strip_suffix(']')?.parse().ok().map(|address: Ipv6Addr| address.to_string());
    }
    let host = percent_decode_str(text).decode_utf8().ok()?.to_lowercase();
    if let Some(address) = parse_ipv4(&host) {
        return Some(address.to_string());
    }
    let is_label = |label: &str| {
        !label.is_empty()
            && !label.starts_with('-')
            && label.chars().all(|c| !c.is_ascii() || c.is_ascii_alphanumeric() || "-_".contains(c))
    };
    host.strip_suffix('.').unwrap_or(&host).split('.').all(is_label).then_some(host)
}

#[cfg(test)]
mod tests {
    use super::{Subnet, is_in_any, is_same, parse_address};

    #[test]
    fn addresses_are_read_as_in_qt() {
        for (text, address) in [
            ("127.0.0.1", Some("127.0.0.1")),
            ("127.1", Some("127.0.0.1")),
            ("0x7f.1", Some("127.0.0.1")),
            ("2130706433", Some("127.0.0.1")),
            ("1.2.3.4.5", None),
            ("1.2.3.256", None),
            ("256.1", None),
            ("010.1.1.1", Some("8.1.1.1")),
            ("1.2.3", Some("1.2.0.3")),
            ("08.1.1.1", None),
            ("1..2", None),
            ("", None),
            ("localhost", None),
            ("::1", Some("::1")),
            ("fe80::1%lo", Some("fe80::1")),
        ] {
            assert_eq!(parse_address(text), address.map(|text| text.parse().unwrap()), "{text:?}");
        }
    }

    #[test]
    fn loopback_addresses_are_the_same() {
        let is_same = |left: &str, right: &str| is_same(left.parse().unwrap(), right.parse().unwrap());
        assert!(is_same("127.0.0.1", "::1"));
        assert!(is_same("::ffff:1.2.3.4", "1.2.3.4"));
        assert!(!is_same("::ffff:127.0.0.1", "::1"));
        assert!(!is_same("127.0.0.2", "::1"));
    }

    #[test]
    fn subnets_hold_addresses_of_both_forms() {
        for (subnet, inside, outside) in [
            ("10.0.0.0/8", "10.255.0.1", "11.0.0.0"),
            ("10.1.2.3/8", "::ffff:10.9.9.9", "::10.9.9.9"),
            ("10.0.0.0/255.255.0.0", "10.0.3.4", "10.1.0.0"),
            ("192.168.", "192.168.7.7", "192.169.0.0"),
            ("1.2.3.4", "1.2.3.4", "1.2.3.5"),
            ("fd00::/8", "fdff::1", "fe00::"),
            ("2001:DB8::1", "2001:db8::1", "2001:db8::2"),
            ("fe80::1%lo/64", "fe80::2", "fe81::1"),
            ("::ffff:0:0/96", "8.8.8.8", "::1"),
            ("0.0.0.0/0", "8.8.8.8", "::1"),
        ] {
            let subnets = [Subnet::parse(subnet).unwrap()];
            assert!(is_in_any(inside.parse().unwrap(), &subnets), "{inside} is in {subnet}");
            assert!(!is_in_any(outside.parse().unwrap(), &subnets), "{outside} is not in {subnet}");
        }
        for text in ["", "/8", "10.0.0.0/33", "10.0.0.0/255.0.255.0", "1.2.3.4.5/8", "300.0.0.0/8", "::/129", "x::/8"] {
            assert_eq!(Subnet::parse(text), None, "{text:?}");
        }
    }
}
