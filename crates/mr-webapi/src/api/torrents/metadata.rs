//! Torrents that a client looks at before it adds them.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, MutexGuard, PoisonError};

use mr_config::Utf8PathBuf;
use mr_core::{LogKind, SessionView, TorrentId, TorrentView, parse_magnet};
use mr_engine::{AddParams, InfoHashes, Metadata, TorrentInfo, TrackerSpec};
use mr_net::{Downloaded, Downloader};
use serde_json::{Map, Value, json};
use tokio::sync::oneshot;
use tokio::sync::oneshot::error::TryRecvError;
use tokio::task::spawn_blocking;

use super::query::{shown_url, torrent_file};
use super::{ApiError, bad_params, conflict, not_found};
use crate::WebConfig;
use crate::api::torrentcreator::read as read_file;
use crate::api::{Answer, Context, Request, Result, SessionState, serialize};

/// Torrents that this web session has looked at before adding them.
#[derive(Default)]
pub struct MetadataCache {
    /// The info-hashes behind a URL.
    sources: HashMap<String, InfoHashes>,
    torrents: HashMap<TorrentId, Cached>,
    /// Downloads of URLs that run.
    downloads: HashMap<String, oneshot::Receiver<Fetched>>,
    /// URLs without a torrent behind them.
    invalid: HashSet<String>,
}

struct Cached {
    params: AddParams,
    /// Brings the metadata of a magnet link.
    metadata: Option<oneshot::Receiver<TorrentInfo>>,
}

impl From<AddParams> for Cached {
    fn from(params: AddParams) -> Self {
        Self { params, metadata: None }
    }
}

/// What came from a URL.
enum Fetched {
    Torrent(Box<Cached>),
    /// A magnet link to a torrent that the session knows already.
    Known(InfoHashes),
    /// Something else.
    Invalid,
    /// Nothing, so that the next request tries again.
    Failed,
}

impl MetadataCache {
    /// Takes in what has arrived since the last request.
    pub fn lock(session: &SessionState) -> MutexGuard<'_, Self> {
        // Every change is complete before anything can panic.
        let mut cache = session.torrents.lock().unwrap_or_else(PoisonError::into_inner);
        cache.collect();
        cache
    }

    fn collect(&mut self) {
        let mut finished = Vec::new();
        self.downloads.retain(|source, download| match download.try_recv() {
            Ok(fetched) => {
                finished.push((source.clone(), fetched));
                false
            }
            Err(error) => error == TryRecvError::Empty,
        });
        for (source, fetched) in finished {
            self.finish_download(source, fetched);
        }
        for torrent in self.torrents.values_mut() {
            let Some(metadata) = &mut torrent.metadata else { continue };
            match metadata.try_recv() {
                Ok(metadata) => {
                    torrent.params.set_metadata(&metadata);
                    torrent.metadata = None;
                }
                Err(TryRecvError::Closed) => torrent.metadata = None,
                Err(TryRecvError::Empty) => {}
            }
        }
    }

    fn finish_download(&mut self, source: String, fetched: Fetched) {
        match fetched {
            Fetched::Torrent(torrent) => {
                let hashes = torrent.params.info().info_hashes;
                self.invalid.remove(&source);
                self.sources.insert(source, hashes);
                self.torrents.insert(TorrentId::new(&hashes), *torrent);
            }
            Fetched::Known(hashes) => {
                self.sources.insert(source, hashes);
            }
            Fetched::Invalid => {
                self.sources.remove(&source);
                self.invalid.insert(source);
            }
            Fetched::Failed => {
                self.sources.remove(&source);
            }
        }
    }

    /// The info-hashes behind a URL, a magnet link or an info-hash.
    pub fn hashes(&self, source: &str) -> Option<InfoHashes> {
        let known = self.sources.get(source).copied();
        known.or_else(|| parse_magnet(source).ok().map(|params| params.info().info_hashes))
    }

    /// The torrent, if its metadata is there.
    pub fn complete(&self, id: TorrentId) -> Option<AddParams> {
        self.torrents.get(&id).map(|torrent| &torrent.params).filter(|params| params.info().has_metadata).cloned()
    }

    /// Whether the metadata is on its way. The session forgets a download once it has answered, so asking
    /// it now could start another one, in place of the answer that has just arrived.
    fn is_waiting_for(&self, id: TorrentId) -> bool {
        self.torrents.get(&id).is_some_and(|torrent| torrent.metadata.is_some())
    }

    /// A magnet link whose metadata the test sends itself.
    #[cfg(test)]
    pub fn expect(&mut self, magnet: &str) -> oneshot::Sender<TorrentInfo> {
        let (sender, metadata) = oneshot::channel();
        let params = parse_magnet(magnet).expect("a magnet link");
        let id = TorrentId::new(&params.info().info_hashes);
        self.torrents.insert(id, Cached { params, metadata: Some(metadata) });
        sender
    }

    pub fn forget(&mut self, source: &str, id: Option<TorrentId>) {
        self.sources.remove(source);
        id.and_then(|id| self.torrents.remove(&id));
    }
}

