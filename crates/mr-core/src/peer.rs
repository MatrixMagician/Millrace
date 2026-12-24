//! What is shown of a peer. Ported from upstream's `peerinfo.cpp` and `peeraddress.cpp`.

use std::net::{IpAddr, Ipv6Addr};

use mr_engine::{Endpoint, Metadata, PeerInfo};
use mr_net::parse_ipv4;

use crate::TorrentView;
use crate::view::has_piece;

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
        let port = port
            .trim_matches([' ', '\t', '\n', '\u{b}', '\u{c}', '\r'])
            .parse::<u16>()
            .ok()
            .filter(|port| *port != 0)?;
        let v6 = || host.split('%').next()?.parse::<Ipv6Addr>().ok();
        let ip = parse_ipv4(host).map(IpAddr::V4).or_else(|| v6().map(IpAddr::V6))?;
        Some(Self { ip, port })
    }

    pub fn endpoint(self) -> Endpoint {
        Endpoint { address: self.ip.to_string(), port: self.port }
    }
}

/// The bits of `lt::peer_info::flags` and `source`.
pub mod peer_bit {
    pub const INTERESTING: u32 = 1 << 0;
    pub const CHOKED: u32 = 1 << 1;
    pub const REMOTE_INTERESTED: u32 = 1 << 2;
    pub const REMOTE_CHOKED: u32 = 1 << 3;
    pub const OUTGOING: u32 = 1 << 5;
    pub const CONNECTING: u32 = 1 << 7;
    pub const SEED: u32 = 1 << 10;
    pub const OPTIMISTIC_UNCHOKE: u32 = 1 << 11;
    pub const SNUBBED: u32 = 1 << 12;
    pub const HOLEPUNCHED: u32 = 1 << 15;
    pub const UTP_SOCKET: u32 = 1 << 17;
    pub const RC4_ENCRYPTED: u32 = 1 << 19;
    pub const PLAINTEXT_ENCRYPTED: u32 = 1 << 20;

    pub const FROM_DHT: u8 = 1 << 1;
    pub const FROM_PEX: u8 = 1 << 2;
    pub const FROM_LSD: u8 = 1 << 3;
}

/// A peer as upstream's list shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct PeerView {
    /// The I2P destination if there is no `ip`.
    pub address: String,
    pub is_i2p: bool,
    /// `None` for I2P too.
    pub ip: Option<IpAddr>,
    pub port: u16,
    pub client: String,
    /// The start of the peer ID, which names the client. Empty while the ID is unknown.
    pub peer_id_client: String,
    pub connection: &'static str,
    /// One letter for each property of the connection.
    pub flags: String,
    /// What the letters stand for, one per line.
    pub flags_description: String,
    pub progress: f64,
    pub down_speed: i32,
    pub up_speed: i32,
    pub downloaded: i64,
    pub uploaded: i64,
    pub relevance: f64,
    pub contribution: f64,
    /// Those that share bytes with the piece in transit.
    pub files: Vec<String>,
}

impl PeerView {
    /// `None` for a peer without an address.
    pub fn new(info: &PeerInfo, torrent: &TorrentView) -> Option<Self> {
        let address = &info.endpoint.address;
        if address.is_empty() && !info.is_i2p {
            return None;
        }
        let metadata = torrent.metadata.as_deref();
        let (flags, flags_description) = flags(info.flags, info.source);
        let connection = if info.flags & peer_bit::UTP_SOCKET != 0 {
            "μTP"
        } else if info.is_web_seed {
            "Web"
        } else {
            "BT"
        };
        let progress = f64::from(info.progress);
        let total_size = metadata.map_or(-1, |metadata| metadata.total_size);
        // An address of the local network may name an interface at the end.
        let ip = || address.split('%').next()?.parse().ok();
        Some(Self {
            address: if info.is_i2p { i2p_address(address) } else { address.clone() },
            is_i2p: info.is_i2p,
            ip: if info.is_i2p { None } else { ip() },
            port: info.endpoint.port,
            client: client_name(&info.client),
            peer_id_client: peer_id_client(&info.peer_id),
            connection,
            flags,
            flags_description,
            progress,
            down_speed: info.payload_down_speed,
            up_speed: info.payload_up_speed,
            downloaded: info.total_download,
            uploaded: info.total_upload,
            relevance: relevance(torrent, &info.pieces),
            contribution: contribution(info.total_upload, progress, total_size),
            files: metadata.map(|metadata| files_of_piece(metadata, info.downloading_piece)).unwrap_or_default(),
        })
    }

