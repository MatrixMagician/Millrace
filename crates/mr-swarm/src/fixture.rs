use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use mr_engine::{AddParams, CreateRequest, NewFile, TorrentFormat, TrackerSpec, create_torrent};

use crate::peer::LIMITS;

/// One kind of torrent that both programs must handle.
#[derive(Clone, Copy, Debug)]
pub struct Fixture {
    pub name: &'static str,
    format: TorrentFormat,
    files: &'static [(&'static str, usize)],
    is_private: bool,
    /// The content comes from a web seed instead of a peer.
    pub web_seed: bool,
    /// The downloader starts from a magnet link instead of the torrent file.
    pub magnet: bool,
}

const SINGLE: &[(&str, usize)] = &[("single.bin", 1_500_000)];
const MULTI: &[(&str, usize)] = &[
    ("multi/a.bin", 700_001),
    ("multi/empty", 0),
    ("multi/one", 1),
    ("multi/sub/\u{e9}\u{4e2d}.bin", 300_000),
    ("multi/z.bin", 40_000),
];

pub fn fixtures() -> impl Iterator<Item = Fixture> {
    let plain =
        |name, format, files| Fixture { name, format, files, is_private: false, web_seed: false, magnet: false };
    [
        plain("v1", TorrentFormat::V1, SINGLE),
        plain("v1-multi", TorrentFormat::V1, MULTI),
        plain("v2", TorrentFormat::V2, SINGLE),
        plain("v2-multi", TorrentFormat::V2, MULTI),
        plain("hybrid", TorrentFormat::Hybrid, SINGLE),
        // A hybrid torrent with several files has pad files.
        plain("hybrid-multi-padded", TorrentFormat::Hybrid, MULTI),
        Fixture { is_private: true, ..plain("private", TorrentFormat::V1, MULTI) },
        Fixture { web_seed: true, ..plain("web-seed", TorrentFormat::V1, SINGLE) },
        Fixture { web_seed: true, ..plain("web-seed-multi", TorrentFormat::V1, MULTI) },
        Fixture { magnet: true, ..plain("magnet", TorrentFormat::V1, MULTI) },
        Fixture { magnet: true, ..plain("magnet-v2", TorrentFormat::V2, MULTI) },
        Fixture { magnet: true, ..plain("magnet-hybrid", TorrentFormat::Hybrid, MULTI) },
    ]
    .into_iter()
}

impl Fixture {
    pub fn files(&self) -> impl Iterator<Item = (&'static str, Vec<u8>)> {
        self.files.iter().map(|(path, size)| (*path, content(path, *size)))
    }

    /// Writes the content below `root` and returns the torrent file.
    pub fn create(&self, root: &Path, tracker: &str, web_seed: Option<&str>) -> Result<Vec<u8>> {
        for (path, bytes) in self.files() {
            let path = root.join(path);
            fs::create_dir_all(path.parent().context("a fixture path has a parent")?)?;
            fs::write(path, bytes)?;
        }
        let file = |path: &str, size| NewFile { path: path.to_owned(), size, is_executable: false };
        let files = self.files.iter().map(|(path, size)| file(path, *size as i64));
        let request = CreateRequest {
            parent_path: root.to_str().context("non-UTF-8 path")?.to_owned(),
            files: files.collect(),
            piece_size: 65536,
            format: self.format,
            trackers: vec![TrackerSpec { url: tracker.to_owned(), tier: 0 }],
            url_seeds: web_seed.map(str::to_owned).into_iter().collect(),
            creator: "mr-swarm".to_owned(),
            comment: self.name.to_owned(),
            // Makes the info-hash differ between fixtures with equal content.
            source: self.name.to_owned(),
            is_private: self.is_private,
        };
        Ok(create_torrent(&request, |_, _| true)?.data)
    }

    /// What the downloader adds: the torrent, or a magnet link that names only one of its hashes.
    pub fn params(&self, torrent: &[u8], tracker: &str) -> Result<AddParams> {
        let params = AddParams::from_torrent(torrent, LIMITS)?;
        if !self.magnet {
            return Ok(params);
        }
        let hex = |bytes: &[u8]| bytes.iter().map(|byte| format!("{byte:02x}")).collect::<String>();
        let hashes = params.info().info_hashes;
        let topic = if hashes.has_v1 {
            format!("urn:btih:{}", hex(&hashes.v1))
        } else {
            format!("urn:btmh:1220{}", hex(&hashes.v2))
        };
        Ok(AddParams::from_magnet(&format!("magnet:?xt={topic}&tr={tracker}"))?)
    }
}

/// Repeatable bytes that differ from file to file and do not compress.
fn content(name: &str, size: usize) -> Vec<u8> {
    let mut state = name
        .bytes()
        .fold(0x9e37_79b9_7f4a_7c15_u64, |state, byte| (state ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3));
    let words = std::iter::repeat_with(|| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state.to_le_bytes()
    });
    words.flatten().take(size).collect()
}