pub async fn fetch(context: &Context, session: &SessionState, request: &Request) -> Result {
    let source = required_source(request)?;
    let downloader = request.text("downloader");
    if !downloader.is_empty() && !is_plugin(context, downloader).await {
        return Err(bad_params("downloader must be a valid search plugin"));
    }
    let parsed = parse_magnet(source).ok();
    let (hashes, cached, is_waiting) = {
        let cache = MetadataCache::lock(session);
        let known = || cache.sources.get(source).copied();
        let hashes = parsed.as_ref().map(|params| params.info().info_hashes).or_else(known);
        let id = hashes.as_ref().map(TorrentId::new);
        (hashes, id.and_then(|id| cache.complete(id)), id.is_some_and(|id| cache.is_waiting_for(id)))
    };
    if let Some(hashes) = hashes {
        let view = context.config.core.view();
        let description = cached.as_ref().and_then(Description::from_params);
        let description = description.or_else(|| find_torrent(&view, &hashes).and_then(Description::from_view));
        if let Some(description) = description {
            return Ok(description.to_json(context).await?.into());
        }
        if let Some(params) = parsed.filter(|_| !is_waiting) {
            request_metadata(context, session, params).await?;
        }
        return Ok(accepted(Value::Object(describe_hashes(&hashes))));
    }
    if !Downloader::supports(source) {
        return Err(ApiError::BadParams(format!("Unable to parse '{source}'")));
    }
    let mut cache = MetadataCache::lock(session);
    if cache.invalid.contains(source) {
        return Err(ApiError::BadData(format!("'{source}' is not a valid torrent file.")));
    }
    if !cache.downloads.contains_key(source) {
        let (sender, receiver) = oneshot::channel();
        let (config, url) = (Arc::clone(&context.config), source.to_owned());
        let plugin = downloader.to_owned();
        // The web session may be gone when the download ends.
        tokio::spawn(async move {
            let fetched = if plugin.is_empty() {
                download(&config, &url).await
            } else {
                download_through_plugin(&config, &plugin, &url).await
            };
            drop(sender.send(fetched));
        });
        cache.downloads.insert(source.to_owned(), receiver);
    }
    Ok(accepted(json!({})))
}

fn required_source(request: &Request) -> Result<&str> {
    request.require(&["source"])?;
    match request.text("source").trim() {
        "" => Err(bad_params("Must specify URI or hash")),
        source => Ok(source),
    }
}

/// 202, because the client has to ask again.
fn accepted(value: Value) -> Answer {
    Answer { is_accepted: true, ..value.into() }
}

/// Does nothing if the session has, adds or fetches the torrent already.
async fn request_metadata(context: &Context, session: &SessionState, params: AddParams) -> Result<()> {
    let wanted = params.clone();
    if let Some(metadata) = context.call(move |session| session.download_metadata(wanted)).await? {
        let id = TorrentId::new(&params.info().info_hashes);
        let torrent = Cached { params, metadata: Some(metadata) };
        MetadataCache::lock(session).torrents.insert(id, torrent);
    }
    Ok(())
}

pub async fn is_plugin(context: &Context, name: &str) -> bool {
    context.config.search.plugins().all().await.iter().any(|plugin| plugin.name == name)
}

async fn download(config: &WebConfig, url: &str) -> Fetched {
    let limits = config.core.load_limits();
    let warn = |text| config.log.add(LogKind::Warning, text);
    match config.downloader.download(url, u64::try_from(limits.max_buffer_size).unwrap_or(0)).await {
        Ok(Downloaded::Data(data)) => read_torrent(config, url, &data),
        Ok(Downloaded::Magnet(uri)) => match parse_magnet(&uri) {
            Ok(params) => follow_magnet(config, params).await,
            Err(error) => {
                warn(format!("Parse magnet URI failed. URI: \"{uri}\". Error: \"{error}\"."));
                Fetched::Failed
            }
        },
        Err(_) => Fetched::Failed,
    }
}

