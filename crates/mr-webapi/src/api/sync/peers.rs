//! The peers of one torrent. Ported from `torrentPeersAction` in upstream's `synccontroller.cpp`.

use std::collections::BTreeMap;
use std::net::IpAddr;

use mr_core::{PeerView, TorrentId, TorrentView};
use mr_engine::PeerInfo;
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

/// The key of a peer and what is shown of it. `None` for a peer without an address.
fn peer(info: &PeerInfo, torrent: &TorrentView, lookups: Lookups) -> Option<(String, Object)> {
    let peer = PeerView::new(info, torrent)?;
    let key = peer.endpoint();
    let mut fields: Vec<(&str, Value)> = vec![
        ("client", peer.client.into()),
        ("peer_id_client", peer.peer_id_client.into()),
        ("progress", peer.progress.into()),
        ("dl_speed", peer.down_speed.into()),
        ("up_speed", peer.up_speed.into()),
        ("downloaded", peer.downloaded.into()),
        ("uploaded", peer.uploaded.into()),
        ("connection", peer.connection.into()),
        ("flags", peer.flags.into()),
        ("flags_desc", peer.flags_description.into()),
        ("relevance", peer.relevance.into()),
        ("contribution", peer.contribution.into()),
    ];
    if torrent.metadata.is_some() {
        fields.push(("files", peer.files.join("\n").into()));
    }
    if peer.is_i2p {
        fields.push(("i2p_dest", peer.address.into()));
    } else {
        let ask =
            |lookup: Option<&dyn Fn(IpAddr) -> String>| lookup.map(|lookup| peer.ip.map(lookup).unwrap_or_default());
        let country = ask(lookups.country);
        fields.extend([
            ("ip", peer.address.into()),
            ("port", peer.port.into()),
            ("host_name", ask(lookups.host_name).unwrap_or_default().into()),
            ("country_code", country.as_ref().map(|code| code.to_lowercase()).into()),
            ("country", country.as_deref().map(country_name).into()),
        ]);
    }
    Some((key, fields.into_iter().map(|(key, value)| (key.to_owned(), value)).collect()))
}

#[cfg(test)]
mod tests {
    use std::net::IpAddr;

    use mr_core::peer_bit as bit;
    use mr_engine::{Endpoint, PeerInfo};
    use serde_json::{Value, json};

    use super::{Lookups, PeerSync, Peers};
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
}
