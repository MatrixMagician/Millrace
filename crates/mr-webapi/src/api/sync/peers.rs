//! The peers of one torrent. Ported from `torrentPeersAction` in upstream's `synccontroller.cpp`,
//! and from `peerinfo.cpp` and `peeraddress.cpp`.

use std::collections::BTreeMap;
use std::net::IpAddr;

use mr_core::{TorrentId, TorrentView};
use mr_engine::{Metadata, PeerInfo};
use mr_net::country_name;
use serde_json::Value;

use super::{Object, lock, next_id, process_map};
use crate::api::{ApiError, Context, Request, Result, SessionState};

pub async fn run(context: &Context, session: &SessionState, request: &Request, accepted: i32) -> Result {
    let not_found = || ApiError::NotFound(String::new());
    let core = &context.config.core;
    let id: TorrentId = request.text("hash").parse().map_err(|_| not_found())?;
    let torrent = core.view().torrents.get(&id).cloned().ok_or_else(not_found)?;
    let peers = core.peers(id).await.ok_or_else(not_found)?;
    let services = &context.config.services;
    let is_on = |name: &str| context.config.settings.get(&format!("Preferences/Connection/{name}"), false);
    let (country, host_name) =
        (|address| services.countries.lookup(address), |address| services.host_names.resolve(address));
    let lookups = Lookups {
        country: is_on("ResolvePeerCountries").then_some(&country),
        host_name: is_on("ResolvePeerHostNames").then_some(&host_name),
    };
    let data = Peers::new(&peers, &torrent, lookups);
    let answer = lock(&session.sync).peers.answer(data, accepted);
    Ok(Value::Object(answer).into())
}

/// What the settings let us find out about an address. Both give an empty text for the unknown.
#[derive(Clone, Copy, Default)]
struct Lookups<'a> {
    /// The ISO 3166-1 code.
    country: Option<&'a dyn Fn(IpAddr) -> String>,
    host_name: Option<&'a dyn Fn(IpAddr) -> String>,
}

/// The last two answers, apart from those of `maindata`. Upstream keeps them across torrents.
#[derive(Default)]
pub struct PeerSync {
    last: Sent,
    confirmed: Sent,
}

/// The number is 0 before the first answer.
#[derive(Default)]
struct Sent {
    id: i32,
    data: Peers,
}

#[derive(Default)]
struct Peers {
    /// Whether the client shows country flags.
    show_flags: bool,
    /// By address.
    peers: BTreeMap<String, Object>,
}

impl PeerSync {
    /// Ported from `generateSyncData`.
    fn answer(&mut self, data: Peers, accepted: i32) -> Object {
        let last_id = if accepted > 0 { self.last.id } else { 0 };
        if last_id > 0 && last_id == accepted {
            self.confirmed = std::mem::take(&mut self.last);
        }
        let mut answer = if last_id > 0 && self.confirmed.id == accepted {
            data.since(&self.confirmed.data)
        } else {
            self.confirmed = Sent::default();
            data.full()
        };
        let id = next_id(last_id);
        self.last = Sent { id, data };
        answer.insert("rid".to_owned(), id.into());
        answer
    }
}

impl Peers {
    fn new(peers: &[PeerInfo], torrent: &TorrentView, lookups: Lookups) -> Self {
        let peers = peers.iter().filter_map(|info| peer(info, torrent, lookups)).collect();
        Self { show_flags: lookups.country.is_some(), peers }
    }

    fn full(&self) -> Object {
        let peers = self.peers.iter().map(|(address, peer)| (address.clone(), Value::Object(peer.clone())));
        Object::from_iter([
            ("full_update".to_owned(), true.into()),
            ("show_flags".to_owned(), self.show_flags.into()),
            ("peers".to_owned(), Value::Object(peers.collect())),
        ])
    }