fn read_torrent(config: &WebConfig, url: &str, data: &[u8]) -> Fetched {
    match AddParams::from_torrent(data, config.core.load_limits()) {
        Ok(params) => Fetched::Torrent(Box::new(params.into())),
        Err(error) => {
            let text = format!("Parse torrent failed. URL: \"{url}\". Error: \"{error}\".");
            config.log.add(LogKind::Warning, text);
            Fetched::Invalid
        }
    }
}

async fn follow_magnet(config: &WebConfig, params: AddParams) -> Fetched {
    let wanted = params.clone();
    match config.core.call(move |session| session.download_metadata(wanted)).await.flatten() {
        Some(metadata) => Fetched::Torrent(Box::new(Cached { params, metadata: Some(metadata) })),
        None => Fetched::Known(params.info().info_hashes),
    }
}

/// The plugin answers with a magnet link or the path of a file.
async fn download_through_plugin(config: &WebConfig, plugin: &str, url: &str) -> Fetched {
    let answer = config.search.plugins().download(plugin, url).await;
    if let Ok(params) = parse_magnet(&answer) {
        return follow_magnet(config, params).await;
    }
    let limit = i64::from(config.core.load_limits().max_buffer_size);
    let path = Utf8PathBuf::from(&answer);
    let read = spawn_blocking(move || read_file(&path, limit)).await;
    match read.unwrap_or_else(|error| Err(error.to_string())) {
        Ok(data) => read_torrent(config, url, &data),
        Err(error) => {
            let text = format!("Reading downloaded torrent data failed. Data: \"{answer}\". Error: \"{error}\".");
            config.log.add(LogKind::Warning, text);
            Fetched::Failed
        }
    }
}

pub async fn parse(context: &Context, session: &SessionState, request: &Request) -> Result {
    if request.files.is_empty() {
        return Err(bad_params("Must specify torrent file(s)"));
    }
    let limits = context.config.core.load_limits();
    let mut torrents = Vec::new();
    for (name, data) in &request.files {
        let invalid = || ApiError::BadData(format!("'{name}' is not a valid torrent file."));
        let params = AddParams::from_torrent(data, limits).map_err(|_| invalid())?;
        let description = Description::from_params(&params).ok_or_else(invalid)?;
        MetadataCache::lock(session).torrents.insert(TorrentId::new(&params.info().info_hashes), params.into());
        torrents.push(description.to_json(context).await?);
    }
    Ok(Value::Array(torrents).into())
}

pub fn save(session: &SessionState, request: &Request) -> Result {
    let source = required_source(request)?;
    let cache = MetadataCache::lock(session);
    let id = TorrentId::new(&cache.hashes(source).ok_or_else(not_found)?);
    let params = cache.complete(id).ok_or_else(|| conflict("Metadata is not yet available"))?;
    let failed = |error| ApiError::Conflict(format!("Unable to export torrent metadata. Error: {error}"));
    Ok(torrent_file(params.to_torrent_file().map_err(failed)?, &id.to_string()))
}

/// Ported from `SessionImpl::findTorrent`. A hybrid torrent is known by its v1 hash too.
fn find_torrent<'a>(view: &'a SessionView, hashes: &InfoHashes) -> Option<&'a Arc<TorrentView>> {
    let by_id = |id: TorrentId| view.torrents.get(&id);
    by_id(TorrentId::new(hashes)).or_else(|| {
        if !hashes.has_v1 {
            return None;
        }
        let same = |torrent: &&Arc<TorrentView>| torrent.hashes.has_v1 && torrent.hashes.v1 == hashes.v1;
        by_id(TorrentId::from_v1(hashes.v1)).or_else(|| view.torrents.values().find(same))
    })
}

fn describe_hashes(hashes: &InfoHashes) -> Map<String, Value> {
    let hex = |is_there: bool, hash: &[u8]| if is_there { serialize::hex(hash) } else { String::new() };
    let fields = [
        ("infohash_v1", hex(hashes.has_v1, &hashes.v1)),
        ("infohash_v2", hex(hashes.has_v2, &hashes.v2)),
        ("hash", TorrentId::new(hashes).to_string()),
    ];
    fields.into_iter().map(|(key, value)| (key.to_owned(), value.into())).collect()
}

/// A torrent file as its author made it, with trackers and web seeds as they are now.
struct Description {
    metadata: Metadata,
    trackers: Vec<TrackerSpec>,
    web_seeds: Vec<String>,
    creator: String,
    creation_date: i64,
    comment: String,
}

