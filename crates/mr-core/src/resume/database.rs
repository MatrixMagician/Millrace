//! `torrents.db`: one row per torrent. Ported from upstream's `dbresumedatastorage.cpp`, which can
//! read what this writes.

use std::fs::OpenOptions;
use std::io;
use std::os::unix::fs::OpenOptionsExt;

use mr_config::{Profile, Utf8Path, Utf8PathBuf};
use mr_engine::LoadLimits;
use rusqlite::types::{Value, ValueRef};
use rusqlite::{Connection, OptionalExtension, Row, params_from_iter};

use super::{ResumeError, decode_engine, encode_engine, has_stop_when_ready};
use crate::{
    ContentLayout, Log, LogKind, OperatingMode, ShareLimitAction, ShareLimits, ShareLimitsMode, SslParameters,
    StopCondition, Tag, TorrentId, TorrentParams,
};

const VERSION: i64 = 10;

/// Word for word upstream's, so that both programs see the same schema.
const CREATE: &str = "\
    CREATE TABLE `meta` (`id` INTEGER PRIMARY KEY,`name` TEXT NOT NULL UNIQUE,`value` BLOB);\
    INSERT INTO `meta` (`name`,`value`) VALUES ('version',10);\
    CREATE TABLE `torrents` (`id` INTEGER PRIMARY KEY,`torrent_id` BLOB NOT NULL UNIQUE,\
    `queue_position` INTEGER NOT NULL DEFAULT -1,`name` TEXT,`category` TEXT,`tags` TEXT,`comment` TEXT,\
    `target_save_path` TEXT,`download_path` TEXT,`content_layout` TEXT NOT NULL,`ratio_limit` INTEGER NOT NULL,\
    `seeding_time_limit` INTEGER NOT NULL,`inactive_seeding_time_limit` INTEGER NOT NULL,\
    `share_limits_mode` TEXT NOT NULL DEFAULT `Default`,`share_limit_action` TEXT NOT NULL DEFAULT `Default`,\
    `has_outer_pieces_priority` INTEGER NOT NULL,`has_seed_status` INTEGER NOT NULL,`operating_mode` TEXT NOT NULL,\
    `stopped` INTEGER NOT NULL,`stop_condition` TEXT NOT NULL DEFAULT `None`,`ssl_certificate` TEXT,\
    `ssl_private_key` TEXT,`ssl_dh_params` TEXT,`libtorrent_resume_data` BLOB NOT NULL,`metadata` BLOB);\
    CREATE INDEX `torrents_queue_position_INDEX` ON `torrents` (`queue_position`);";

/// Columns that older versions lack, with the last version that did.
const ADDED: [(i64, &str, &str); 9] = [
    (1, "download_path", "TEXT"),
    (2, "stop_condition", "TEXT NOT NULL DEFAULT `None`"),
    (4, "inactive_seeding_time_limit", "INTEGER NOT NULL DEFAULT -2"),
    (5, "ssl_certificate", "TEXT"),
    (5, "ssl_private_key", "TEXT"),
    (5, "ssl_dh_params", "TEXT"),
    (6, "share_limit_action", "TEXT NOT NULL DEFAULT `Default`"),
    (8, "comment", "TEXT"),
    (9, "share_limits_mode", "TEXT NOT NULL DEFAULT `Default`"),
];

fn has_column(connection: &Connection, column: &str) -> rusqlite::Result<bool> {
    connection.prepare("SELECT 1 FROM pragma_table_info('torrents') WHERE name = ?1")?.exists([column])
}

/// Opens a database that has torrents in it or could have. `None` if there is none, or only what is
/// left of a move to the database that did not finish.
pub(super) fn open(path: &Utf8Path) -> Result<Option<Connection>, ResumeError> {
    if !path.exists() {
        return Ok(None);
    }
    let mut connection = Connection::open(path)?;
    if !has_column(&connection, "torrent_id")? {
        return Ok(None);
    }
    upgrade(&mut connection)?;
    Ok(Some(connection))
}

/// Creates the tables inside a transaction that stays open, so that they appear together with the
/// torrents that are moved here.
pub(super) fn create(path: &Utf8Path, log: &Log) -> Result<Connection, ResumeError> {
    // It holds private keys and the passkeys of trackers. SQLite gives its other files the same mode.
    OpenOptions::new().append(true).create(true).mode(0o600).open(path)?;
    let connection = Connection::open(path)?;
    let mode = connection.query_row("PRAGMA journal_mode = WAL", [], |row| row.get::<_, String>(0));
    let failure = match mode {
        Ok(mode) if mode.eq_ignore_ascii_case("wal") => None,
        Ok(_) => Some("WAL mode is probably unsupported due to filesystem limitations.".to_owned()),
        Err(error) => Some(error.to_string()),
    };
    if let Some(error) = failure {
        let text = format!("Couldn't enable Write-Ahead Logging (WAL) journaling mode. Error: {error}.");
        log.add(LogKind::Warning, text);
    }
    connection.execute_batch("BEGIN IMMEDIATE")?;
    connection.execute_batch(CREATE)?;
    Ok(connection)
}

