//! Addresses as `QHostAddress` writes them.

use std::fmt;
use std::net::IpAddr;

use crate::net::{Subnet, parse_address};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostAddress {
    pub address: IpAddr,
    /// The interface of a link-local address, by name or number. Empty for any other.
    pub scope: String,
}

impl HostAddress {
    pub fn parse(text: &str) -> Option<Self> {
        let address = parse_address(text)?;
        Some(Self { address, scope: text.split_once('%').map_or("", |(_, scope)| scope).to_owned() })
    }
}

impl fmt::Display for HostAddress {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.address.fmt(formatter)?;
        if self.scope.is_empty() { Ok(()) } else { write!(formatter, "%{}", self.scope) }
    }
}

/// A subnet as upstream shows it, such as `10.0.0.0/8` or `fe80::%eth0/64`.
pub fn normal_subnet(text: &str) -> Option<String> {
    let normal = Subnet::parse(text)?.to_string();
    let Some((_, scope)) = text.split('/').next()?.split_once('%') else {
        return Some(normal);
    };
    Some(normal.replace('/', &format!("%{scope}/")))
}

/// The expected values come from upstream.
#[cfg(test)]
mod tests {
    use super::{HostAddress, normal_subnet};

    #[test]
    fn addresses() {
        for (text, expected) in [
            ("1.2.3.4", Some("1.2.3.4")),
            ("1.2.3", Some("1.2.0.3")),
            ("2.5", Some("2.0.0.5")),
            ("8", Some("0.0.0.8")),
            ("010.1.1.1", Some("8.1.1.1")),
            ("2001:DB8:0::5", Some("2001:db8::5")),
            ("fe80::1%lo", Some("fe80::1%lo")),
            ("::ffff:1.2.3.4", Some("::ffff:1.2.3.4")),
            ("99999999999", None),
            ("-5", None),
            ("x", None),
            ("", None),
            ("1.2.3.4.5", None),
            ("1.2.3.256", None),
            ("1..2", None),
        ] {
            assert_eq!(HostAddress::parse(text).map(|address| address.to_string()).as_deref(), expected, "{text:?}");
        }
    }

    #[test]
    fn subnets() {
        for (text, expected) in [
            ("192.168.1.5/24", Some("192.168.1.0/24")),
            ("10.0.0.0/255.0.0.0", Some("10.0.0.0/8")),
            ("10.", Some("10.0.0.0/8")),
            ("192.168", Some("192.168.0.0/16")),
            ("172.16.0.1", Some("172.16.0.1/32")),
            ("10.1.2.3/0", Some("0.0.0.0/0")),
            ("::/0", Some("::/0")),
            ("2001:DB8::1", Some("2001:db8::1/128")),
            ("fe80::1%lo/64", Some("fe80::%lo/64")),
            ("1.2.3.4/33", None),
            ("1.2.3.4/255.255.0.255", None),
            ("99999999999", None),
            ("nonsense", None),
            ("", None),
        ] {
            assert_eq!(normal_subnet(text).as_deref(), expected, "{text:?}");
        }
    }
}