impl Description {
    /// `None` without metadata.
    fn from_params(params: &AddParams) -> Option<Self> {
        let (fields, info) = (params.fields(), params.info());
        Some(Self {
            metadata: params.metadata()?.describe().ok()?,
            trackers: fields.trackers,
            web_seeds: fields.url_seeds,
            creator: info.created_by,
            creation_date: info.creation_date,
            comment: info.comment,
        })
    }

    fn from_view(torrent: &Arc<TorrentView>) -> Option<Self> {
        let tracker = |tracker: &mr_core::TrackerStatus| TrackerSpec { url: tracker.url.clone(), tier: tracker.tier };
        Some(Self {
            metadata: Metadata::clone(torrent.metadata.as_ref()?),
            trackers: torrent.trackers.iter().map(tracker).collect(),
            web_seeds: torrent.url_seeds.to_vec(),
            creator: torrent.creator.clone(),
            creation_date: torrent.creation_date,
            comment: torrent.comment.clone(),
        })
    }

    async fn to_json(&self, context: &Context) -> Result<Value> {
        let files = self.metadata.files.iter().filter(|file| !file.is_pad);
        let paths: Vec<Utf8PathBuf> = files.map(|file| file.path.as_str().into()).collect();
        let priorities = context.call(move |session| session.priorities_by_name(&paths)).await?;
        Ok(self.show(&priorities))
    }

    /// `priorities` is empty unless the settings exclude names.
    fn show(&self, priorities: &[u8]) -> Value {
        let metadata = &self.metadata;
        let files = metadata.files.iter().filter(|file| !file.is_pad);
        let size: i64 = files.clone().map(|file| file.size).sum();
        let files = files.enumerate().map(|(index, file)| {
            let mut fields = json!({"path": file.path, "length": file.size});
            if let Some(priority) = priorities.get(index) {
                fields["priority"] = (*priority).into();
            }
            fields
        });
        let mut fields = describe_hashes(&metadata.info_hashes);
        let info = json!({
            "files": files.collect::<Value>(),
            "length": size,
            "name": metadata.name,
            "piece_length": metadata.piece_length,
            "pieces_num": metadata.num_pieces,
            "private": metadata.is_private,
        });
        let trackers = self.trackers.iter().map(|tracker| json!({"url": tracker.url, "tier": tracker.tier}));
        let more: [(&str, Value); 6] = [
            ("info", info),
            ("trackers", trackers.collect()),
            ("webseeds", self.web_seeds.iter().map(|url| shown_url(url)).collect()),
            ("created_by", self.creator.as_str().into()),
            ("creation_date", if self.creation_date > 0 { self.creation_date } else { -1 }.into()),
            ("comment", self.comment.as_str().into()),
        ];
        fields.extend(more.map(|(key, value)| (key.to_owned(), value)));
        Value::Object(fields)
    }
}

#[cfg(test)]
mod tests {
    use mr_core::{SessionView, TorrentId};
    use mr_engine::{AddParams, LoadLimits};
    use serde_json::{Value, json};
    use tokio::sync::oneshot;

    use super::{Cached, Description, Fetched, MetadataCache, find_torrent, save};
    use crate::api::torrents::testing::{fixture, request, torrent};
    use crate::api::{ApiError, Body, SessionState};

    const V1: &str = "a3a37146818f6afd3a3f08c1294a69cee39c1413";
    const V2: &str = "333ce06f2de6fc0afdb31c8b6544b1b7beda45a69f34866328e6558fcf2929ea";
    const LIMITS: LoadLimits =
        LoadLimits { max_buffer_size: 1 << 20, max_pieces: 1 << 16, max_decode_depth: 100, max_decode_tokens: 1 << 20 };

    fn params(name: &str) -> AddParams {
        AddParams::from_torrent(&fixture(name), LIMITS).unwrap()
    }

