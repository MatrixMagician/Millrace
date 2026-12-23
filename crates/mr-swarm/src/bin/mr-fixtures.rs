//! Writes every fixture torrent, and optionally its content.
//! usage: mr-fixtures <torrent directory> <tracker URL> [content directory]

use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result};
use mr_swarm::fixtures;

fn main() -> Result<()> {
    let mut arguments = std::env::args().skip(1);
    let torrents = PathBuf::from(arguments.next().context("missing torrent directory")?);
    let tracker = arguments.next().context("missing tracker URL")?;
    let content = arguments.next().map_or_else(|| std::env::temp_dir().join("mr-fixtures"), PathBuf::from);
    fs::create_dir_all(&torrents)?;
    for fixture in fixtures() {
        let web_seed = fixture.web_seed.then_some("http://127.0.0.1:9/");
        fs::write(torrents.join(format!("{}.torrent", fixture.name)), fixture.create(&content, &tracker, web_seed)?)?;
    }
    Ok(())
}
