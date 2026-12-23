//! Adding torrents from what a user types: a magnet link, a hash or a file.
//! Ported from upstream's `addtorrentmanager.cpp` and `torrentdescriptor.cpp`.

use std::fs::{self, File};
use std::io::Read;

use mr_config::{Utf8Path, Utf8PathBuf};
use mr_engine::{AddParams, InfoHashes, LoadLimits, has_setting};
use tokio::task::spawn_blocking;

use crate::params::AutoDelete;
use crate::{AddError, AddOptions, CoreHandle, Event, LogKind};

enum Source {
    Magnet(String),
    Url,
    File(Utf8PathBuf),
}

impl From<&str> for Source {
    fn from(text: &str) -> Self {
        let starts = |prefix: &str| text.get(..prefix.len()).is_some_and(|start| start.eq_ignore_ascii_case(prefix));
        let is_hex = text.bytes().all(|byte| byte.is_ascii_hexdigit());
        let is_base32 = text.bytes().all(|byte| byte.is_ascii_alphabetic() || (b'2'..=b'7').contains(&byte));
        match text.len() {
            _ if starts("magnet:") => Self::Magnet(text.to_owned()),
            _ if starts("http:") || starts("https:") => Self::Url,
            _ if starts("file://") => Self::File(percent_decode(&text["file://".len()..]).into()),
            64 if is_hex => Self::Magnet(format!("magnet:?xt=urn:btmh:1220{text}")),
            40 if is_hex => Self::Magnet(format!("magnet:?xt=urn:btih:{text}")),
            32 if is_base32 => Self::Magnet(format!("magnet:?xt=urn:btih:{text}")),
            _ => Self::File(text.into()),
        }
    }
}

fn percent_decode(text: &str) -> String {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let [first, tail @ ..] = rest {
        let code = tail.first_chunk().filter(|_| *first == b'%').and_then(|digits: &[u8; 2]| {
            let digits =
                str::from_utf8(digits).ok().filter(|digits| digits.bytes().all(|byte| byte.is_ascii_hexdigit()))?;
            u8::from_str_radix(digits, 16).ok()
        });
        bytes.push(code.unwrap_or(*first));
        rest = if code.is_some() { &tail[2..] } else { tail };
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn read_torrent(path: &Utf8Path, limits: LoadLimits) -> Result<AddParams, String> {
    let mut data = Vec::new();
    // One byte more than allowed is enough for the engine to refuse the file.
    let most = u64::try_from(limits.max_buffer_size).unwrap_or(0) + 1;
    let read = File::open(path).and_then(|file| file.take(most).read_to_end(&mut data));
    read.map_err(|error| error.to_string())?;
    AddParams::from_torrent(&data, limits).map_err(|error| error.to_string())
}

/// Drops trackers that upstream does not hand to the engine.
fn remove_unsupported_trackers(params: &mut AddParams) {
    let mut fields = params.fields();
    let before = fields.trackers.len();
    fields.trackers.retain(|tracker| is_supported_tracker(&tracker.url));
    if fields.trackers.len() != before {
        params.set_fields(&fields);
    }
}

fn is_supported_tracker(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once("://") else { return false };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or_default();
    let is_web_socket = || has_setting("webtorrent_stun_server");
    match scheme.to_ascii_lowercase().as_str() {
        "http" | "https" | "udp" => !host.is_empty() && !host.starts_with(':'),
        "ws" | "wss" => is_web_socket() && !host.is_empty() && !host.starts_with(':'),
        _ => false,
    }
}

impl CoreHandle {
    /// Adds a magnet link, a hash or a torrent file. Returns false if the session refused it, and
    /// logs the reason.
    pub async fn add_source(&self, source: &str, options: &AddOptions) -> bool {
        let fail = |reason: &str| {
            let text = format!("Failed to add torrent. Source: \"{source}\". Reason: \"{reason}\"");
            self.log.add(LogKind::Warning, text);
            false
        };
        let (loaded, file) = match Source::from(source) {
            Source::Url => return fail("Downloading torrents from a URL is not supported yet"),
            Source::Magnet(uri) => (AddParams::from_magnet(&uri).map_err(|error| error.to_string()), None),
            Source::File(path) => {
                let limits = self.settings.load_limits();
                let file = path.clone();
                let read = spawn_blocking(move || read_torrent(&path, limits)).await;
                (read.unwrap_or_else(|error| Err(error.to_string())), Some(file))
            }
        };
        let mut params = match loaded {
            Ok(params) => params,
            Err(reason) => return fail(&reason),
        };
        remove_unsupported_trackers(&mut params);

        let hashes = params.info().info_hashes;
        let mode = self.settings.auto_delete();
        let file = file.filter(|_| mode != AutoDelete::Never);
        // Before the command, so that the answer cannot be missed.
        let events = file.map(|file| (file, self.subscribe()));
        let options = options.clone();
        match self.call(move |session| session.add_torrent(params, &options)).await {
            Some(Ok(())) => {
                if let Some((file, events)) = events {
                    tokio::spawn(delete_when_added(file, hashes, events));
                }
                true
            }
            Some(Err(AddError::Duplicate(_))) => {
                if let Some((file, _)) = events.filter(|_| mode == AutoDelete::Always) {
                    // As in upstream, a file that cannot be deleted stays.
                    let _ = fs::remove_file(file);
                }
                false
            }
            Some(Err(error)) => fail(&error.to_string()),
            None => fail("the session has ended"),
        }
    }
}

async fn delete_when_added(
    file: Utf8PathBuf,
    hashes: InfoHashes,
    mut events: tokio::sync::mpsc::UnboundedReceiver<Event>,
) {
    while let Some(event) = events.recv().await {
        match event {
            Event::TorrentAdded(torrent) if torrent.hashes == hashes => {
                let _ = fs::remove_file(file);
                return;
            }
            Event::AddTorrentFailed { hashes: failed, .. } if failed == hashes => return,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Source, is_supported_tracker};

    #[test]
    fn sources() {
        let magnet = |text: &str| match Source::from(text) {
            Source::Magnet(uri) => uri,
            _ => panic!("{text} is not a magnet link"),
        };
        let file = |text: &str| match Source::from(text) {
            Source::File(path) => path.to_string(),
            _ => panic!("{text} is not a file"),
        };
        assert_eq!(magnet("Magnet:?xt=a"), "Magnet:?xt=a");
        assert_eq!(magnet(&"a".repeat(40)), format!("magnet:?xt=urn:btih:{}", "a".repeat(40)));
        assert_eq!(magnet(&"a2".repeat(16)), format!("magnet:?xt=urn:btih:{}", "a2".repeat(16)));
        assert_eq!(magnet(&"0".repeat(64)), format!("magnet:?xt=urn:btmh:1220{}", "0".repeat(64)));
        assert_eq!(file(&"0".repeat(32)), "0".repeat(32));
        assert_eq!(file("file:///a%20b%2gé%"), "/a b%2gé%");
        assert_eq!(file("é.torrent"), "é.torrent");
        assert!(matches!(Source::from("HTTPS://x/a.torrent"), Source::Url));
    }

    #[test]
    fn trackers() {
        for url in ["http://a/announce", "HTTPS://a:1", "udp://user@[::1]:80/x"] {
            assert!(is_supported_tracker(url), "{url}");
        }
        for url in ["", "a", "ftp://a/", "http:///announce", "udp://:80"] {
            assert!(!is_supported_tracker(url), "{url}");
        }
    }
}