    /// Upstream's answers to `torrents/parseMetadata`.
    #[test]
    fn descriptions() {
        let hybrid = Description::from_params(&params("hybrid-multi-padded")).unwrap();
        let expected = json!({
            "comment": "hybrid-multi-padded", "created_by": "mr-swarm", "hash": &V2[..40],
            "info": {
                "files": [
                    {"length": 700001, "path": "multi/a.bin"},
                    {"length": 0, "path": "multi/empty"},
                    {"length": 1, "path": "multi/one"},
                    {"length": 300000, "path": "multi/sub/é中.bin"},
                    {"length": 40000, "path": "multi/z.bin"},
                ],
                "length": 1040002, "name": "multi", "piece_length": 65536, "pieces_num": 18, "private": false,
            },
            "infohash_v1": V1, "infohash_v2": V2,
            "trackers": [{"tier": 0, "url": "http://127.0.0.1:9/announce"}], "webseeds": [],
        });
        let mut shown = hybrid.show(&[]);
        // The date is that of the fixture.
        assert!(shown.as_object_mut().unwrap().remove("creation_date").unwrap().as_i64() > Some(1_700_000_000));
        assert_eq!(shown, expected);
        let with_priorities = hybrid.show(&[0, 1, 1, 1, 1]);
        assert_eq!(with_priorities["info"]["files"][0]["priority"], json!(0));

        let seeded = Description::from_params(&params("web-seed")).unwrap().show(&[]);
        assert_eq!((&seeded["webseeds"], &seeded["infohash_v2"]), (&json!(["http://127.0.0.1:9/"]), &json!("")));
        let link = AddParams::from_magnet(&format!("magnet:?xt=urn:btih:{V1}")).unwrap();
        assert!(Description::from_params(&link).is_none());
    }

    fn saved(session: &SessionState, source: &str) -> Result<(Vec<u8>, String), ApiError> {
        match save(session, &request(&[("source", source)]))?.body {
            Body::Data { bytes, file_name, .. } => Ok((bytes, file_name)),
            body => panic!("{body:?}"),
        }
    }

    #[test]
    fn a_downloaded_torrent_can_be_saved() {
        const URL: &str = "http://x/a.torrent";
        let session = SessionState::default();
        assert_eq!(saved(&session, " "), Err(ApiError::BadParams("Must specify URI or hash".to_owned())));
        assert_eq!(saved(&session, URL), Err(ApiError::NotFound(String::new())));
        assert_eq!(saved(&session, V2), Err(ApiError::Conflict("Metadata is not yet available".to_owned())));

        let (sender, receiver) = oneshot::channel();
        MetadataCache::lock(&session).downloads.insert(URL.to_owned(), receiver);
        assert_eq!(saved(&session, URL), Err(ApiError::NotFound(String::new())));
        assert!(sender.send(Fetched::Torrent(Box::new(params("hybrid-multi-padded").into()))).is_ok());
        let file = (fixture("hybrid-multi-padded"), format!("{}.torrent", &V2[..40]));
        assert_eq!(saved(&session, URL), Ok(file.clone()));
        assert_eq!(saved(&session, &V2.to_uppercase()), Ok(file));

        let id = V2[..40].parse().ok();
        MetadataCache::lock(&session).forget(URL, id);
        assert_eq!(saved(&session, URL), Err(ApiError::NotFound(String::new())));
        assert_eq!(saved(&session, V2), Err(ApiError::Conflict("Metadata is not yet available".to_owned())));
    }

    #[test]
    fn metadata_completes_a_magnet_link() {
        let session = SessionState::default();
        // The link names only the v1 hash. The torrent turns out to be a hybrid.
        let link = AddParams::from_magnet(&format!("magnet:?xt=urn:btih:{V1}")).unwrap();
        let (sender, receiver) = oneshot::channel();
        let id: TorrentId = V1.parse().unwrap();
        let torrent = Cached { params: link, metadata: Some(receiver) };
        MetadataCache::lock(&session).torrents.insert(id, torrent);
        assert_eq!(saved(&session, V1), Err(ApiError::Conflict("Metadata is not yet available".to_owned())));
        assert!(sender.send(params("hybrid-multi-padded").metadata().unwrap()).is_ok());
        let complete = MetadataCache::lock(&session).complete(id).unwrap();
        let shown: Value = Description::from_params(&complete).unwrap().show(&[]);
        assert_eq!((&shown["hash"], &shown["infohash_v1"]), (&json!(&V2[..40]), &json!(V1)));
    }

    #[test]
    fn hybrid_torrents_are_found_by_either_hash() {
        let mut hybrid = torrent("a");
        (hybrid.hashes.has_v2, hybrid.hashes.v2) = (true, [7; 32]);
        hybrid.id = TorrentId::new(&hybrid.hashes);
        let mut view = SessionView::default();
        view.torrents.insert(hybrid.id, hybrid.clone().into());
        let find = |hashes| find_torrent(&view, &hashes).map(|torrent| torrent.id);
        let mut only_v1 = hybrid.hashes;
        only_v1.has_v2 = false;
        let mut only_v2 = hybrid.hashes;
        only_v2.has_v1 = false;
        assert_eq!([find(only_v1), find(only_v2), find(hybrid.hashes)], [Some(hybrid.id); 3]);
        only_v1.v1 = [9; 20];
        assert_eq!(find(only_v1), None);
    }
}
