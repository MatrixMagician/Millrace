//! Adding torrents from what a user types: a magnet link, a hash or a file.
//! Ported from upstream's `addtorrentmanager.cpp` and `torrentdescriptor.cpp`.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read;
use std::sync::{MutexGuard, PoisonError};

use mr_config::{Utf8Path, Utf8PathBuf};
use mr_engine::{AddParams, InfoHashes, LoadLimits, has_setting};
use mr_net::{DownloadError, Downloaded};
use tokio::task::spawn_blocking;

use crate::backup::Original;
use crate::params::AutoDelete;
use crate::{AddError, AddOptions, CoreHandle, Event, LogKind, Session, TorrentId};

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

impl Original {
    /// Of a magnet link or a hash. Anything else has to be downloaded or read first.
    pub(crate) fn from_link(text: &str) -> Self {
        if let Source::Magnet(uri) = Source::from(text) { Self::Magnet(uri) } else { Self::Data }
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

/// Upstream has libtorrent read the file, and logs its message with the number behind it.
fn in_libtorrents_words(error: &std::io::Error) -> String {
    let text = error.to_string();
    match error.raw_os_error() {
        Some(number) => text.replace(&format!(" (os error {number})"), &format!(" [generic:{number}]")),
        None => text,
    }
}

pub(crate) fn read_torrent(path: &Utf8Path, limits: LoadLimits) -> Result<AddParams, String> {
    let mut data = Vec::new();
    // One byte more than allowed is enough for the engine to refuse the file.
    let most = u64::try_from(limits.max_buffer_size).unwrap_or(0) + 1;
    let read = File::open(path).and_then(|file| file.take(most).read_to_end(&mut data));
    read.map_err(|error| in_libtorrents_words(&error))?;
    parse_torrent(&data, limits)
}

fn parse_torrent(data: &[u8], limits: LoadLimits) -> Result<AddParams, String> {
    let params = AddParams::from_torrent(data, limits).map_err(|error| error.to_string())?;
    Ok(without_unsupported_trackers(params))
}

fn read_magnet(uri: &str) -> Result<AddParams, String> {
    let params = AddParams::from_magnet(uri).map_err(|error| error.to_string())?;
    Ok(without_unsupported_trackers(params))
}

fn read_download(answer: Result<Downloaded, DownloadError>, limits: LoadLimits) -> Result<AddParams, String> {
    match answer.map_err(|error| error.to_string())? {
        Downloaded::Data(data) => parse_torrent(&data, limits),
        Downloaded::Magnet(uri) => read_magnet(&uri),
    }
}

/// Drops trackers that upstream does not hand to the engine.
fn without_unsupported_trackers(mut params: AddParams) -> AddParams {
    let mut fields = params.fields();
    let before = fields.trackers.len();
    fields.trackers.retain(|tracker| is_supported_tracker(&tracker.url));
    if fields.trackers.len() != before {
        params.set_fields(&fields);
    }
    params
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

/// Reads a magnet link or an info-hash. Ported from `TorrentDescriptor::parse`.
pub fn parse_magnet(text: &str) -> Result<AddParams, String> {
    match Source::from(text) {
        Source::Magnet(uri) => read_magnet(&uri),
        // The engine says what is wrong with it.
        _ => read_magnet(text),
    }
}

/// Whether a text is a magnet link, an info-hash or an HTTP address.
pub fn is_link(text: &str) -> bool {
    !matches!(Source::from(text), Source::File(_))
}

/// What became of a source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddOutcome {
    Added(TorrentId),
    /// It downloads first. Failures go to the log.
    Pending,
    /// The torrent is there already.
    Duplicate,
    /// The log says why.
    Refused,
}

/// Magnet links, hashes, files and URLs that somebody wants to add.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Addition {
    pub sources: Vec<String>,
    pub options: AddOptions,
    /// Whether a graphical interface adds them without asking. `None` follows the settings.
    pub skips_dialog: Option<bool>,
}

/// A torrent that was read and can be added.
pub struct LoadedTorrent {
    pub params: AddParams,
    /// Keeps the torrent file, whatever the settings say about deleting it.
    pub keeps_file: bool,
    source: String,
    original: Original,
}

/// One that came neither from a file nor from a link.
impl From<AddParams> for LoadedTorrent {
    fn from(params: AddParams) -> Self {
        Self { params, keeps_file: false, source: String::new(), original: Original::Data }
    }
}

impl CoreHandle {
    /// What the settings allow a torrent file to hold.
    pub fn load_limits(&self) -> LoadLimits {
        self.settings.load_limits()
    }

