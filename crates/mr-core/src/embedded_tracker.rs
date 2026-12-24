//! A basic BitTorrent tracker (BEP 3) for the user's own torrents. Ported from upstream's `tracker.cpp`.

use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, Ipv6Addr};
use std::sync::{Arc, Mutex, PoisonError};

use mr_http::{
    Environment, Handler, Headers, ListenOn, Method, Request, Response, Server, StatusCode, TEXT, describe_bind_error,
    from_latin1,
};
use mr_net::parse_ipv4;

use crate::bencode::Dictionary;
use crate::{Log, LogKind, TorrentId};

const MAX_TORRENTS: usize = 10_000;
const MAX_PEERS_PER_TORRENT: usize = 200;
/// The `ip` parameter may hold a DNS name, which has at most 253 characters.
const MAX_CLAIMED_ADDRESS: usize = 255;
const MAX_PEER_ID: usize = 20;
const ANNOUNCE_INTERVAL: i64 = 1800;
const DEFAULT_PEERS_WANTED: usize = 50;

/// The server, while the settings ask for one. A new port keeps the peers, switching it off forgets them.
pub(crate) struct EmbeddedTracker {
    log: Arc<Log>,
    running: Option<(Server, Arc<Swarms>)>,
}

impl EmbeddedTracker {
    pub fn new(log: Arc<Log>) -> Self {
        Self { log, running: None }
    }

    /// Listens on `port`, or stops. A failure to listen goes to the log.
    pub async fn listen(&mut self, port: Option<u16>) {
        let Some(port) = port else {
            if let Some((mut server, _)) = self.running.take() {
                // The port is free again when this returns.
                server.leave_unless(None).await;
            }
            return;
        };
        let (server, swarms) = self.running.get_or_insert_with(|| (Server::new(), Arc::default()));
        let on = ListenOn { address: None, port };
        server.leave_unless(Some(on)).await;
        match server.listen(on, swarms) {
            Ok((_, false)) => {}
            Ok((_, true)) => {
                let text = format!("Embedded Tracker: Now listening on IP: 0.0.0.0, port: {port}");
                self.log.add(LogKind::Info, text);
            }
            Err(error) => {
                let reason = describe_bind_error(&error);
                let text = format!("Embedded Tracker: Unable to bind to IP: 0.0.0.0, port: {port}. Reason: {reason}");
                self.log.add(LogKind::Warning, text);
            }
        }
    }
}

/// The peers of every torrent.
#[derive(Default)]
struct Swarms(Mutex<HashMap<TorrentId, Swarm>>);

/// Two announces with the same address and port come from the same peer.
type Swarm = HashMap<(Vec<u8>, u16), Peer>;

#[derive(Clone)]
struct Peer {
    id: Vec<u8>,
    is_seeder: bool,
    /// Address and port in the compact form.
    endpoint: Vec<u8>,
}

impl Handler for Swarms {
    async fn handle(self: Arc<Self>, request: Request, environment: Environment) -> Response {
        const PATH: &str = "/announce";
        if request.method != Method::Get {
            return Response::bare(StatusCode::METHOD_NOT_ALLOWED);
        }
        if !request.path.get(..PATH.len()).is_some_and(|start| start.eq_ignore_ascii_case(PATH)) {
            return Response::bare(StatusCode::NOT_FOUND);
        }
        let answer = Announce::read(&request.query, environment.client.ip()).map(|announce| self.answer(announce));
        let answer = answer.unwrap_or_else(|reason| {
            let mut failure = Dictionary::default();
            failure.set_string("failure reason", reason);
            failure
        });
        let headers = Headers::from([("content-type".to_owned(), TEXT.to_owned())]);
        Response::new(StatusCode::OK, headers, answer.encode())
    }
}

struct Announce {
    torrent: TorrentId,
    /// Where the request came from.
    source: IpAddr,
    /// What the peer claims to be called, else its real address.
    address: Vec<u8>,
    port: u16,
    peer: Peer,
    wanted: usize,
    is_compact: bool,
    without_peer_ids: bool,
    is_stopping: bool,
}