    fn since(&self, confirmed: &Self) -> Object {
        let mut answer = Object::new();
        if self.show_flags != confirmed.show_flags {
            answer.insert("show_flags".to_owned(), self.show_flags.into());
        }
        let changed = self.peers.iter().filter_map(|(address, peer)| {
            let changes = match confirmed.peers.get(address) {
                Some(previous) => process_map(Some(previous), peer, None),
                None => peer.clone(),
            };
            (!changes.is_empty()).then(|| (address.clone(), Value::Object(changes)))
        });
        let changed: Object = changed.collect();
        if !changed.is_empty() {
            answer.insert("peers".to_owned(), Value::Object(changed));
        }
        let gone = confirmed.peers.keys().filter(|address| !self.peers.contains_key(*address));
        let gone: Vec<&str> = gone.map(String::as_str).collect();
        if !gone.is_empty() {
            answer.insert("peers_removed".to_owned(), gone.into());
        }
        answer
    }
}

/// The bits of `lt::peer_info::flags` and `source`.
mod bit {
    pub const INTERESTING: u32 = 1 << 0;
    pub const CHOKED: u32 = 1 << 1;
    pub const REMOTE_INTERESTED: u32 = 1 << 2;
    pub const REMOTE_CHOKED: u32 = 1 << 3;
    pub const OUTGOING: u32 = 1 << 5;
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

/// The key of a peer and what is shown of it. `None` for a peer without an address.
fn peer(info: &PeerInfo, torrent: &TorrentView, lookups: Lookups) -> Option<(String, Object)> {
    let address = &info.endpoint.address;
    if address.is_empty() && !info.is_i2p {
        return None;
    }
    let metadata = torrent.metadata.as_deref();
    let (flags, description) = flags(info.flags, info.source);
    let connection = if info.flags & bit::UTP_SOCKET != 0 {
        "μTP"
    } else if info.is_web_seed {
        "Web"
    } else {
        "BT"
    };
    let progress = f64::from(info.progress);
    let total_size = metadata.map_or(-1, |metadata| metadata.total_size);
    let contribution = contribution(info.total_upload, progress, total_size);
    let mut fields: Vec<(&str, Value)> = vec![
        ("client", client_name(&info.client).into()),
        ("peer_id_client", peer_id_client(&info.peer_id).into()),
        ("progress", progress.into()),
        ("dl_speed", info.payload_down_speed.into()),
        ("up_speed", info.payload_up_speed.into()),
        ("downloaded", info.total_download.into()),
        ("uploaded", info.total_upload.into()),
        ("connection", connection.into()),
        ("flags", flags.into()),
        ("flags_desc", description.into()),
        ("relevance", relevance(&torrent.status.pieces, &info.pieces, metadata).into()),
        ("contribution", contribution.into()),
    ];
    if let Some(metadata) = metadata {
        fields.push(("files", files_of_piece(metadata, info.downloading_piece).into()));
    }
    let key = if info.is_i2p {
        let destination = i2p_address(address);
        fields.push(("i2p_dest", destination.as_str().into()));
        destination
    } else {
        // An address of the local network may name an interface at the end.
        let ip: Option<IpAddr> = address.split('%').next().and_then(|ip| ip.parse().ok());
        let ask = |lookup: Option<&dyn Fn(IpAddr) -> String>| lookup.map(|lookup| ip.map(lookup).unwrap_or_default());
        let country = ask(lookups.country);
        fields.extend([
            ("ip", address.as_str().into()),
            ("port", info.endpoint.port.into()),
            ("host_name", ask(lookups.host_name).unwrap_or_default().into()),
            ("country_code", country.as_ref().map(|code| code.to_lowercase()).into()),
            ("country", country.as_deref().map(country_name).into()),
        ]);
        let port = info.endpoint.port;
        if address.contains(':') { format!("[{address}]:{port}") } else { format!("{address}:{port}") }
    };
    Some((key, fields.into_iter().map(|(key, value)| (key.to_owned(), value)).collect()))
}

/// The letters that upstream shows and what they stand for. Ported from `PeerInfo::determineFlags`.
fn flags(flags: u32, source: u8) -> (String, String) {
    let is = |bit| flags & bit != 0;
    let from = |bit| source & bit != 0;
    let (interesting, choked) = (is(bit::INTERESTING), is(bit::CHOKED));
    let (remote_interested, remote_choked) = (is(bit::REMOTE_INTERESTED), is(bit::REMOTE_CHOKED));
    let table = [
        (interesting && remote_choked, 'd', "Interested (local) and choked (peer)"),
        (interesting && !remote_choked, 'D', "Interested (local) and unchoked (peer)"),
        (remote_interested && choked, 'u', "Interested (peer) and choked (local)"),
        (remote_interested && !choked, 'U', "Interested (peer) and unchoked (local)"),
        (!remote_choked && !interesting, 'K', "Not interested (local) and unchoked (peer)"),
        (!choked && !remote_interested, '?', "Not interested (peer) and unchoked (local)"),
        (is(bit::OPTIMISTIC_UNCHOKE), 'O', "Optimistic unchoke"),
        (is(bit::SNUBBED), 'S', "Peer snubbed"),
        (!is(bit::OUTGOING), 'I', "Incoming connection"),
        (from(bit::FROM_DHT), 'H', "Peer from DHT"),
        (from(bit::FROM_PEX), 'X', "Peer from PEX"),
        (from(bit::FROM_LSD), 'L', "Peer from LSD"),
        (is(bit::RC4_ENCRYPTED), 'E', "Encrypted traffic"),
        (is(bit::PLAINTEXT_ENCRYPTED), 'e', "Encrypted handshake"),
        (is(bit::UTP_SOCKET), 'P', "μTP"),
        (is(bit::HOLEPUNCHED), 'h', "Peer is using NAT hole punching"),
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

/// The share of the pieces that we lack which the peer has. Both fields have one bit per piece,
/// most significant bit first.
fn relevance(ours: &[u8], theirs: &[u8], metadata: Option<&Metadata>) -> f64 {
    let count = usize::try_from(metadata.map_or(0, |metadata| metadata.num_pieces)).unwrap_or(0);
    let has = |bits: &[u8], piece: usize| bits.get(piece / 8).is_some_and(|byte| byte & (0x80 >> (piece % 8)) != 0);
    let missing = (0..count).filter(|&piece| !has(ours, piece)).count();
    if missing == 0 {
        return 0.0;
    }
    let offered = (0..count).filter(|&piece| !has(ours, piece) && has(theirs, piece)).count();
    offered as f64 / missing as f64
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

/// The files that share bytes with a piece, one per line. Empty when no piece is being downloaded.
fn files_of_piece(metadata: &Metadata, piece: i32) -> String {
    if !(0..metadata.num_pieces).contains(&piece) {
        return String::new();
    }
    let start = i64::from(piece) * i64::from(metadata.piece_length);
    let end = (start + i64::from(metadata.piece_length)).min(metadata.total_size);
    let files = metadata
        .files
        .iter()
        .filter(|file| !file.is_pad && file.size > 0 && file.offset < end && file.offset + file.size > start);
    let paths: Vec<&str> = files.map(|file| file.path.as_str()).collect();
    paths.join("\n")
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
    use std::net::IpAddr;

    use mr_engine::{Endpoint, FileEntry, PeerInfo};
    use serde_json::{Value, json};

    use super::{Lookups, PeerSync, Peers, bit, files_of_piece, flags, i2p_address};
    use crate::api::serialize::testing::{sent, torrent};

    /// An incoming uTP peer over an encrypted connection.
    fn info() -> PeerInfo {
        let mut peer_id = [b'x'; 20];
        peer_id[..8].copy_from_slice(b"-qB5310-");
        PeerInfo {
            endpoint: Endpoint { address: "10.0.0.2".to_owned(), port: 6881 },
            is_i2p: false,
            client: b"  qBittorrent\t 5.3.1\x07 ".to_vec(),
            peer_id,
            flags: bit::INTERESTING
                | bit::REMOTE_CHOKED
                | bit::REMOTE_INTERESTED
                | bit::UTP_SOCKET
                | bit::RC4_ENCRYPTED,
            source: bit::FROM_DHT | bit::FROM_PEX,
            is_web_seed: false,
            progress: 0.5,
            payload_up_speed: 1,
            payload_down_speed: 2,
            total_upload: 750_000,
            total_download: 3,
            downloading_piece: 0,
            // Pieces 0 to 15.
            pieces: vec![0xff, 0xff, 0],
        }
    }

    fn peers(infos: &[PeerInfo], show_flags: bool) -> Peers {
        let mut torrent = torrent();
        // We have pieces 0 to 7 of 23.
        torrent.status.pieces = vec![0xff, 0, 0];
        let country = |address: IpAddr| if address.is_ipv4() { "DE".to_owned() } else { String::new() };
        let host_name = |address: IpAddr| format!("host-{address}");
        let lookups = Lookups { country: Some(&country), host_name: Some(&host_name) };
        Peers::new(infos, &torrent, if show_flags { lookups } else { Lookups::default() })
    }

    #[test]
    fn a_peer_looks_as_in_upstream() {
        let answer = sent(PeerSync::default().answer(peers(&[info()], false), 0));
        let description = "d = Interested (local) and choked (peer)\nU = Interested (peer) and unchoked (local)\n\
            I = Incoming connection\nH = Peer from DHT\nX = Peer from PEX\nE = Encrypted traffic\nP = μTP";
        let expected = json!({
            "client": "qBittorrent 5.3.1", "peer_id_client": "-qB5310-", "progress": 0.5, "dl_speed": 2,
            "up_speed": 1, "downloaded": 3, "uploaded": 750_000, "connection": "μTP",
            "flags": "d U I H X E P", "flags_desc": description, "relevance": 8.0 / 15.0, "contribution": 1,
            "files": "single.bin", "ip": "10.0.0.2", "port": 6881, "host_name": "", "country_code": null,
            "country": null
        });
        assert_eq!(
            answer,
            sent(json!({"full_update": true, "rid": 1, "show_flags": false, "peers": {"10.0.0.2:6881": expected}}))
        );
    }

    #[test]
    fn addresses_have_a_country_and_a_host_name_if_asked_for() {
        let mut local = info();
        local.endpoint.address = "fe80::1%eth0".to_owned();
        let answer = sent(PeerSync::default().answer(peers(&[info(), local], true), 0));
        let (known, local) = (&answer["peers"]["10.0.0.2:6881"], &answer["peers"]["[fe80::1%eth0]:6881"]);
        let fields = |peer: &Value| ["country_code", "country", "host_name"].map(|name| peer[name].clone());
        assert_eq!(answer["show_flags"], true);
        assert_eq!(fields(known), [json!("de"), json!("Germany"), json!("host-10.0.0.2")]);
        assert_eq!(fields(local), [json!(""), json!("N/A"), json!("host-fe80::1")]);
    }

    #[test]
    fn addresses_name_their_kind() {
        let mut v6 = info();
        v6.endpoint.address = "::1".to_owned();
        (v6.flags, v6.source, v6.is_web_seed, v6.peer_id) = (bit::OUTGOING, 0, true, [0; 20]);
        let mut i2p = info();
        (i2p.is_i2p, i2p.peer_id) = (true, [0xff; 20]);
        i2p.endpoint = Endpoint { address: "666f6f626172".to_owned(), port: 0 };
        let mut unknown = info();
        unknown.endpoint.address = String::new();

        let answer = sent(PeerSync::default().answer(peers(&[v6, i2p, unknown], true), 0));
        let peers = answer["peers"].as_object().map(|peers| peers.keys().collect::<Vec<_>>());
        assert_eq!(peers, Some(vec![&"[::1]:6881".to_owned(), &"mzxw6ytboi.b32.i2p".to_owned()]));
        let v6 = &answer["peers"]["[::1]:6881"];
        assert_eq!((&v6["flags"], &v6["connection"]), (&json!("K ?"), &json!("Web")));
        assert_eq!((&v6["country_code"], &v6["country"]), (&json!(""), &json!("N/A")));
        assert_eq!(v6["peer_id_client"], "");
        let i2p = &answer["peers"]["mzxw6ytboi.b32.i2p"];
        assert_eq!((&i2p["i2p_dest"], &i2p["peer_id_client"]), (&json!("mzxw6ytboi.b32.i2p"), &json!("Unknown")));
        assert!(i2p.get("ip").is_none() && i2p.get("country").is_none(), "{i2p}");
    }

    #[test]
    fn only_changes_are_sent_since_the_confirmed_answer() {
        let mut state = PeerSync::default();
        let mut ask = |infos: &[PeerInfo], rid| sent(state.answer(peers(infos, false), rid));
        let mut other = info();
        other.endpoint.port = 1;
        ask(&[info()], 0);
        assert_eq!(ask(&[info()], 1), json!({"rid": 2}));

        let mut faster = info();
        faster.payload_down_speed = 9;
        let answer = ask(&[faster, other.clone()], 2);
        assert_eq!(answer["peers"]["10.0.0.2:6881"], json!({"dl_speed": 9}));
        assert_eq!(answer["peers"]["10.0.0.2:1"]["port"], 1);
        // That answer was lost and the speed went back, so the client that asks again misses nothing.
        let answer = ask(&[info(), other.clone()], 2);
        assert_eq!((&answer["rid"], &answer["peers"].get("10.0.0.2:6881")), (&json!(4), &None));

        assert_eq!(ask(&[other.clone()], 4), json!({"rid": 5, "peers_removed": ["10.0.0.2:6881"]}));
        // A number other than the last two, and none at all, ask for everything.
        for rid in [2, 0] {
            let answer = ask(&[other.clone()], rid);
            assert_eq!(answer["full_update"], Value::Bool(true), "{rid}");
        }
    }

    #[test]
    fn the_piece_in_transit_names_its_files() {
        let mut metadata = torrent().metadata.expect("has metadata").as_ref().clone();
        (metadata.piece_length, metadata.num_pieces, metadata.total_size) = (65536, 3, 131_082);
        let entry = |path: &str, offset, size, is_pad| FileEntry { path: path.to_owned(), size, offset, is_pad };
        metadata.files = vec![
            entry("t/a", 0, 70_000, false),
            entry("t/.pad", 70_000, 61_072, true),
            entry("t/empty", 131_072, 0, false),
            entry("t/b", 131_072, 10, false),
        ];
        for (piece, files) in [(0, "t/a"), (1, "t/a"), (2, "t/b"), (-1, ""), (3, "")] {
            assert_eq!(files_of_piece(&metadata, piece), files, "{piece}");
        }
        metadata.files = vec![entry("t/a", 0, 10, false), entry("t/b", 10, 131_072, false)];
        assert_eq!(files_of_piece(&metadata, 0), "t/a\nt/b");
    }

    #[test]
    fn contribution_needs_an_upload() {
        let mut none = info();
        (none.total_upload, none.progress) = (0, 0.0);
        let mut new = info();
        (new.total_upload, new.progress) = (15, 0.0);
        let contribution = |info| {
            sent(PeerSync::default().answer(peers(&[info], false), 0))["peers"]["10.0.0.2:6881"]["contribution"]
                .as_f64()
        };
        assert_eq!(contribution(none), Some(0.0));
        assert_eq!(contribution(new), Some(15.0 / 1_500_000.0));
    }

    #[test]
    fn every_flag_has_a_letter() {
        assert_eq!(flags(u32::MAX, u8::MAX).0, "d u O S H X L E e P h");
        assert_eq!(flags(0, 0).0, "K ? I");
        assert_eq!(i2p_address(&"00".repeat(32)), format!("{}.b32.i2p", "a".repeat(52)));
    }
}