    /// Adds a magnet link, a hash, a torrent file or a URL.
    pub async fn add_source(&self, source: &str, options: &AddOptions) -> AddOutcome {
        match Source::from(source) {
            Source::Url => {
                self.start_download(source, options);
                AddOutcome::Pending
            }
            _ => match self.load_source(source).await {
                Some(loaded) => self.add_loaded(loaded, options).await,
                None => AddOutcome::Refused,
            },
        }
    }

    /// Reads a source without adding it, and waits for a download. Logs a failure. Also returns `None` if a
    /// download of the same URL is under way.
    pub async fn load_source(&self, source: &str) -> Option<LoadedTorrent> {
        let (loaded, original) = match Source::from(source) {
            Source::Url if self.begin_download(source) => return self.load_download(source).await,
            Source::Url => return None,
            Source::Magnet(uri) => (read_magnet(&uri), Original::Magnet(uri)),
            Source::File(path) => {
                let limits = self.settings.load_limits();
                let file = path.clone();
                let read = spawn_blocking(move || read_torrent(&path, limits)).await;
                (read.unwrap_or_else(|error| Err(error.to_string())), Original::File(file))
            }
        };
        self.loaded(source, loaded, original).await
    }

    async fn loaded(
        &self,
        source: &str,
        result: Result<AddParams, String>,
        original: Original,
    ) -> Option<LoadedTorrent> {
        match result {
            Ok(params) => Some(LoadedTorrent { params, keeps_file: false, source: source.to_owned(), original }),
            Err(reason) => {
                self.refuse(source, &reason).await;
                None
            }
        }
    }

    async fn refuse(&self, source: &str, reason: &str) {
        let text = format!("Failed to add torrent. Source: \"{source}\". Reason: \"{reason}\"");
        self.log.add(LogKind::Warning, text);
        if !source.is_empty() {
            let event = Event::SourceRefused { source: source.to_owned(), reason: reason.to_owned() };
            // Without a session nobody listens.
            self.call(move |session| session.events.push(event)).await;
        }
    }

    /// As `add_source`, but waits for a download. The answer is `Pending` if one of the same URL is under way.
    pub async fn add_source_to_end(&self, source: &str, options: &AddOptions) -> AddOutcome {
        match Source::from(source) {
            Source::Url if self.begin_download(source) => self.download(source, options).await,
            Source::Url => AddOutcome::Pending,
            _ => self.add_source(source, options).await,
        }
    }

    fn under_way(&self) -> MutexGuard<'_, HashSet<String>> {
        self.downloading.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn start_download(&self, url: &str, options: &AddOptions) {
        if self.begin_download(url) {
            let (core, url, options) = (self.clone(), url.to_owned(), options.clone());
            tokio::spawn(async move { core.download(&url, &options).await });
        }
    }

    /// False if a download of this URL is under way.
    fn begin_download(&self, url: &str) -> bool {
        let is_new = self.under_way().insert(url.to_owned());
        if is_new {
            self.log.add(LogKind::Normal, format!("Downloading torrent... Source: \"{url}\""));
        }
        is_new
    }

    async fn download(&self, url: &str, options: &AddOptions) -> AddOutcome {
        match self.load_download(url).await {
            Some(loaded) => self.add_loaded(loaded, options).await,
            None => AddOutcome::Refused,
        }
    }

