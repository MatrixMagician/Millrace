//! `BT_backup`: one `.fastresume` and one `.torrent` file per torrent, and their queue order.
//! Ported from upstream's `bencoderesumedatastorage.cpp`.

use std::collections::{BTreeSet, HashMap};
use std::{fs, io};

use mr_config::{Profile, Utf8Path, Utf8PathBuf, clean_path, write_atomic};
use mr_engine::{LoadLimits, TorrentFlags};

use super::{ResumeError, decode_engine, encode_engine, has_stop_when_ready};
use crate::bencode::Dictionary;
use crate::{
    ContentLayout, Log, LogKind, OperatingMode, ShareLimitAction, ShareLimits, ShareLimitsMode, SslParameters,
    StopCondition, Tag, TorrentId, TorrentParams,
};

/// Every torrent, those in the queue first, and how many of them are in the queue.
pub(super) fn torrents(directory: &Utf8Path, log: &Log) -> io::Result<(Vec<TorrentId>, usize)> {
    let mut torrents: Vec<TorrentId> = Vec::new();
    for entry in fs::read_dir(directory)? {
        let name = entry?.file_name();
        let id = name.to_str().and_then(|name| name.strip_suffix(".fastresume")).map(str::parse::<TorrentId>);
        torrents.extend(id.and_then(Result::ok));
    }
    torrents.sort_unstable();
    let queue = match fs::read_to_string(directory.join("queue")) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(error) => {
            log.add(LogKind::Warning, format!("Couldn't load torrents queue: {error}"));
            String::new()
        }
    };
    let queued = sort_by_queue(&mut torrents, &queue);
    Ok((torrents, queued))
}

/// Puts the torrents of the queue first and returns how many they are. As in upstream, an empty line ends the queue,
/// and a damaged one is left out.
fn sort_by_queue(torrents: &mut [TorrentId], queue: &str) -> usize {
    let lines = queue.lines().map(str::trim).take_while(|line| !line.is_empty());
    let positions: HashMap<TorrentId, usize> = lines.filter_map(|line| line.parse().ok()).zip(0..).collect();
    torrents.sort_by_key(|id| positions.get(id).copied().unwrap_or(usize::MAX));
    torrents.iter().take_while(|id| positions.contains_key(id)).count()
}

