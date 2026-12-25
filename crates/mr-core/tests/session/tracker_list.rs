//! Trackers from a list on a server on the loopback interface.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use anyhow::Result;
use mr_core::{AddOptions, TorrentId};

use crate::{Rig, Running};

const LIST: &str = "http://x/\n\nhttp://y/\n";
const OWN: &str = "http://127.0.0.1:9/announce";

/// Answers the first request and never another.
pub fn serve_once(answer: &'static str) -> Result<(String, Arc<AtomicUsize>)> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let url = format!("http://{}/announce", listener.local_addr()?);
    let requests = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&requests);
    thread::spawn(move || {
        let mut unanswered = Vec::new();
        for mut stream in listener.incoming().flatten() {
            let request = BufReader::new(&stream).lines().map_while(|line| line.ok().filter(|line| !line.is_empty()));
            request.for_each(drop);
            if count.fetch_add(1, Ordering::Relaxed) == 0 {
                let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close", answer.len());
                // The client may be gone.
                let _ = write!(stream, "{head}\r\n\r\n{answer}");
            } else {
                unanswered.push(stream);
            }
        }
    });
    Ok((url, requests))
}

fn trackers(running: &Running, id: TorrentId) -> Result<Vec<(String, u8)>> {
    Ok(running.torrent(id)?.trackers.iter().map(|tracker| (tracker.url.clone(), tracker.tier)).collect())
}

fn with_list() -> [(String, u8); 3] {
    [(OWN.to_owned(), 0), ("http://x/".to_owned(), 1), ("http://y/".to_owned(), 2)]
}

#[tokio::test(flavor = "multi_thread")]
async fn a_downloaded_tracker_list_goes_to_public_torrents() -> Result<()> {
    let (url, requests) = serve_once(LIST)?;
    let rig = Rig::new("")?;
    let file = rig.path("test/data/additional_trackers_from_url.txt");
    let mut running = rig.start().await?;
    running.settings.set("BitTorrent/Session/AddTrackersFromURLEnabled", &true);
    running.settings.set("BitTorrent/Session/AdditionalTrackersURL", &url);
    running.call(|session| session.apply_settings()).await?;
    let updated = |running: &Running| running.log_text().contains("Tracker list updated").then_some(());
    running.wait("tracker list", |_| updated(&running)).await?;
    assert_eq!(fs::read_to_string(&file)?, LIST);
    let public = running.add_stopped(&rig, "v1", AddOptions::default()).await?;
    assert_eq!(trackers(&running, public)?, with_list());
    let private = running.add_stopped(&rig, "private", AddOptions::default()).await?;
    assert_eq!(trackers(&running, private)?, [(OWN.to_owned(), 0)]);
    running.stop().await?;

    // The next run asks again, as upstream does, and serves the kept file while nothing answers.
    let mut running = rig.start().await?;
    let second = running.add_stopped(&rig, "v1-multi", AddOptions::default()).await?;
    assert_eq!(trackers(&running, second)?, with_list());
    running.wait("second request", |_| (requests.load(Ordering::Relaxed) == 2).then_some(())).await?;

    running.settings.set("BitTorrent/Session/AddTrackersFromURLEnabled", &false);
    running.call(|session| session.apply_settings()).await?;
    running.wait("removal", |_| (!file.exists()).then_some(())).await?;
    let third = running.add_stopped(&rig, "v2", AddOptions::default()).await?;
    assert_eq!(trackers(&running, third)?, [(OWN.to_owned(), 0)]);
    running.stop().await
}