    /// With the port, unless the peer is on I2P.
    pub fn endpoint(&self) -> String {
        let (address, port) = (&self.address, self.port);
        if self.is_i2p {
            address.clone()
        } else if address.contains(':') {
            format!("[{address}]:{port}")
        } else {
            format!("{address}:{port}")
        }
    }
}

/// The seeds and the other peers that came from DHT, PeX and LSD.
pub fn count_by_source(peers: &[PeerInfo]) -> [(usize, usize); 3] {
    [peer_bit::FROM_DHT, peer_bit::FROM_PEX, peer_bit::FROM_LSD].map(|source| {
        let count = |flags: u32| {
            let state = peer_bit::CONNECTING | peer_bit::SEED;
            peers.iter().filter(|peer| peer.source & source != 0 && peer.flags & state == flags).count()
        };
        (count(peer_bit::SEED), count(0))
    })
}

/// The letters that upstream shows and what they stand for. Ported from `PeerInfo::determineFlags`.
fn flags(flags: u32, source: u8) -> (String, String) {
    let is = |bit| flags & bit != 0;
    let from = |bit| source & bit != 0;
    let (interesting, choked) = (is(peer_bit::INTERESTING), is(peer_bit::CHOKED));
    let (remote_interested, remote_choked) = (is(peer_bit::REMOTE_INTERESTED), is(peer_bit::REMOTE_CHOKED));
    let table = [
        (interesting && remote_choked, 'd', "Interested (local) and choked (peer)"),
        (interesting && !remote_choked, 'D', "Interested (local) and unchoked (peer)"),
        (remote_interested && choked, 'u', "Interested (peer) and choked (local)"),
        (remote_interested && !choked, 'U', "Interested (peer) and unchoked (local)"),
        (!remote_choked && !interesting, 'K', "Not interested (local) and unchoked (peer)"),
        (!choked && !remote_interested, '?', "Not interested (peer) and unchoked (local)"),
        (is(peer_bit::OPTIMISTIC_UNCHOKE), 'O', "Optimistic unchoke"),
        (is(peer_bit::SNUBBED), 'S', "Peer snubbed"),
        (!is(peer_bit::OUTGOING), 'I', "Incoming connection"),
        (from(peer_bit::FROM_DHT), 'H', "Peer from DHT"),
        (from(peer_bit::FROM_PEX), 'X', "Peer from PEX"),
        (from(peer_bit::FROM_LSD), 'L', "Peer from LSD"),
        (is(peer_bit::RC4_ENCRYPTED), 'E', "Encrypted traffic"),
        (is(peer_bit::PLAINTEXT_ENCRYPTED), 'e', "Encrypted handshake"),
        (is(peer_bit::UTP_SOCKET), 'P', "μTP"),
        (is(peer_bit::HOLEPUNCHED), 'h', "Peer is using NAT hole punching"),
    ];
    let set = || table.iter().filter(|(is_set, ..)| *is_set);
    let letters: Vec<String> = set().map(|(_, letter, _)| letter.to_string()).collect();
    let descriptions: Vec<String> = set().map(|(_, letter, text)| format!("{letter} = {text}")).collect();
    (letters.join(" "), descriptions.join("\n"))
}

/// What the peer calls itself, on one line and without control characters.
fn client_name(name: &[u8]) -> String {
    let name = String::from_utf8_lossy(name);
    let words: Vec<&str> = name.split_whitespace().collect();
    words.join(" ").chars().filter(|c| !c.is_control()).collect()
}

/// The start of the peer ID, which names the client. Empty while the ID is unknown.
fn peer_id_client(id: &[u8; 20]) -> String {
    if id == &[0; 20] {
        return String::new();
    }
    let start = &id[..8];
    if start.iter().all(|byte| (32..=126).contains(byte)) {
        start.iter().copied().map(char::from).collect()
    } else {
        "Unknown".to_owned()
    }
}