    /// Ported from `AddTorrentManager::addTorrent` and `onDownloadFinished`.
    async fn load_download(&self, url: &str) -> Option<LoadedTorrent> {
        let limits = self.settings.load_limits();
        let limit = u64::try_from(self.settings.torrent_size_limit()).unwrap_or(0);
        let answer = self.downloader.download(url, limit).await;
        self.under_way().remove(url);
        let original = match &answer {
            Ok(Downloaded::Magnet(uri)) => Original::Magnet(uri.clone()),
            _ => Original::Data,
        };
        self.loaded(url, read_download(answer, limits), original).await
    }

    /// For a torrent that the user does not want after all. Deletes its file if the settings say so.
    pub fn discard(&self, torrent: LoadedTorrent) {
        if let Original::File(file) = torrent.original
            && !torrent.keeps_file
            && self.settings.auto_delete() == AutoDelete::Always
        {
            // As in upstream, a file that cannot be deleted stays.
            let _ = fs::remove_file(file);
        }
    }

    pub async fn add_loaded(&self, torrent: LoadedTorrent, options: &AddOptions) -> AddOutcome {
        let LoadedTorrent { params, keeps_file, source, original } = torrent;
        let hashes = params.info().info_hashes;
        let mode = self.settings.auto_delete();
        let file = match &original {
            Original::File(file) if mode != AutoDelete::Never && !keeps_file => Some(file.clone()),
            _ => None,
        };
        // Before the command, so that the answer cannot be missed.
        let events = file.map(|file| (file, self.subscribe()));
        let (options, origin) = (options.clone(), source.clone());
        let add = move |session: &mut Session| {
            let origin = Some(origin.as_str()).filter(|origin| !origin.is_empty());
            session.add_torrent_from(params, &options, origin, original)
        };
        let reason = match self.call(add).await {
            Some(Ok(())) => {
                if let Some((file, events)) = events {
                    tokio::spawn(delete_when_added(file, hashes, events));
                }
                return AddOutcome::Added(TorrentId::new(&hashes));
            }
            Some(Err(AddError::Duplicate(_))) => {
                if let Some((file, _)) = events.filter(|_| mode == AutoDelete::Always) {
                    // As in upstream, a file that cannot be deleted stays.
                    let _ = fs::remove_file(file);
                }
                return AddOutcome::Duplicate;
            }
            Some(Err(error)) => error.to_string(),
            None => "the session has ended".to_owned(),
        };
        self.refuse(&source, &reason).await;
        AddOutcome::Refused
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
    use mr_net::{DownloadError, Downloaded};
    use mr_swarm::LIMITS;

    use super::{Source, is_supported_tracker, read_download};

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
    fn a_download_is_a_torrent_or_leads_to_a_magnet_link() {
        let hash = "0123456789abcdef0123456789abcdef01234567";
        let magnet = format!("magnet:?xt=urn:btih:{hash}&tr=http://a/&tr=ftp://b/");
        let params = read_download(Ok(Downloaded::Magnet(magnet)), LIMITS).unwrap();
        assert_eq!(params.info().info_hashes.v1[..3], [1, 0x23, 0x45]);
        assert_eq!(params.fields().trackers.len(), 1);
        assert!(read_download(Ok(Downloaded::Data(b"<html>".to_vec())), LIMITS).is_err());
        let failure = read_download(Err(DownloadError("no route".to_owned())), LIMITS);
        assert_eq!(failure.err().as_deref(), Some("no route"));
    }

    #[test]
    fn a_magnet_link_can_select_files() {
        let hash = "0123456789abcdef0123456789abcdef01234567";
        let priorities = |rest: &str| {
            let params = super::parse_magnet(&format!("magnet:?xt=urn:btih:{hash}{rest}")).unwrap();
            params.fields().file_priorities
        };
        assert_eq!(priorities("&so=0,2-3"), [4, 0, 4, 4]);
        assert!(priorities("").is_empty());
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
