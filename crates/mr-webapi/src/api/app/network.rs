//! The network interfaces of this machine, as `QNetworkInterface` lists them.

use std::net::IpAddr;

use nix::ifaddrs::getifaddrs;
use nix::sys::socket::SockaddrStorage;

use super::address::HostAddress;

pub struct Interface {
    pub name: String,
    pub addresses: Vec<HostAddress>,
}

/// Those that have an address.
pub fn interfaces() -> Vec<Interface> {
    let mut interfaces: Vec<Interface> = Vec::new();
    for entry in getifaddrs().into_iter().flatten() {
        let addresses: Vec<_> = entry.address.as_ref().and_then(host_address).into_iter().collect();
        // An entry without an address still settles the order.
        match interfaces.iter_mut().find(|interface| interface.name == entry.interface_name) {
            Some(interface) => interface.addresses.extend(addresses),
            None => interfaces.push(Interface { name: entry.interface_name, addresses }),
        }
    }
    interfaces.retain(|interface| !interface.addresses.is_empty());
    interfaces
}

/// The scope is a number, because libtorrent knows no other form.
fn host_address(address: &SockaddrStorage) -> Option<HostAddress> {
    if let Some(v4) = address.as_sockaddr_in() {
        return Some(HostAddress { address: IpAddr::V4(v4.ip()), scope: String::new() });
    }
    let v6 = address.as_sockaddr_in6()?;
    let scope = if v6.scope_id() == 0 { String::new() } else { v6.scope_id().to_string() };
    Some(HostAddress { address: IpAddr::V6(v6.ip()), scope })
}
