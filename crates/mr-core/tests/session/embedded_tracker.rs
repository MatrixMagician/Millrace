//! The embedded tracker, asked by real sessions on the loopback interface.

use std::net::TcpStream;

use anyhow::Result;
use mr_core::{AddOptions, TorrentState, TrackerState};
use mr_engine::AddParams;
use mr_swarm::{LIMITS, free_port};

use crate::{Rig, Running, fixture};

fn listens(port: u16) -> bool {
    TcpStream::connect(("127.0.0.1", port)).is_ok()
}

async fn switch(running: &Running, port: u16, enabled: bool) -> Result<()> {
    running.settings.set("Preferences/Advanced/trackerPort", &i32::from(port));
    running.settings.set("BitTorrent/TrackerEnabled", &enabled);
    running.call(|session| session.apply_embedded_tracker()).await
}

/// Nobody tells the two sessions of each other but the tracker.
#[tokio::test(flavor = "multi_thread")]
async fn peers_find_each_other_through_the_tracker() -> Result<()> {
    let port = free_port()?;
    let settings = format!("TrackerEnabled=true\n\n[Preferences]\nAdvanced\\trackerPort={port}\n");
    let (seeding, downloading) = (Rig::new(&settings)?, Rig::new("")?);
    let mut seeder = seeding.start().await?;
    let files = seeding.path("complete");
    let url = format!("http://127.0.0.1:{port}/announce");
    let torrent = fixture("hybrid").create(files.as_std_path(), &url, None)?;
    let options = AddOptions { save_path: files, ..AddOptions::default() };
    let id = seeder.add(AddParams::from_torrent(&torrent, LIMITS)?, options).await?.id;
    let announced = |torrent: &mr_core::TorrentView| {
        torrent.trackers.iter().any(|tracker| tracker.status.state == TrackerState::Working)
    };
    seeder.until(id, "answer of the tracker", announced).await?;

    let mut downloader = downloading.start().await?;
    downloader.add(AddParams::from_torrent(&torrent, LIMITS)?, AddOptions::default()).await?;
    downloader.until(id, "download", |torrent| torrent.state == TorrentState::StalledUploading).await?;
    downloader.stop().await?;
    seeder.stop().await?;
    assert!(!listens(port));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn the_tracker_follows_its_settings_at_once() -> Result<()> {
    let rig = Rig::new("")?;
    let running = rig.start().await?;
    let (first, second) = (free_port()?, free_port()?);
    switch(&running, first, true).await?;
    assert!(listens(first));
    switch(&running, second, true).await?;
    assert!(!listens(first) && listens(second));
    switch(&running, second, false).await?;
    assert!(!listens(second));

    let taken = std::net::TcpListener::bind(("0.0.0.0", first))?;
    switch(&running, first, true).await?;
    let failure = format!(
        "Embedded Tracker: Unable to bind to IP: 0.0.0.0, port: {first}. Reason: The bound address is already in use"
    );
    assert!(running.log_text().contains(&failure), "{}", running.log_text());
    drop(taken);
    switch(&running, first, true).await?;
    assert!(listens(first));
    running.stop().await
}