/// Ported from `DBResumeDataStorage::updateDB`.
fn upgrade(connection: &mut Connection) -> Result<(), ResumeError> {
    let version = if has_column(connection, "download_path")? {
        let query = "SELECT `value` FROM `meta` WHERE `name` = 'version'";
        let version = connection.query_row(query, [], |row| Ok(integer(row.get_ref(0)?))).optional()?;
        version.flatten().ok_or(ResumeError::Version)?
    } else {
        1
    };
    if version >= VERSION {
        return Ok(());
    }
    let transaction = connection.transaction()?;
    for (last_without, column, definition) in ADDED {
        if version <= last_without && !has_column(&transaction, column)? {
            transaction.execute_batch(&format!("ALTER TABLE `torrents` ADD `{column}` {definition}"))?;
        }
    }
    transaction
        .execute_batch("CREATE INDEX IF NOT EXISTS `torrents_queue_position_INDEX` ON `torrents` (`queue_position`)")?;
    if version == 7 {
        // That version gave the column a number as its default.
        transaction.execute_batch(
            "ALTER TABLE `torrents` ADD `share_limit_action_temp` TEXT NOT NULL DEFAULT `Default`;\
             UPDATE `torrents` SET `share_limit_action_temp` = `share_limit_action`;\
             ALTER TABLE `torrents` DROP `share_limit_action`;\
             ALTER TABLE `torrents` RENAME `share_limit_action_temp` TO `share_limit_action`;",
        )?;
    }
    transaction.execute("UPDATE `meta` SET `value` = ?1 WHERE `name` = 'version'", [VERSION])?;
    Ok(transaction.commit()?)
}

/// Every torrent, those in the queue first, and how many of them are in the queue.
pub(super) fn torrents(connection: &Connection) -> Result<(Vec<TorrentId>, usize), ResumeError> {
    let mut query = connection.prepare(
        "SELECT `torrent_id`, `queue_position` >= 0 FROM `torrents` ORDER BY `queue_position` < 0, `queue_position`",
    )?;
    let mut rows = query.query([])?;
    let (mut found, mut queued) = (Vec::new(), 0);
    while let Some(row) = rows.next()? {
        if let Ok(id) = text(row.get_ref(0)?).parse() {
            found.push(id);
            queued += usize::from(row.get::<_, bool>(1)?);
        }
    }
    Ok((found, queued))
}

fn bytes(value: ValueRef) -> Vec<u8> {
    match value {
        ValueRef::Text(bytes) | ValueRef::Blob(bytes) => bytes.to_vec(),
        _ => Vec::new(),
    }
}

fn text(value: ValueRef) -> String {
    String::from_utf8_lossy(&bytes(value)).into_owned()
}

fn integer(value: ValueRef) -> Option<i64> {
    match value {
        ValueRef::Integer(number) => Some(number),
        ValueRef::Text(_) | ValueRef::Blob(_) => text(value).parse().ok(),
        _ => None,
    }
}

pub(super) fn load(
    connection: &Connection,
    id: TorrentId,
    profile: &Profile,
    limits: LoadLimits,
) -> Result<TorrentParams, ResumeError> {
    let mut query = connection.prepare_cached("SELECT * FROM `torrents` WHERE `torrent_id` = ?1")?;
    let mut rows = query.query([id.to_string()])?;
    decode(rows.next()?.ok_or(ResumeError::NotFound)?, profile, limits)
}

/// Ported from `DBResumeDataStorage::parseQueryResultRow`.
fn decode(row: &Row, profile: &Profile, limits: LoadLimits) -> Result<TorrentParams, ResumeError> {
    let bytes = |column| Ok::<_, ResumeError>(bytes(row.get_ref(column)?));
    let text = |column| Ok::<_, ResumeError>(text(row.get_ref(column)?));
    let number = |column| Ok::<_, ResumeError>(integer(row.get_ref(column)?).unwrap_or(0));
    let minutes = |column| Ok::<_, ResumeError>(i32::try_from(number(column)?).unwrap_or(ShareLimits::INHERIT));
    let path = |column| Ok::<_, ResumeError>(profile.from_portable(&mr_config::clean_path(&text(column)?)));

    let metadata = Some(bytes("metadata")?).filter(|metadata| !metadata.is_empty());
    let mut engine = decode_engine(&bytes("libtorrent_resume_data")?, metadata.as_deref(), profile, limits)?;
    let stop_when_ready = has_stop_when_ready(&mut engine);
    let stop_condition = StopCondition::parse(&text("stop_condition")?).unwrap_or_default();
    let save_path = path("target_save_path")?;
    let auto_tmm = save_path.as_str().is_empty();
    Ok(TorrentParams {
        engine,
        name: text("name")?,
        category: text("category")?,
        tags: text("tags")?.split(',').filter_map(Tag::new).collect(),
        download_path: if auto_tmm { Utf8PathBuf::new() } else { path("download_path")? },
        save_path,
        comment: text("comment")?,
        content_layout: ContentLayout::parse(&text("content_layout")?).unwrap_or_default(),
        operating_mode: if text("operating_mode")? == "Forced" {
            OperatingMode::Forced
        } else {
            OperatingMode::AutoManaged
        },
        auto_tmm,
        first_last_piece_priority: number("has_outer_pieces_priority")? != 0,
        finished: number("has_seed_status")? != 0,
        stopped: number("stopped")? != 0,
        stop_condition: if stop_when_ready { StopCondition::FilesChecked } else { stop_condition },
        share_limits: ShareLimits {
            ratio: number("ratio_limit")? as f64 / 1000.0,
            seeding_minutes: minutes("seeding_time_limit")?,
            inactive_seeding_minutes: minutes("inactive_seeding_time_limit")?,
            mode: ShareLimitsMode::parse(&text("share_limits_mode")?).unwrap_or_default(),
            action: ShareLimitAction::parse(&text("share_limit_action")?).unwrap_or_default(),
        },
        ssl: SslParameters {
            certificate: bytes("ssl_certificate")?,
            private_key: bytes("ssl_private_key")?,
            dh_params: bytes("ssl_dh_params")?,
        },
    })
}

