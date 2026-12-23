//! Feeds damaged torrents, resume data and magnet links through the bridge.
//! usage: mr-fuzz <seconds> [seed]
//!
//! Build with `MR_SANITIZE=address,undefined` to check the C++ side. The input in use is saved to
//! `$TMPDIR/mr-fuzz-<process id>`, so a crash leaves its input behind.

use std::time::{Duration, Instant};
use std::{env, fs, process};

use anyhow::{Context, Result};
use mr_engine::{AddParams, AlertBody, DiskIo, RemoveMode, ResumeFlags, TorrentEvent, TorrentKey};
use mr_swarm::{LIMITS, Peer, fixtures};

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Torrent,
    Resume,
    Magnet,
}

fn main() -> Result<()> {
    let mut arguments = env::args().skip(1);
    let seconds: u64 = arguments.next().context("usage: mr-fuzz <seconds> [seed]")?.parse()?;
    let seed = arguments.next().map_or(Ok(1), |seed| seed.parse())?;
    let mut random = Random(seed);
    let root = env::temp_dir().join(format!("mr-fuzz-content-{}", process::id()));
    let input_path = env::temp_dir().join(format!("mr-fuzz-{}", process::id()));

    let corpus = corpus(&root)?;
    let mut peer = Peer::start(DiskIo::Default)?;
    let (mut runs, mut accepted, mut added) = (0_u64, 0_u64, 0_u64);
    let deadline = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < deadline {
        let (kind, original) = &corpus[random.below(corpus.len())];
        let other = &corpus[random.below(corpus.len())].1;
        let input = random.damage(original, other);
        fs::write(&input_path, &input)?;
        runs += 1;
        let Some(params) = parse(*kind, &input) else { continue };
        accepted += 1;
        exercise(&params);
        if accepted % 8 == 0 {
            added +=
                u64::from(add_and_remove(&mut peer, params, TorrentKey::new(runs).context("runs start at 1")?, &root)?);
        }
    }
    println!("seed {seed}: {runs} inputs, {accepted} parsed, {added} added to a session");
    fs::remove_file(input_path)?;
    fs::remove_dir_all(root)?;
    Ok(())
}

fn corpus(root: &std::path::Path) -> Result<Vec<(Kind, Vec<u8>)>> {
    let mut corpus = Vec::new();
    for fixture in fixtures() {
        let torrent = fixture.create(root, "http://127.0.0.1:9/announce", Some("http://127.0.0.1:9/"))?;
        let mut params = fixture.params(&torrent, "http://127.0.0.1:9/announce")?;
        let mut fields = params.fields();
        fields.save_path = "/nonexistent".to_owned();
        fields.file_priorities = vec![4, 0, 7];
        params.set_fields(&fields);
        corpus.push((Kind::Resume, params.to_resume_data()?));
        corpus.push((Kind::Torrent, torrent));
    }
    let magnet = "magnet:?xt=urn:btih:6453b2bef1561ef13e9001a1dedbe280d519d156&xt=urn:btmh:1220\
        04dfdc6fcb15ea7e976972faf9c505bafd54ba163365b7dff161363cd80423eb&dn=name&tr=http://127.0.0.1:9/announce\
        &ws=http://127.0.0.1:9/&x.pe=127.0.0.1:9&so=0-2,4&tr.1=udp://127.0.0.1:9";
    corpus.push((Kind::Magnet, magnet.into()));
    Ok(corpus)
}

fn parse(kind: Kind, input: &[u8]) -> Option<AddParams> {
    match kind {
        Kind::Torrent => AddParams::from_torrent(input, LIMITS).ok(),
        Kind::Resume => AddParams::from_resume_data(input, LIMITS).ok(),
        Kind::Magnet => AddParams::from_magnet(&String::from_utf8_lossy(input)).ok(),
    }
}

/// Reads everything back, writes the fields unchanged and serialises both ways.
fn exercise(params: &AddParams) {
    let fields = params.fields();
    let mut copy = params.clone();
    copy.set_fields(&fields);
    params.info();
    if let Some(metadata) = params.metadata() {
        metadata.describe().ok();
        metadata.piece_hashes();
        metadata.info_section();
        copy.set_metadata(&metadata);
    }
    copy.to_resume_data().ok();
    copy.to_torrent_file().ok();
}

fn add_and_remove(peer: &mut Peer, params: AddParams, key: TorrentKey, root: &std::path::Path) -> Result<bool> {
    let Ok(handle) = peer.add(params, key, root)? else { return Ok(false) };
    handle.save_resume_data(ResumeFlags::SAVE_INFO_DICT)?;
    // The torrent may fail at any point, and an error is as good an answer as a value.
    handle.status().ok();
    handle.trackers().ok();
    handle.peers().ok();
    handle.file_progress(false).ok();
    handle.metadata().ok();
    peer.engine.post_torrent_updates()?;
    peer.engine.remove_torrent(key, RemoveMode::KeepAll)?;
    peer.wait_for("removal", |alert| {
        matches!(&alert.body, AlertBody::Torrent { key: from, event: TorrentEvent::Removed(_) } if *from == Some(key))
            .then_some(())
    })?;
    Ok(true)
}

/// xorshift64, so that a seed repeats a run.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % limit.max(1) as u64).expect("below a usize")
    }

    fn damage(&mut self, original: &[u8], other: &[u8]) -> Vec<u8> {
        const TOKENS: &[&[u8]] = &[
            b"i-1e",
            b"i0e",
            b"i9223372036854775807e",
            b"i-9223372036854775808e",
            b"i4294967296e",
            b"0:",
            b"le",
            b"de",
            b"d",
            b"l",
            b"e",
            b"99999999:",
            b"2147483648:",
            b"..",
            b"/",
            b"\0",
            b"\xff\xfe",
            b"6:length",
            b"12:piece lengthi1e",
            b"4:attr1:p",
            b"9:file treede",
            b"12:meta versioni2e",
            b"6:piecesle",
            b"%00",
            b"&so=0-99999999",
            b"&xt=urn:btih:",
            b"&x.pe=[::1]:0",
        ];
        let mut data = original.to_vec();
        for _ in 0..1 + self.below(4) {
            let at = self.below(data.len() + 1);
            let end = (at + self.below(24)).min(data.len());
            match self.below(6) {
                0 if at < data.len() => data[at] ^= 1 << self.below(8),
                1 if at < data.len() => data[at] = b"0123456789deil:-"[self.below(16)],
                2 => drop(data.drain(at..end)),
                3 => drop(data.splice(at..at, data[at..end].to_vec())),
                4 => drop(data.splice(at..end, TOKENS[self.below(TOKENS.len())].iter().copied())),
                _ => {
                    let from = self.below(other.len());
                    data.truncate(at);
                    data.extend_from_slice(&other[from..(from + 200).min(other.len())]);
                }
            }
        }
        data
    }
}
