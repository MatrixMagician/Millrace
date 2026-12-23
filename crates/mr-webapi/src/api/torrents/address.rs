//! Addresses that users type. Ported from upstream's `peeraddress.cpp`.

use std::net::{IpAddr, Ipv6Addr};

use mr_engine::Endpoint;
use mr_net::parse_ipv4;

use crate::api::parse;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeerAddress {
    pub ip: IpAddr,
    pub port: u16,
}

impl PeerAddress {
    /// Reads `1.2.3.4:6881` or `[::1]:6881`. A network interface after `%` has no effect.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let mut parts = match text.strip_prefix('[').filter(|rest| rest.contains("]:")) {
            Some(rest) => rest.split("]:"),
            None if text.matches(':').count() == 1 => text.split(":"),
            None => return None,
        };
        let (host, port) = (parts.next()?.trim(), parts.next()?);
        let port = parse::int(port).and_then(|port| u16::try_from(port).ok()).filter(|port| *port != 0)?;
        let v6 = || host.split('%').next()?.parse::<Ipv6Addr>().ok();
        let ip = parse_ipv4(host).map(IpAddr::V4).or_else(|| v6().map(IpAddr::V6))?;
        Some(Self { ip, port })
    }

    pub fn endpoint(self) -> Endpoint {
        Endpoint { address: self.ip.to_string(), port: self.port }
    }
}

/// The expected values come from Qt 6.8.
#[cfg(test)]
mod tests {
    use mr_net::parse_ipv4;

    use super::PeerAddress;

    #[test]
    fn addresses() {
        for (text, address, port) in [
            ("1.2.3.4:5", "1.2.3.4", 5),
            (" 1.2.3.4:65535 ", "1.2.3.4", 65535),
            ("1.2.3:4", "1.2.0.3", 4),
            ("[2001:DB8::0:1]:80", "2001:db8::1", 80),
            ("[fe80::1%eth0]:7", "fe80::1", 7),
        ] {
            let endpoint = PeerAddress::parse(text).expect(text).endpoint();
            assert_eq!((endpoint.address.as_str(), endpoint.port), (address, port), "{text}");
        }
        for text in ["", "junk", "1.2.3.4", "1.2.3.4:0", "1.2.3.4:65536", "::1:80", "[::1]", "host:80", "[::1:80"] {
            assert_eq!(PeerAddress::parse(text), None, "{text}");
        }
    }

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