/// Ported from `StoreJob::perform`.
pub(super) fn store(
    connection: &Connection,
    id: TorrentId,
    mut params: TorrentParams,
    profile: &Profile,
) -> Result<(), ResumeError> {
    let (data, metadata) = encode_engine(&mut params, profile)?;
    let limits = &params.share_limits;
    let tags = params.tags.iter().map(Tag::as_str).collect::<Vec<_>>().join(",");
    let pem = |text: &[u8]| Some(String::from_utf8_lossy(text).into_owned()).filter(|text| !text.is_empty());
    let portable = |path: &Utf8Path| (!params.auto_tmm).then(|| profile.to_portable(path).into_string());
    let mode = match params.operating_mode {
        OperatingMode::AutoManaged => "AutoManaged",
        OperatingMode::Forced => "Forced",
    };
    let mut columns: Vec<(&str, Value)> = vec![
        ("torrent_id", id.to_string().into()),
        ("name", params.name.clone().into()),
        ("category", params.category.clone().into()),
        ("tags", Some(tags).filter(|tags| !tags.is_empty()).into()),
        ("comment", params.comment.clone().into()),
        ("target_save_path", portable(&params.save_path).into()),
        ("download_path", portable(&params.download_path).into()),
        ("content_layout", params.content_layout.as_str().to_owned().into()),
        ("ratio_limit", ((limits.ratio * 1000.0) as i32).into()),
        ("seeding_time_limit", limits.seeding_minutes.into()),
        ("inactive_seeding_time_limit", limits.inactive_seeding_minutes.into()),
        ("share_limits_mode", limits.mode.as_str().to_owned().into()),
        ("share_limit_action", limits.action.as_str().to_owned().into()),
        ("has_outer_pieces_priority", params.first_last_piece_priority.into()),
        ("has_seed_status", params.finished.into()),
        ("operating_mode", mode.to_owned().into()),
        ("stopped", params.stopped.into()),
        ("stop_condition", params.stop_condition.as_str().to_owned().into()),
        ("ssl_certificate", pem(&params.ssl.certificate).into()),
        ("ssl_private_key", pem(&params.ssl.private_key).into()),
        ("ssl_dh_params", pem(&params.ssl.dh_params).into()),
        ("libtorrent_resume_data", data.encode().into()),
    ];
    // Without metadata, what the row has stays.
    columns.extend(metadata.map(|metadata| ("metadata", metadata.into())));
    let names = columns.iter().map(|(name, _)| format!("`{name}`")).collect::<Vec<_>>().join(",");
    let places = (1..=columns.len()).map(|place| format!("?{place}")).collect::<Vec<_>>().join(",");
    let statement = format!(
        "INSERT INTO `torrents` ({names}) VALUES ({places}) \
         ON CONFLICT (`torrent_id`) DO UPDATE SET ({names}) = ({places})"
    );
    let values = columns.into_iter().map(|(_, value)| value);
    connection.prepare_cached(&statement)?.execute(params_from_iter(values))?;
    Ok(())
}

pub(super) fn remove(connection: &Connection, id: TorrentId) -> rusqlite::Result<()> {
    connection.prepare_cached("DELETE FROM `torrents` WHERE `torrent_id` = ?1")?.execute([id.to_string()])?;
    Ok(())
}

/// As in upstream, torrents that are not in `queue` keep the position they had.
pub(super) fn store_queue(connection: &Connection, queue: &[TorrentId]) -> rusqlite::Result<()> {
    let mut update =
        connection.prepare_cached("UPDATE `torrents` SET `queue_position` = ?1 WHERE `torrent_id` = ?2")?;
    for (position, id) in (0_i64..).zip(queue) {
        update.execute((position, id.to_string()))?;
    }
    Ok(())
}

/// Takes the database away once its torrents are in files. `keep` leaves a copy behind.
pub(super) fn retire(path: &Utf8Path, keep: bool) -> io::Result<()> {
    if keep { std::fs::rename(path, path.with_extension("db.bak")) } else { std::fs::remove_file(path) }
}
