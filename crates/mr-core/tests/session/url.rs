//! Torrents from a URL, with a server on the loopback interface.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use anyhow::Result;
use mr_core::{AddOptions, AddOutcome, TorrentId, TorrentState};
use mr_engine::AddParams;
use mr_swarm::{FileServer, LIMITS, Seed};

use crate::Rig;

/// Answers every request with a redirect after a moment, and counts them.
fn redirect_to(location: String) -> Result<(String, Arc<AtomicUsize>)> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let url = format!("http://{}/link", listener.local_addr()?);
    let requests = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&requests);
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            count.fetch_add(1, Ordering::Relaxed);
            let request = BufReader::new(&stream).lines().map_while(|line| line.ok().filter(|line| !line.is_empty()));
            request.for_each(drop);
            thread::sleep(Duration::from_millis(200));
            // The client may be gone.
            let _ = write!(
                stream,
                "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
        }
    });
    Ok((url, requests))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_torrent_file_behind_a_url_is_added() -> Result<()> {
    let source = Seed::start("v1", 0)?;
    let rig = Rig::new("")?;
    fs::write(rig.path("a.torrent"), &source.torrent)?;
    let server = FileServer::start(rig.path("").into_std_path_buf())?;
    let running = rig.start().await?;
    let options = AddOptions { category: "c".to_owned(), ..AddOptions::default() };
    let url = format!("{}a.torrent", server.url);
    assert_eq!(running.handle().add_source(&url, &options).await, AddOutcome::Pending);
    let id = TorrentId::new(&AddParams::from_torrent(&source.torrent, LIMITS)?.info().info_hashes);
    let torrent = running.state(id, TorrentState::StalledUploading).await?;
    assert_eq!(torrent.category, "c");
    assert!(running.log_text().contains(&format!("Downloading torrent... Source: \"{url}\"")));
    running.stop().await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_redirect_to_a_magnet_link_is_added_once() -> Result<()> {
    let source = Seed::start("v1", 0)?;
    let (url, requests) = redirect_to(source.magnet()?)?;
    let rig = Rig::new("")?;
    let running = rig.start().await?;
    let options = AddOptions::default();
    let outcomes =
        [running.handle().add_source(&url, &options).await, running.handle().add_source(&url, &options).await];
    assert_eq!(outcomes, [AddOutcome::Pending; 2]);
    let id = TorrentId::new(&AddParams::from_torrent(&source.torrent, LIMITS)?.info().info_hashes);
    running.state(id, TorrentState::StalledUploading).await?;
    assert_eq!(requests.load(Ordering::Relaxed), 1);

    // Once it is done, the same URL counts again.
    running.handle().add_source(&url, &options).await;
    let text = format!("Detected an attempt to add a duplicate torrent. Source: {url}. Existing torrent");
    running.wait("duplicate", |_| running.log_text().contains(&text).then_some(())).await?;
    running.stop().await
}

#[tokio::test(flavor = "multi_thread")]
async fn failures_go_to_the_log() -> Result<()> {
    let rig = Rig::new("TorrentFileSizeLimit=1000\n")?;
    fs::write(rig.path("large"), vec![b'x'; 2000])?;
    fs::write(rig.path("page"), "<html>")?;
    let server = FileServer::start(rig.path("").into_std_path_buf())?;
    let running = rig.start().await?;
    let reasons = [
        ("missing", "The remote content was not found at the server (404)"),
        ("large", "The file size (1.9\u{a0}KiB) exceeds the download limit (1,000\u{a0}B)"),
        ("page", ""),
    ];
    for (name, reason) in reasons {
        let url = format!("{}{name}", server.url);
        assert_eq!(running.handle().add_source(&url, &AddOptions::default()).await, AddOutcome::Pending);
        let text = format!("Failed to add torrent. Source: \"{url}\". Reason: \"{reason}");
        running.wait(&text, |_| running.log_text().contains(&text).then_some(())).await?;
    }
    assert!(running.handle().view().torrents.is_empty());
    running.stop().await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_url_names_a_local_file() -> Result<()> {
    let rig = Rig::new("")?;
    let torrent = crate::fixture("v1").create(rig.path("source").as_std_path(), "http://127.0.0.1:9/announce", None)?;
    fs::write(rig.path("a b\u{e9}.torrent"), &torrent)?;
    let running = rig.start().await?;
    let url = format!("file://{}", rig.path("a%20b%C3%A9.torrent"));
    let id = TorrentId::new(&AddParams::from_torrent(&torrent, LIMITS)?.info().info_hashes);
    assert_eq!(running.handle().add_source(&url, &AddOptions::default()).await, AddOutcome::Added(id));
    running.stop().await
}
