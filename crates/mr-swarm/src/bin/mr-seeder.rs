//! Seeds one torrent on the loopback interface until standard input closes.
//! usage: mr-seeder <torrent file> <save path> [port] [bytes per second] [port of a downloader]
//! Prints a magnet link to itself once it is ready, and keeps connecting to the downloader.

use std::io::{Read, stdin};
use std::path::PathBuf;
use std::process::exit;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use mr_engine::{AddParams, DiskIo, TorrentEvent, TorrentKey};
use mr_swarm::{LIMITS, Peer, connect, magnet};

fn main() -> Result<()> {
    let mut arguments = std::env::args_os().skip(1);
    let mut next = |name| arguments.next().with_context(|| format!("missing argument: {name}"));
    let torrent = std::fs::read(next("torrent file")?)?;
    let save_path = PathBuf::from(next("save path")?);
    let port = arguments.next().map_or(Ok(0), |port| port.to_string_lossy().parse())?;
    let upload_limit = arguments.next().map_or(Ok(0), |limit| limit.to_string_lossy().parse())?;
    let downloader = arguments.next().map(|port| port.to_string_lossy().parse()).transpose()?;

    let mut peer = Peer::start_on(DiskIo::Default, port)?;
    let key = TorrentKey::new(1).context("keys start at 1")?;
    let handle = peer.add(AddParams::from_torrent(&torrent, LIMITS)?, key, &save_path)?;
    let handle = handle.map_err(|failure| anyhow!("{failure:?}"))?;
    handle.set_upload_limit(upload_limit)?;
    peer.wait_for_event("complete content", key, |event| matches!(event, TorrentEvent::Finished).then_some(()))?;
    println!("{}", magnet(&torrent, peer.port)?);
    thread::spawn(|| {
        // Any end of the input ends the program.
        let _ = stdin().read_to_end(&mut Vec::new());
        exit(0);
    });
    loop {
        if let Some(port) = downloader {
            connect(&*handle, port)?;
        }
        peer.run_for(Duration::from_millis(500))?;
    }
}