/// The share of the pieces that we lack which the peer has.
fn relevance(torrent: &TorrentView, theirs: &[u8]) -> f64 {
    let count = torrent.metadata.as_ref().map_or(0, |metadata| metadata.num_pieces);
    let missing: Vec<i32> = (0..count).filter(|&piece| !torrent.has_piece(piece)).collect();
    if missing.is_empty() {
        return 0.0;
    }
    let offered = missing.iter().filter(|&&piece| has_piece(theirs, piece)).count();
    offered as f64 / missing.len() as f64
}

/// What the peer got from us, against how much of the torrent it has.
fn contribution(uploaded: i64, progress: f64, total_size: i64) -> f64 {
    if uploaded <= 0 {
        return 0.0;
    }
    let total = if total_size <= 0 { uploaded } else { total_size } as f64;
    let held = progress * total;
    uploaded as f64 / if held <= 0.0 { total } else { held }
}

/// The files that share bytes with a piece. Empty when no piece is being downloaded.
fn files_of_piece(metadata: &Metadata, piece: i32) -> Vec<String> {
    if !(0..metadata.num_pieces).contains(&piece) {
        return Vec::new();
    }
    let start = i64::from(piece) * i64::from(metadata.piece_length);
    let end = (start + i64::from(metadata.piece_length)).min(metadata.total_size);
    let files = metadata
        .files
        .iter()
        .filter(|file| !file.is_pad && file.size > 0 && file.offset < end && file.offset + file.size > start);
    files.map(|file| file.path.clone()).collect()
}

/// The engine gives the destination hash in hex. I2P writes it in base32.
fn i2p_address(hex: &str) -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz234567";
    let (mut bits, mut held, mut address) = (0_u32, 0_u32, String::new());
    let digits: Vec<u32> = hex.chars().filter_map(|c| c.to_digit(16)).collect();
    for pair in digits.as_chunks::<2>().0 {
        bits = (bits << 8 | pair[0] << 4 | pair[1]) & 0xfff;
        held += 8;
        while held >= 5 {
            held -= 5;
            address.push(char::from(ALPHABET[(bits >> held & 31) as usize]));
        }
    }
    if held > 0 {
        address.push(char::from(ALPHABET[(bits << (5 - held) & 31) as usize]));
    }
    address + ".b32.i2p"
}

#[cfg(test)]
mod tests {
    use mr_engine::FileEntry;

    use super::{PeerAddress, files_of_piece, flags, i2p_address};
    use crate::testing;

    /// The expected values come from Qt 6.8.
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
    fn the_piece_in_transit_names_its_files() {
        let mut metadata = testing::metadata(&[1]);
        (metadata.piece_length, metadata.num_pieces, metadata.total_size) = (65536, 3, 131_082);
        let entry = |path: &str, offset, size, is_pad| FileEntry { path: path.to_owned(), size, offset, is_pad };
        metadata.files = vec![
            entry("t/a", 0, 70_000, false),
            entry("t/.pad", 70_000, 61_072, true),
            entry("t/empty", 131_072, 0, false),
            entry("t/b", 131_072, 10, false),
        ];
        for (piece, files) in [(0, "t/a"), (1, "t/a"), (2, "t/b"), (-1, ""), (3, "")] {
            assert_eq!(files_of_piece(&metadata, piece).join("\n"), files, "{piece}");
        }
        metadata.files = vec![entry("t/a", 0, 10, false), entry("t/b", 10, 131_072, false)];
        assert_eq!(files_of_piece(&metadata, 0), ["t/a", "t/b"]);
    }

    #[test]
    fn every_flag_has_a_letter() {
        assert_eq!(flags(u32::MAX, u8::MAX).0, "d u O S H X L E e P h");
        assert_eq!(flags(0, 0).0, "K ? I");
        assert_eq!(i2p_address(&"00".repeat(32)), format!("{}.b32.i2p", "a".repeat(52)));
    }
}