impl Announce {
    /// The error is for the client.
    fn read(query: &BTreeMap<String, Vec<u8>>, source: IpAddr) -> Result<Self, String> {
        let value = |name: &str| query.get(name).map(Vec::as_slice);
        let required = |name: &str| value(name).ok_or_else(|| format!("Missing \"{name}\" parameter"));
        let invalid = |name: &str| format!("Invalid \"{name}\" parameter");

        let claimed = value("ip").unwrap_or_default();
        if claimed.len() > MAX_CLAIMED_ADDRESS {
            return Err(invalid("ip"));
        }
        // An IPv4 client of a socket for both protocols.
        let source = source.to_canonical();
        // Upstream means to refuse a hash of another length, but takes them all for one torrent.
        let torrent = required("info_hash")?.try_into().unwrap_or_default();
        let id = required("peer_id")?;
        if id.len() > MAX_PEER_ID {
            return Err(invalid("peer_id"));
        }
        let port = number::<u16>(required("port")?);
        if port == 0 {
            return Err(invalid("port"));
        }
        let wanted = value("numwant").map_or(Ok(DEFAULT_PEERS_WANTED), |wanted| usize::try_from(number::<i32>(wanted)));
        let wanted = wanted.map_err(|_| invalid("numwant"))?;
        let is_stopping = match value("event").unwrap_or_default() {
            b"" | b"empty" | b"completed" | b"started" | b"paused" => false,
            b"stopped" => true,
            _ => return Err(invalid("event")),
        };
        let mut endpoint = octets(parse_address(&from_latin1(claimed)).unwrap_or(source));
        endpoint.extend(port.to_be_bytes());
        Ok(Self {
            torrent: TorrentId::from_v1(torrent),
            source,
            address: if claimed.is_empty() { source.to_string().into_bytes() } else { claimed.to_owned() },
            port,
            peer: Peer { id: id.to_owned(), is_seeder: value("left") == Some(b"0"), endpoint },
            wanted,
            is_compact: value("compact") != Some(b"0"),
            without_peer_ids: value("no_peer_id") == Some(b"1"),
            is_stopping,
        })
    }
}

/// 0 for what is not a number, as `QByteArray::toInt`.
fn number<T: std::str::FromStr + Default>(bytes: &[u8]) -> T {
    let text = str::from_utf8(bytes).unwrap_or_default();
    text.trim_matches(|c: char| c.is_ascii_whitespace() || c == '\u{b}').parse().unwrap_or_default()
}

/// `QHostAddress::setAddress`
fn parse_address(text: &str) -> Option<IpAddr> {
    if !text.contains(':') {
        return parse_ipv4(text).map(IpAddr::V4);
    }
    text.split('%').next()?.parse::<Ipv6Addr>().ok().map(IpAddr::V6)
}

fn octets(address: IpAddr) -> Vec<u8> {
    match address {
        IpAddr::V4(address) => address.octets().to_vec(),
        IpAddr::V6(address) => address.octets().to_vec(),
    }
}

/// Makes room by dropping any one entry, which upstream leaves to chance too.
fn drop_any<K: Clone + Eq + std::hash::Hash, V>(map: &mut HashMap<K, V>) {
    if let Some(key) = map.keys().next().cloned() {
        map.remove(&key);
    }
}

