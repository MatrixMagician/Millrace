//! Seeds one torrent on the loopback interface until standard input closes.
//! usage: mr-seeder <torrent file> <save path> [port]

use std::io::{Read, stdin};
use std::path::PathBuf;

use anyhow::{Context, Result, anyhow};
use mr_engine::{AddParams, DiskIo, TorrentEvent, TorrentKey};
use mr_swarm::{LIMITS, Peer};

fn main() -> Result<()> {
    let mut arguments = std::env::args_os().skip(1);
    let mut next = |name| arguments.next().with_context(|| format!("missing argument: {name}"));
    let torrent = std::fs::read(next("torrent file")?)?;
    let save_path = PathBuf::from(next("save path")?);
    let port = arguments.next().map_or(Ok(0), |port| port.to_string_lossy().parse())?;

    let mut peer = Peer::start_on(DiskIo::Default, port)?;
    let key = TorrentKey::new(1).context("keys start at 1")?;
    peer.add(AddParams::from_torrent(&torrent, LIMITS)?, key, &save_path)?.map_err(|failure| anyhow!("{failure:?}"))?;
    peer.wait_for_event("complete content", key, |event| matches!(event, TorrentEvent::Finished).then_some(()))?;
    println!("seeding on port {}", peer.port);
    stdin().read_to_end(&mut Vec::new())?;
    Ok(())
}