pub(super) fn load(
    directory: &Utf8Path,
    id: TorrentId,
    profile: &Profile,
    limits: LoadLimits,
) -> Result<TorrentParams, ResumeError> {
    let data = fs::read(directory.join(format!("{id}.fastresume")))?;
    let metadata = match fs::read(directory.join(format!("{id}.torrent"))) {
        Ok(metadata) => Some(metadata),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    decode(&data, metadata.as_deref(), profile, limits)
}

pub(super) fn remove(directory: &Utf8Path, id: TorrentId, log: &Log) {
    for extension in ["fastresume", "torrent"] {
        let path = directory.join(format!("{id}.{extension}"));
        if let Err(error) = fs::remove_file(&path)
            && error.kind() != io::ErrorKind::NotFound
        {
            log.add(LogKind::Critical, format!("Couldn't remove '{path}'. Error: {error}"));
        }
    }
}

pub(super) fn store_queue(directory: &Utf8Path, queue: &[TorrentId], log: &Log) {
    let text: String = queue.iter().map(|id| format!("{id}\n")).collect();
    let path = directory.join("queue");
    if let Err(error) = write_atomic(&path, text.as_bytes()) {
        log.add(LogKind::Critical, format!("Couldn't save data to '{path}'. Error: {error}"));
    }
}

pub(super) fn store(directory: &Utf8Path, id: TorrentId, params: TorrentParams, profile: &Profile, log: &Log) -> bool {
    let path = directory.join(format!("{id}.fastresume"));
    let (data, metadata) = match encode(params, profile) {
        Ok(encoded) => encoded,
        Err(error) => {
            let text = format!("Couldn't save torrent resume data to '{path}'. Error: {error}.");
            log.add(LogKind::Critical, text);
            return false;
        }
    };
    if let Some(metadata) = metadata {
        let path = directory.join(format!("{id}.torrent"));
        if let Err(error) = write_atomic(&path, &metadata) {
            let text = format!("Couldn't save torrent metadata to '{path}'. Error: {error}.");
            log.add(LogKind::Critical, text);
            return false;
        }
    }
    if let Err(error) = write_atomic(&path, &data) {
        log.add(LogKind::Critical, format!("Couldn't save torrent resume data to '{path}'. Error: {error}."));
        return false;
    }
    true
}

/// Returns the resume data and, for a torrent with metadata, its `.torrent` file.
pub(super) fn encode(mut params: TorrentParams, profile: &Profile) -> Result<(Vec<u8>, Option<Vec<u8>>), ResumeError> {
    let (mut data, metadata) = encode_engine(&mut params, profile)?;
    let limits = &params.share_limits;
    data.set_integer("qBt-ratioLimit", (limits.ratio * 1000.0) as i64);
    data.set_integer("qBt-seedingTimeLimit", limits.seeding_minutes.into());
    data.set_integer("qBt-inactiveSeedingTimeLimit", limits.inactive_seeding_minutes.into());
    data.set_string("qBt-shareLimitsMode", limits.mode.as_str());
    data.set_string("qBt-shareLimitAction", limits.action.as_str());
    data.set_string("qBt-category", &params.category);
    data.set_strings("qBt-tags", params.tags.iter().map(Tag::as_str));
    data.set_string("qBt-name", &params.name);
    data.set_string("qBt-comment", &params.comment);
    data.set_integer("qBt-seedStatus", params.finished.into());
    data.set_string("qBt-contentLayout", params.content_layout.as_str());
    data.set_integer("qBt-firstLastPiecePriority", params.first_last_piece_priority.into());
    data.set_string("qBt-stopCondition", params.stop_condition.as_str());
    let ssl = &params.ssl;
    for (key, value) in [
        ("qBt-sslCertificate", &ssl.certificate),
        ("qBt-sslPrivateKey", &ssl.private_key),
        ("qBt-sslDhParams", &ssl.dh_params),
    ] {
        if !value.is_empty() {
            data.set_string(key, value);
        }
    }
    if !params.auto_tmm {
        data.set_string("qBt-savePath", profile.to_portable(&params.save_path).as_str());
        data.set_string("qBt-downloadPath", profile.to_portable(&params.download_path).as_str());
    }
    Ok((data.encode(), metadata))
}

fn decode(
    data: &[u8],
    metadata: Option<&[u8]>,
    profile: &Profile,
    limits: LoadLimits,
) -> Result<TorrentParams, ResumeError> {
    let resume = Dictionary::parse(data)?;
    let mut engine = decode_engine(data, metadata, profile, limits)?;
    let path = |key| profile.from_portable(&clean_path(&resume.text(key)));
    let flags = TorrentFlags::from_bits_retain(engine.fields().flags);
    let (paused, auto_managed) = (flags.contains(TorrentFlags::PAUSED), flags.contains(TorrentFlags::AUTO_MANAGED));
    let mut stop_condition = StopCondition::parse(&resume.text("qBt-stopCondition")).unwrap_or_default();
    if has_stop_when_ready(&mut engine) {
        stop_condition = StopCondition::FilesChecked;
    }

    let minutes = |key| resume.integer(key).and_then(|value| i32::try_from(value).ok()).unwrap_or(ShareLimits::INHERIT);
    // Older versions wrote the ratio as text.
    let ratio = match resume.string("qBt-ratioLimit") {
        Some(text) => std::str::from_utf8(text).ok().and_then(|text| text.parse().ok()).unwrap_or(0.0),
        None => resume.integer("qBt-ratioLimit").map_or(f64::from(ShareLimits::INHERIT), |value| value as f64 / 1000.0),
    };
    let content_layout = if resume.string("qBt-contentLayout").is_some() {
        ContentLayout::parse(&resume.text("qBt-contentLayout")).unwrap_or_default()
    } else if resume.integer("qBt-hasRootFolder").unwrap_or(0) != 0 {
        ContentLayout::Original
    } else {
        ContentLayout::NoSubfolder
    };
    let save_path = path("qBt-savePath");
    let auto_tmm = save_path.as_str().is_empty();
    Ok(TorrentParams {
        engine,
        name: resume.text("qBt-name"),
        category: resume.text("qBt-category"),
        tags: resume.strings("qBt-tags").iter().filter_map(|tag| Tag::new(tag)).collect::<BTreeSet<_>>(),
        download_path: if auto_tmm { Utf8PathBuf::new() } else { path("qBt-downloadPath") },
        save_path,
        comment: resume.text("qBt-comment"),
        content_layout,
        operating_mode: if paused || auto_managed { OperatingMode::AutoManaged } else { OperatingMode::Forced },
        auto_tmm,
        first_last_piece_priority: resume.integer("qBt-firstLastPiecePriority").unwrap_or(0) != 0,
        finished: resume.integer("qBt-seedStatus").unwrap_or(0) != 0,
        stopped: paused && !auto_managed,
        stop_condition,
        share_limits: ShareLimits {
            ratio,
            seeding_minutes: minutes("qBt-seedingTimeLimit"),
            inactive_seeding_minutes: minutes("qBt-inactiveSeedingTimeLimit"),
            mode: ShareLimitsMode::parse(&resume.text("qBt-shareLimitsMode")).unwrap_or_default(),
            action: ShareLimitAction::parse(&resume.text("qBt-shareLimitAction")).unwrap_or_default(),
        },
        ssl: SslParameters {
            certificate: resume.string("qBt-sslCertificate").unwrap_or_default().to_vec(),
            private_key: resume.string("qBt-sslPrivateKey").unwrap_or_default().to_vec(),
            dh_params: resume.string("qBt-sslDhParams").unwrap_or_default().to_vec(),
        },
    })
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::sort_by_queue;
    use crate::TorrentId;

    fn id(number: u32) -> TorrentId {
        format!("{number:040x}").parse().unwrap()
    }

    #[test]
    fn a_damaged_line_does_not_end_the_queue() {
        let mut torrents = [1, 2, 3, 4].map(id);
        let queue = format!("{}\nnonsense\n{}\n{}\n\n{}\n", id(3), id(9), id(2), id(1));
        assert_eq!(sort_by_queue(&mut torrents, &queue), 2);
        assert_eq!(torrents, [3, 2, 1, 4].map(id));
    }

    /// To look for each torrent in the whole list would take minutes.
    #[test]
    fn a_long_queue_is_sorted_quickly() {
        let mut torrents: Vec<_> = (0..100_000).map(id).collect();
        let queue: String = torrents.iter().rev().map(|id| format!("{id}\n")).collect();
        let start = Instant::now();
        assert_eq!(sort_by_queue(&mut torrents, &queue), 100_000);
        assert!(start.elapsed() < Duration::from_secs(10), "{:?}", start.elapsed());
        assert_eq!((torrents[0], torrents[99_999]), (id(99_999), id(0)));
    }
}