impl Swarms {
    fn answer(&self, announce: Announce) -> Dictionary {
        // Every change is complete before anything can panic.
        let mut swarms = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let Announce { torrent, address, port, ref peer, .. } = announce;
        let key = (address, port);
        if announce.is_stopping {
            if let Some(swarm) = swarms.get_mut(&torrent) {
                swarm.remove(&key);
                if swarm.is_empty() {
                    swarms.remove(&torrent);
                }
            }
        } else {
            if swarms.len() >= MAX_TORRENTS && !swarms.contains_key(&torrent) {
                drop_any(&mut swarms);
            }
            let swarm = swarms.entry(torrent).or_default();
            if swarm.len() >= MAX_PEERS_PER_TORRENT && !swarm.contains_key(&key) {
                drop_any(swarm);
            }
            swarm.insert(key, peer.clone());
        }

        let none = Swarm::new();
        // An unknown torrent gets no entry, which would get around the limit.
        let swarm = swarms.get(&torrent).unwrap_or(&none);
        let count = |is_seeder| swarm.values().filter(|peer| peer.is_seeder == is_seeder).count() as i64;
        let mut answer = Dictionary::default();
        answer.set_integer("interval", ANNOUNCE_INTERVAL);
        answer.set_integer("complete", count(true));
        answer.set_integer("incomplete", count(false));
        answer.set_string("external ip", octets(announce.source));
        let peers = swarm.iter().take(if announce.is_stopping { 0 } else { announce.wanted });
        if announce.is_compact {
            let (v4, v6): (Vec<_>, Vec<_>) =
                peers.map(|(_, peer)| peer.endpoint.as_slice()).partition(|endpoint| endpoint.len() == 6);
            answer.set_string("peers", v4.concat());
            if !v6.is_empty() {
                answer.set_string("peers6", v6.concat());
            }
        } else {
            let describe = |((address, port), peer): (&(Vec<u8>, u16), &Peer)| {
                let mut entry = Dictionary::default();
                entry.set_string("ip", address);
                entry.set_integer("port", i64::from(*port));
                if !announce.without_peer_ids {
                    entry.set_string("peer id", &peer.id);
                }
                entry
            };
            answer.set_dictionaries("peers", peers.map(describe));
        }
        answer
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn announce(swarms: &Swarms, torrent: u32, port: u16, more: &[(&str, &str)]) -> Dictionary {
        let mut hash = vec![0; 16];
        hash.extend(torrent.to_be_bytes());
        let mut query = BTreeMap::from([
            ("info_hash".to_owned(), hash),
            ("peer_id".to_owned(), b"-XX0000-abcdefghijkl".to_vec()),
            ("port".to_owned(), port.to_string().into_bytes()),
        ]);
        query.extend(more.iter().map(|(name, value)| ((*name).to_owned(), value.as_bytes().to_vec())));
        swarms.answer(Announce::read(&query, IpAddr::from([127, 0, 0, 1])).expect("a valid announce"))
    }

    #[test]
    fn a_swarm_has_a_limit() {
        let swarms = Swarms::default();
        for port in 1..=250 {
            announce(&swarms, 1, port, &[]);
        }
        let answer = announce(&swarms, 1, 250, &[("numwant", "1000")]);
        assert_eq!(answer.integer("incomplete"), Some(200));
        assert_eq!(answer.string("peers").map(<[u8]>::len), Some(200 * 6));
        // The newest one is always there.
        let endpoint = [127, 0, 0, 1, 0, 250];
        assert!(answer.string("peers").is_some_and(|peers| peers.chunks(6).any(|peer| peer == endpoint)));
    }

    #[test]
    fn the_number_of_torrents_has_a_limit() {
        let swarms = Swarms::default();
        for torrent in 0..=10_000 {
            announce(&swarms, torrent, 1, &[]);
        }
        assert_eq!(swarms.0.lock().unwrap().len(), MAX_TORRENTS);
        // To leave an unknown torrent does not make it known.
        let before = swarms.0.lock().unwrap().len();
        announce(&swarms, 99_999, 1, &[("event", "stopped")]);
        assert_eq!(swarms.0.lock().unwrap().len(), before);
    }

    #[test]
    fn peers_of_both_protocols_are_kept_apart() {
        let swarms = Swarms::default();
        announce(&swarms, 1, 80, &[("ip", "fd00::1%eth0")]);
        announce(&swarms, 1, 80, &[("ip", "10.1")]);
        let answer = announce(&swarms, 1, 80, &[("ip", "a.example")]);
        let v6 = [&"fd00::1".parse::<Ipv6Addr>().unwrap().octets()[..], &[0, 80]].concat();
        assert_eq!(answer.string("peers6"), Some(&v6[..]));
        let v4: Vec<_> = answer.string("peers").unwrap().chunks(6).map(<[u8]>::to_vec).collect();
        assert_eq!(v4.len(), 2);
        // A name says nothing in the compact form, so the real address stands for it.
        assert!(v4.contains(&vec![10, 0, 0, 1, 0, 80]) && v4.contains(&vec![127, 0, 0, 1, 0, 80]));
    }
}
