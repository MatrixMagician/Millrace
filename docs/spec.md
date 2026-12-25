# Millrace: qBittorrent rewritten in Rust for Linux

Status: draft 1, 2026-12-23.
Working title: Millrace. Binaries: `millrace` (GUI) and `millrace-nox` (headless). The name was checked against other BitTorrent clients only.

## 1. Purpose

Millrace reimplements qBittorrent 5.3.1 in Rust with the same features, for Linux only.

qBittorrent is an application layered on libtorrent-rasterbar, which implements the BitTorrent protocol. Millrace keeps libtorrent as the protocol engine, reached through a C++ bridge, and rewrites everything qBittorrent implements above it: session management, resume-data storage, the Web API and its HTTP server, RSS, search, Lua plugins, the desktop GUI and desktop integration.

## 2. Baseline and definition of parity

| Item | Value |
|---|---|
| Upstream repository | `github.com/qbittorrent/qBittorrent` |
| Tag | `release-5.3.1` (2026-11-24) |
| Commit | `f3cfbccd42dc07e7aa174b525f6d6dfd2d0595a0` |
| Web API version | 2.16.2 (`API_VERSION` in `src/webui/webapplication.h`) |
| Upstream size | about 133,000 lines of C++ under `src/`, 528 files under `src/webui/www` |
| Upstream dependencies | Qt 6.6+, Boost 1.76+, libtorrent-rasterbar 1.2.19+ or 2.0.10+, OpenSSL 3.0.2+, zlib, Python 3.13+ at run time for search |

Paths of the form `src/...` in this document refer to the upstream tree at that commit.

When sources disagree, the order of authority is: sections 3 and 4 of this document, then the observed behaviour of a running upstream 5.3.1 Linux build with libtorrent 2.0.x, then upstream source at the tag, then the upstream wiki.

"Same features" is split into classes, each with its own verification method.

| Class | Covers | Verified by |
|---|---|---|
| Wire parity | Web API requests and responses, HTTP headers and status codes, command line, environment variables, on-disk profile formats | Differential tests against upstream `qbittorrent-nox` (section 10) |
| Behaviour parity | Torrent state transitions, file layout on disk, queueing, share-limit actions, RSS rule matching, scheduler, watched folders | Scenario tests against a local swarm, same scenarios run on upstream |
| UI parity | Every upstream window, dialog, tab, column, menu action and option exists with the same translated label and the same effect | Checklist generated from upstream `.ui` files and model enums (section 7.9) |

Pixel fidelity with the Qt GUI is not required. Layout follows upstream.

## 3. Decisions

| ID | Decision | Reason |
|---|---|---|
| D1 | The protocol engine is libtorrent-rasterbar, called through a `cxx` bridge in one crate. | Upstream's advanced options, statistics, resume data and torrent state machine are libtorrent's own. No Rust engine matches that surface (BitTorrent v2 and hybrid torrents, uTP, I2P, SSL torrents, WebTorrent, the full `settings_pack`). Existing Rust bindings (`libtorrent-sys`, `lt-rs`) cover a small fraction of the API, so the bridge is written for this project. |
| D2 | Supported libtorrent versions are 2.0.10+ and 2.1.x. | Upstream ships separate 1.2 and 2.0 builds. One engine line halves the bridge and the test matrix. |
| D3 | The GUI uses GTK 4 through `gtk4-rs` 0.11, without libadwaita widgets. | CXX-Qt does not bind Qt Widgets and its maintainers do not plan to. GTK 4 has the most complete Rust bindings on Linux and its `ColumnView` virtualises large tables. Plain GTK keeps upstream's menu bar, toolbar, sidebar and tabbed layout. |
| D4 | The WebUI front end (`src/webui/www`) is vendored unmodified. Only the server side is rewritten. | The front end is HTML and JavaScript. Serving upstream's files against a byte-compatible API gives WebUI parity at no porting cost. |
| D5 | Search plugins stay Python. `src/searchengine/nova3` is vendored unmodified and run as subprocesses. | Third-party search plugins target this interface. |
| D6 | Lua plugins run on `mlua` with vendored Lua 5.5, the version upstream bundles. The Lua-visible API is identical. | Upstream plugins must load unmodified. |
| D7 | The profile uses upstream's file names, formats and keys, in Millrace's own directories. An import command copies an existing qBittorrent profile. | Lets the roughly 240 preference keys and the resume formats be specified by reference to upstream, and gives users migration. |
| D8 | Concurrency: `tokio` multi-thread runtime for the core and Web API, the GLib main loop for the GUI, libtorrent's own threads below. | Section 6.1. |
| D9 | Millrace announces its own peer-ID prefix (`-MR`) and user agent. `app/version` returns the emulated upstream version string. | Announcing as qBittorrent to trackers would misattribute traffic. Web API clients such as Sonarr and `qbittorrent-api` parse `app/version` to select behaviour. |
| D10 | Licence: GPL-2.0-or-later. | The project derives from upstream source and vendors upstream assets. |
| D11 | Rust-side TLS (Web API server, HTTP client, SMTP) uses `rustls`. OpenSSL remains only as libtorrent's dependency. | Fewer FFI surfaces. |
| D12 | `unsafe` is permitted only in `mr-lt-sys` and in the daemonise routine of `mr-app`. Every other crate carries `#![forbid(unsafe_code)]`. | Confines memory-safety review to the bridge. |
| D13 | Rust edition 2024, toolchain pinned in `rust-toolchain.toml` to the stable release current at project start. | |
| D14 | Targets: `x86_64-unknown-linux-gnu` and `aarch64-unknown-linux-gnu`, Wayland and X11. | |

## 4. Deviations from upstream

Each row is a place where "same features" does not hold, with the replacement.

| ID | Upstream behaviour | Millrace |
|---|---|---|
| V1 | Windows and macOS code paths: NSIS installer, registry file associations, Mark of the Web, memory working set limit, OS memory priority, Default Apps button, dock badge, status item, program updater (compiled only on those platforms), Homebrew `PATH` handling. | Removed. Web API keys are present or absent exactly as in upstream's Linux build. |
| V2 | Builds against libtorrent 1.2 expose disk cache size, cache TTL, coalesced reads and writes, and the alignment options of the torrent creator. | No effect. Web API keys behave as in upstream's libtorrent 2 build. |
| V3 | UI themes are `.qbtheme` bundles containing a Qt style sheet, `config.json` colour overrides and icons. A Qt style selector exists. | The theme bundle keeps `config.json` and icon overrides with the same colour IDs and icon names. The style sheet is GTK CSS. `.qbtheme` files do not load. The Qt style selector is removed. |
| V4 | Client identifies as `-qB5310-` / `qBittorrent/5.3.1`. | `-MR` prefix and `Millrace/<version>`. Private trackers that whitelist clients will not recognise it. |
| V5 | Power actions fall back from logind to UPower, ConsoleKit and HAL. | logind only. The other paths are dead on current distributions. |
| V6 | Qt provides an XEmbed tray fallback. | StatusNotifierItem only. |
| V7 | Window geometry, splitter positions and column layouts are stored as Qt binary blobs. | Stored as JSON under new keys. Imported profiles start with default layouts. |
| V8 | RSS rules import and export in JSON and in a legacy Qt `QDataStream` format. | JSON only. |
| V9 | RSS article pane renders HTML with `QTextBrowser`. | Sanitised HTML subset rendered in a `gtk::TextView` (section 6.11). |
| V10 | About dialog lists Qt, Boost, libtorrent, OpenSSL and zlib versions. | Lists GTK, libtorrent, OpenSSL and Rust toolchain versions. |
| V11 | Desktop entry category `Qt`. | `GTK`. |

## 5. Non-goals

- Windows, macOS and BSD support.
- A BitTorrent engine written in Rust. The `Engine` trait in section 6.3 leaves room for one. Nothing in this specification depends on it.
- Features upstream does not have, including changes to defaults.
- A rewrite of the WebUI JavaScript or the nova3 Python scripts.
- Running against a profile directory that a qBittorrent process is using.

## 6. Architecture

### 6.1 Process and threading model

```
+--------------------- millrace / millrace-nox ----------------------+
| GTK main thread (GUI binary only)                                   |
|   mr-gui  <-- snapshots, events --   CoreHandle  -- commands -->    |
|                                                                     |
| tokio runtime (multi-thread)                                        |
|   SessionActor (mr-core): single writer of session state            |
|   mr-webapi   mr-rss   mr-search   mr-net   watcher   scheduler     |
|                                                                     |
| Lua thread (mr-plugins): one OS thread, all plugin states           |
|                                                                     |
| libtorrent threads: network, disk I/O, hashing                      |
|   alert notify -> waker -> SessionActor drains alerts               |
+---------------------------------------------------------------------+
```

Rules:

- `SessionActor` owns all mutable session state. Every mutation arrives as a `Command` on an `mpsc` channel and replies on a `oneshot`. The GUI, the Web API, RSS, search, the watcher and plugins all hold a cloneable `CoreHandle` and nothing else.
- Readers never lock the actor. On each refresh tick (preference `refresh_interval`, upstream default 1500 ms) the actor requests `post_torrent_updates` and `post_session_stats`, folds the resulting alerts into its state and publishes an immutable `Arc<SessionSnapshot>` through `arc-swap`. Torrent entries inside the snapshot are individually `Arc`ed so an unchanged torrent is shared between consecutive snapshots.
- Discrete events (torrent added, finished, removed, metadata received, tracker status changed, category changed and the rest of the signal set on upstream's `BitTorrent::Session`) go out on a `tokio::sync::broadcast` channel. The event enum mirrors the upstream signal list one to one, because the Lua plugin API (6.9) and the notification logic (6.12) are defined in terms of those signals.
- The bridge marks each libtorrent call as non-blocking or blocking. Blocking calls (`torrent_handle::status`, `get_peer_info`, `file_progress` and similar) run only inside `spawn_blocking`, never on the GTK thread or an async worker.
- Shutdown order: stop accepting commands; stop RSS, search, watcher and scheduler; request resume data for every torrent that needs it and wait for the alerts, bounded by `shutdown_timeout`; flush statistics and configuration; call `session::abort()` and drop the proxy on a blocking thread so tracker stop announces cannot hang exit.

### 6.2 Workspace layout

| Crate | Responsibility | Upstream counterpart |
|---|---|---|
| `mr-lt-sys` | `cxx` bridge and C++ shim over libtorrent | (none) |
| `mr-engine` | `Engine` and `TorrentHandle` traits, engine-neutral types, libtorrent backend | parts of `src/base/bittorrent` |
| `mr-config` | Profile paths, settings storage, typed preferences | `profile*`, `settingsstorage`, `preferences` |
| `mr-core` | Session actor, torrent model, categories, tags, share limits, queue policy, resume storage, torrent creator, add-torrent manager, watched folders, bandwidth scheduler, IP filter parsing, statistics, embedded tracker, logger | `src/base/bittorrent`, `addtorrentmanager`, `torrentfileswatcher`, `torrentfilter`, `logger` |
| `mr-net` | HTTP download manager, proxy configuration, SMTP, dynamic DNS, GeoIP, reverse DNS, interface enumeration | `src/base/net` |
| `mr-rss` | Feeds, parser, article store, auto-downloader | `src/base/rss` |
| `mr-search` | nova3 process management, plugin manager | `src/base/search` |
| `mr-plugins` | Lua engine and API | `src/base/plugins` |
| `mr-webapi` | HTTP server, sessions, controllers, static WebUI, translation substitution | `src/base/http`, `src/webui` |
| `mr-i18n` | Translation catalogues built from upstream `.ts` files | `src/lang`, Qt Linguist |
| `mr-linguist` | Reader of `.ts` and `.qm` files, conversion for the build scripts of `mr-i18n` and `mr-webapi`, plural rules | Qt Linguist, `QTranslator` |
| `mr-desktop` | D-Bus notifications, sleep inhibition, power actions, tray, file-manager integration | `src/gui/notifications`, `powermanagement`, `desktopintegration` |
| `mr-gui` | GTK 4 application | `src/gui` |
| `mr-app` | Entry points, command line, single instance, daemonise, signals, crash reporting, profile upgrade and import | `src/app` |
| `xtask` | Vendoring, parity harness driver | (none) |

Dependency direction: `mr-gui` and `mr-webapi` depend on `mr-core`, `mr-rss`, `mr-search` and `mr-plugins`. None of those depend on GTK or on HTTP server types. `millrace-nox` links no GTK.

Cargo features on `mr-app` correspond to upstream's CMake options: `gui`, `webui`, `plugins`, `stacktrace`. All are on by default for `millrace`. `millrace-nox` is the same crate built without `gui`.

### 6.3 Engine bridge

`mr-lt-sys` contains a `#[cxx::bridge]` module and a C++ shim compiled by `cxx-build`. libtorrent is located with `pkg-config`. A `vendored` Cargo feature builds libtorrent from a pinned git submodule with CMake for static release binaries. `build.rs` reads `LIBTORRENT_VERSION_NUM` and emits `cfg(lt_2_1)` so that 2.1-only items (WebTorrent STUN server, the `pread`/`pwrite` disk I/O type) compile conditionally, as upstream does with `#if LIBTORRENT_VERSION_NUM >= 20100`.

Bridge rules:

- Opaque C++ types cross as `UniquePtr`: session, torrent handle, add-torrent parameters, torrent info, settings pack, create-torrent state, session proxy.
- Settings are written by name (`lt::setting_by_name`) with a typed value. The shim does not bind the settings enum.
- Alerts are converted inside the shim. `pop_alerts` returns a batch object. For each alert the Rust side reads a kind discriminant and calls a typed accessor that copies the payload into a `cxx` shared struct. No pointer into libtorrent alert storage survives the call that drained the batch.
- `set_alert_notify` invokes a Rust callback that wakes the actor. The callback does nothing else.
- Upstream implements libtorrent C++ interfaces in `customstorage.cpp` (a `disk_interface` wrapper and a `default_storage` subclass used for save-path handling during moves), `nativesessionextension.cpp` and `nativetorrentextension.cpp` (session and torrent plugins that observe listen state, session statistics and torrent state changes). Equivalents live in the shim and stay as thin as upstream's. Policy stays in Rust.
- Every bridge function returns `Result` for calls that can throw. No C++ exception crosses the boundary uncaught.
- The shim ships a small seeder example binary used by the test harness.

`mr-engine` wraps the bridge behind traits:

```rust
pub trait Engine: Send + Sync + 'static {
    fn apply_settings(&self, settings: &EngineSettings) -> Result<()>;
    fn add_torrent(&self, params: AddParams) -> Result<()>;       // outcome arrives as an alert
    fn remove_torrent(&self, id: TorrentId, remove_content: bool);
    fn handle(&self, id: TorrentId) -> Option<Arc<dyn TorrentHandle>>;
    fn post_torrent_updates(&self);
    fn post_session_stats(&self);
    fn set_alert_waker(&self, waker: Box<dyn Fn() + Send + Sync>);
    fn drain_alerts(&self, out: &mut Vec<Alert>);
    fn set_ip_filter(&self, filter: IpFilter);
    fn add_port_mapping(&self, proto: PortProtocol, port: u16) -> Vec<PortMappingId>;
    fn delete_port_mapping(&self, id: PortMappingId);
    fn pause(&self);
    fn resume(&self);
    fn abort(self: Box<Self>) -> SessionProxy;
}
```

`TorrentHandle` covers the per-torrent operations upstream's `TorrentImpl` calls on `lt::torrent_handle`: pause and resume with flags, force recheck, force reannounce per tracker, move storage, rename file, file and piece priorities, tracker and web-seed edits, peer connect, flag changes (sequential, super seeding, auto-managed), limits, SSL certificate, `save_resume_data`, piece availability, download queue, peer info and file progress. The complete list is derived in milestone M1 from the set of `m_nativeHandle.` and `m_nativeSession->` call sites in `torrentimpl.cpp` and `sessionimpl.cpp`.

A mock `Engine` driven by scripted alerts backs unit tests of `mr-core`.

### 6.4 Core session

`mr-core` ports `sessionimpl.cpp` (about 7,000 lines) and `torrentimpl.cpp` (about 3,100 lines). Its responsibilities, all of which upstream implements above libtorrent:

- Torrent identity. `TorrentId` is the v1 info-hash, or the truncated SHA-256 for v2-only torrents. Hybrid torrents are tracked under both hashes.
- Add pipeline. Sources are `.torrent` files, magnet links (including the `so` file-selection parameter), HTTP(S) URLs, bare info-hashes, watched folders, RSS, search results, the command line and the Web API. Add parameters: name, category, tags, save path, download path and its toggle, sequential, first and last piece priority, forced, add to top of queue, add stopped, stop condition (`None`, `MetadataReceived`, `FilesChecked`), content layout (`Original`, `Subfolder`, `NoSubfolder`), seed mode, file priorities, file renames, rate limits, share limits, automatic torrent management, SSL parameters. Duplicate detection with optional tracker merge.
- State derivation. The upstream `TorrentState` values and their Web API strings: `error`, `missingFiles`, `uploading`, `stoppedUP`, `queuedUP`, `stalledUP`, `checkingUP`, `forcedUP`, `downloading`, `metaDL`, `forcedMetaDL`, `stoppedDL`, `queuedDL`, `stalledDL`, `checkingDL`, `forcedDL`, `checkingResumeData`, `moving`, `unknown`. `TorrentImpl::updateState` is ported branch for branch.
- Save-path logic. Automatic torrent management, category paths including subcategories, the separate download path for incomplete torrents, relocation when category or default paths change (governed by the three `*_changed_tmm_enabled` preferences), the `.!qB` extension on incomplete files (literal kept for on-disk compatibility), the `.unwanted` folder, excluded file-name globs, preallocation.
- Content removal: delete, or move to trash (`torrent_content_remove_option`), using the FreeDesktop trash specification.
- Share limits. Ratio, seeding time and inactive seeding time at global, category and torrent level; mode `MatchAny` or `MatchAll`; action `Stop`, `Remove`, `RemoveWithContent`, `EnableSuperSeeding`.
- Queueing policy inputs: maximum active downloads, uploads and torrents, slow-torrent thresholds, maximum active checking torrents, queue position moves.
- Rate limits: global, alternative, per torrent; the scheduler that switches to alternative limits by time and day set; applicability to uTP, overhead and LAN peers.
- Network configuration: listen port and random port, interface and optional address binding, protocol selection (TCP, uTP, both), encryption mode, anonymous mode, DHT, PeX, LSD, UPnP and NAT-PMP, proxy, I2P (SAM host and port, mixed mode, tunnel quantity, length and variance, PeX), SSL listen port, announce IP and port, reannounce on address change, auto-added trackers from a list and from a URL.
- IP filtering: `.dat`, `.p2p` and `.p2b` filter files parsed off the actor, application to trackers, manually banned addresses and ranges.
- Resume data: both stores from D7 (section 6.5), periodic save (`save_resume_data_interval`), save on state change, torrent queue order.
- `.torrent` backup directories as revamped in 5.3.0.
- Torrent creator: v1, v2 and hybrid formats, piece size, private flag, optimise alignment, ignore dotfiles, trackers by tier, web seeds, comment, source, start seeding after creation. Runs as queued tasks so the Web API `torrentcreator` controller can report status.
- Embedded tracker (`tracker.cpp`): HTTP tracker on its own port with optional port forwarding.
- Statistics: session and all-time totals, the cache and queue metrics shown in the Statistics dialog and returned in `sync/maindata` `server_state`.
- External IP reporting, free-disk-space checker, peer host-name and country resolution, tracker status per endpoint and protocol version, popularity and availability figures, ETA calculation.
- Session pause and resume, start-paused option, recheck on completion, torrent file size limit, bdecode depth and token limits.
- Logger: ring buffer of messages with ID, timestamp and type (`NORMAL` 1, `INFO` 2, `WARNING` 4, `CRITICAL` 8) and a separate peer-ban log, both queryable by last known ID.

Every libtorrent `settings_pack` field upstream sets in `SessionImpl::loadLTSettings` is set by Millrace from the same preference with the same transformation.

### 6.5 Configuration and profile

Directory layout mirrors upstream with the application name replaced:

| Purpose | Default path | Contents |
|---|---|---|
| Config | `$XDG_CONFIG_HOME/millrace/` | `millrace.conf`, `categories.json`, `watched_folders.json`, `plugins.json`, `web_clientdata.json`, `rss/feeds.json`, `rss/download_rules.json` |
| Data | `$XDG_DATA_HOME/millrace/` | `BT_backup/` or `torrents.db`, `GeoDB/dbip-country-lite.mmdb`, `nova3/`, `plugins/`, `rss/articles/`, `logs/`, search job results |
| Cache | `$XDG_CACHE_HOME/millrace/` | RSS image cache |

`--profile=<dir>` relocates all of these under `<dir>/millrace/{config,data,cache}`. `--configuration=<name>` appends `_<name>` to the application directory name. `--relative-fastresume` stores save paths relative to the profile directory. Semantics follow `src/base/profile_p.cpp`.

`millrace.conf` uses the syntax QSettings writes for `qBittorrent.conf`: INI sections, `\`-separated subkeys, QSettings escaping, comma-separated lists, `@ByteArray(...)` values. `mr-config` implements a reader and writer for that syntax. Keys the program does not know are preserved verbatim on rewrite. Section names, key names, value encodings and defaults are those of upstream's `preferences.cpp` and of the `SettingValue` declarations in `sessionimpl.cpp`. The WebUI password is stored as upstream stores it: PBKDF2 with SHA-512, 100,000 iterations, `@ByteArray(<salt base64>:<hash base64>)` under `WebUI/Password_PBKDF2`.

The file is not overwritten when it lacks write permission (5.3.0 behaviour).

Resume data, selected by `resume_data_storage_type`:

- `Legacy`: one `<torrent-id>.fastresume` and one `<torrent-id>.torrent` per torrent in `BT_backup/`, bencoded libtorrent resume data extended with upstream's `qBt-*` keys (`qBt-category`, `qBt-tags`, `qBt-name`, `qBt-comment`, `qBt-savePath`, `qBt-downloadPath`, `qBt-contentLayout`, `qBt-seedStatus`, `qBt-firstLastPiecePriority`, `qBt-stopCondition`, the share-limit keys and the SSL keys), plus the `queue` file.
- `SQLite`: `torrents.db` with upstream's schema (`torrents` and `meta` tables, column names as in `dbresumedatastorage.cpp`), through `rusqlite`.

Both stores write on a dedicated thread fed by a queue, as upstream does.

`millrace --import-profile=<qBittorrent profile dir>` copies config and data into a fresh Millrace profile, renames `qBittorrent.conf`, drops Qt geometry blobs (V7) and refuses to run if the target profile is not empty. This option is the one command-line addition over upstream.

`mr-app` ports the settings migrations in `src/app/upgrade.cpp` so imported profiles from older 5.x versions load.

### 6.6 Network services

| Service | Behaviour | Implementation |
|---|---|---|
| Download manager | Fetches `.torrent` files, RSS feeds, favicons, search plugin updates, tracker lists, GeoIP database. Persistent cookie jar editable from the GUI and `app/cookies`. Honours proxy settings per use (`proxy_rss`, `proxy_misc`), redirect limits, size limits, gzip, `ignore_ssl_errors`. | `reqwest` on `rustls` |
| Proxy configuration | SOCKS4, SOCKS5, HTTP, with authentication and hostname lookup options, applied separately to BitTorrent, peer connections, RSS and miscellaneous traffic | shared type consumed by `mr-engine` and `mr-net` |
| SMTP | Notification mail on torrent completion and test mail (`app/sendTestEmail`), multiple recipients, encryption type and authentication as configurable upstream | `lettre` |
| Dynamic DNS | DynDNS and No-IP updates on external address change | `reqwest` |
| GeoIP | Downloads `dbip-country-lite-<YYYY-MM>.mmdb.gz` from `download.db-ip.com`, refreshes monthly, resolves peer countries | `maxminddb`, `flate2` |
| Reverse DNS | Peer host names when `resolve_peer_host_names` is on, with a bounded cache | `hickory-resolver` |
| Interfaces | Interface and address lists for the binding options and `app/networkInterfaceList`, change notifications for reannounce | `rtnetlink` |

### 6.7 RSS

`mr-rss` ports `src/base/rss`:

- A tree of folders and feeds persisted in `rss/feeds.json`, with per-feed refresh interval override, global refresh interval, fetch delay and maximum articles per feed.
- Parsing of RSS 0.9x, 1.0, 2.0 and Atom with upstream's torrent-link extraction rules (enclosures, `link`, magnet detection) and date parsing fallbacks. `feed-rs` may do the XML work if its output reproduces upstream's article fields for the fixture corpus. Otherwise the parser is written on `quick-xml`.
- Article storage in `rss/articles/<feed UID as hex>.json`, read state, mark as read.
- Auto-downloader rules in `rss/download_rules.json` with upstream's fields: `enabled`, `priority`, `useRegex`, `mustContain`, `mustNotContain`, `episodeFilter`, `affectedFeeds`, `lastMatch`, `ignoreDays`, `smartFilter`, `previouslyMatchedEpisodes`, `savePath`, `assignedCategory`, `addPaused`, `torrentContentLayout`, `torrentParams`. Wildcard and regex matching, the episode filter grammar, smart episode filter regexes (`rss_smart_episode_filters`) and repack or proper handling match upstream on the rule fixture corpus.
- JSON rule import and export.

### 6.8 Search

`mr-search` ports `src/base/search`. The vendored `nova3` directory is installed into the data directory on first run and updated when the bundled version is newer. A search runs `python3 nova2.py <plugins> <category> <pattern>` and parses one result per line in nova's pipe-separated format. Downloads through plugins run `nova2dl.py`. The Python interpreter is found from `python_executable_path` or `PATH`, with the upstream minimum version check and the redundant-quote detection added in 5.3.0. Plugin management covers install from file or URL, uninstall, enable and disable, update check against the upstream plugin index, and supported categories per plugin. Search jobs and their results persist when `store_search_jobs` and `store_search_job_results` are set.

### 6.9 Lua plugins

`mr-plugins` ports `src/base/plugins` (new in upstream 5.3; CMake option `PLUGINS`). Plugins are `.lua` files in `<data>/plugins/`, with enabled state in `plugins.json`. A plugin declares `NAME` and `VERSION` globals, and is invocable if it defines `invoke()`.

The Lua-visible API under the `qBittorrent` namespace is identical to upstream:

- Functions: `debug`, `log`, `exec`, `sendMail`, `friendlySizeUnit`, `friendlySpeedUnit`, `friendlyDuration`, `formatDateTime`.
- Classes and enumerations: `Torrent` (properties such as `id`, `infoHashV1`, `infoHashV2`, `name`, `comment`, `category`, `tags`, `savePath`, `downloadPath`, `contentPath`, `rootPath`, `progress`, `shareLimits`, `effectiveShareLimits`, `trackerStatuses`, `urlSeeds`, `queuePosition`; methods `filePath`, `fileSize`, `hasTag`, `addTag`, `removeTag`, `clearTags`, `start`, `stop`), `TrackerEntry`, `TrackerEntryStatus`, `TrackerEndpointStatus`, `TrackerEndpointState`, `ShareLimits`, `ShareLimitAction`, `ShareLimitsMode`. The authoritative member list is `luaclasses.cpp`.
- Event handlers, called if defined: `onTorrentAdded`, `onAddTorrentFailed`, `onDuplicateTorrentDetected`, `onTorrentsUpdated`, `onTorrentMetadataReady`, `onTorrentFinished`, `onTorrentStarted`, `onTorrentStopped`, `onTorrentSavePathChanged`, `onTorrentSavingModeChanged`, `onTorrentCategoryChanged`, `onTorrentTagAdded`, `onTorrentTagRemoved`, `onTorrentContentFileRenamed`, `onTorrentContentFolderRenamed`, `onTorrentContentFolderRenamingFailed`, `onTorrentIOError`, `onTorrentAboutToBeRemoved`, `onTorrentAnnounceSuccess`, `onTorrentAnnounceWarning`, `onTorrentAnnounceError`, `onTorrentTrackersAdded`, `onTorrentTrackersRemoved`, `onTorrentTrackerStatusesUpdated`.

All Lua states live on one dedicated thread. Property setters and methods that mutate a torrent send commands to the actor and wait for the reply. Standard libraries exposed to plugins are exactly those upstream's `plugin.cpp` opens. The files in upstream `examples/plugins/` are conformance tests.

### 6.10 Web API and WebUI

`mr-webapi` is an HTTP/1.1 server on `hyper` with hand-written routing, since upstream's routing is a fixed `/api/v2/<controller>/<action>` table.

Server behaviour to reproduce from `src/base/http` and `webapplication.cpp`:

- Listen address and port, optional UPnP mapping, HTTPS with certificate and key files.
- Authentication by session cookie named `QBT_SID_<port>` or by `Authorization: Bearer <API key>`. `auth/*` endpoints are refused under API-key authentication. Local-host bypass, subnet whitelist bypass, failed-login counting with temporary bans, session timeout, session count limit, secure-cookie flag.
- Host header validation against `web_ui_domain_list`, CSRF checks on `Origin` and `Referer` (skipped for API-key requests), clickjacking protection headers, user-defined response headers, reverse-proxy support with a trusted proxy list for `X-Forwarded-For`.
- Method enforcement: actions listed in upstream's `m_allowedMethod` table accept only `POST`; a wrong method returns 405.
- Error mapping as in `WebApplication::doProcessRequest`: bad parameters 400, unauthorised 401, access denied 403, not found 404, conflict 409, bad data 415.
- Request parsing for URL-encoded and multipart bodies, response gzip, range requests, static-file serving with the MIME types upstream registers (image types were extended in 5.3.0).
- Static content from the embedded `www/private` and `www/public` trees or from `alternative_webui_path`. Text responses pass through translation substitution: every `QBT_TR(<source>)QBT_TR[CONTEXT=<context>]` token is replaced with the translation for the session locale, using the regular expression in `webapplication.cpp`.
- First run of `millrace-nox` with no password set prints the WebUI URL, the administrator user name and a random temporary password, as upstream does.

Controllers and actions (complete list at the tag):

| Controller | Actions |
|---|---|
| `auth` | `login`, `logout` |
| `app` | `webapiVersion`, `version`, `buildInfo`, `processInfo`, `shutdown`, `preferences`, `setPreferences`, `defaultSavePath`, `sendTestEmail`, `getDirectoryContent`, `getFreeSpaceAtPath`, `cookies`, `setCookies`, `rotateAPIKey`, `deleteAPIKey`, `networkInterfaceList`, `networkInterfaceAddressList` |
| `clientdata` | `load`, `store` |
| `log` | `main`, `peers` |
| `sync` | `maindata`, `torrentPeers` |
| `transfer` | `info`, `speedLimitsMode`, `setSpeedLimitsMode`, `toggleSpeedLimitsMode`, `uploadLimit`, `downloadLimit`, `setUploadLimit`, `setDownloadLimit`, `getSpeedLimits`, `setSpeedLimits`, `banPeers`, `pauseSession`, `resumeSession` |
| `torrents` | `count`, `info`, `properties`, `trackers`, `webseeds`, `addWebSeeds`, `editWebSeed`, `removeWebSeeds`, `files`, `pieceHashes`, `pieceStates`, `pieceAvailability`, `start`, `stop`, `recheck`, `reannounce`, `rename`, `setComment`, `setCategory`, `createCategory`, `editCategory`, `removeCategories`, `categories`, `addTags`, `setTags`, `removeTags`, `createTags`, `deleteTags`, `tags`, `add`, `delete`, `addTrackers`, `editTracker`, `removeTrackers`, `addPeers`, `filePrio`, `uploadLimit`, `downloadLimit`, `setUploadLimit`, `setDownloadLimit`, `setShareLimits`, `increasePrio`, `decreasePrio`, `topPrio`, `bottomPrio`, `setLocation`, `setSavePath`, `setDownloadPath`, `setAutoManagement`, `setSuperSeeding`, `setForceStart`, `toggleSequentialDownload`, `toggleFirstLastPiecePrio`, `renameFile`, `renameFolder`, `export`, `SSLParameters`, `setSSLParameters`, `fetchMetadata`, `parseMetadata`, `saveMetadata`, `downloadFile` |
| `torrentcreator` | `addTask`, `status`, `torrentFile`, `deleteTask` |
| `rss` | `addFolder`, `addFeed`, `setFeedURL`, `setFeedRefreshInterval`, `removeItem`, `moveItem`, `items`, `markAsRead`, `refreshItem`, `setRule`, `exportRules`, `importRules`, `renameRule`, `removeRule`, `cloneRule`, `rules`, `matchingArticles` |
| `search` | `start`, `stop`, `status`, `results`, `delete`, `downloadTorrent`, `plugins`, `installPlugin`, `uninstallPlugin`, `enablePlugin`, `updatePlugins` |

Parameter names, defaults, validation and JSON shapes are those of the corresponding `*controller.cpp`. Points that need particular care:

- `sync/maindata` and `sync/torrentPeers` are incremental. The server keeps the previous response per session keyed by `rid` and returns only changed fields, `*_removed` arrays and `full_update`. The diffing algorithm in `synccontroller.cpp` is ported exactly, because WebUI correctness depends on which fields appear in a partial update.
- `app/preferences` returns roughly 240 keys at the tag and `app/setPreferences` accepts the same set. Each key maps to one preference or session setting with upstream's conversions.
- The torrent object in `torrents/info` and `sync/maindata` has the keys defined in `serialize_torrent.h`. `torrents/info` supports every upstream parameter, including `private`, `includeFiles` and `includeTrackers`.
- `app/version` returns `v5.3.1` and `app/webapiVersion` returns `2.16.2`. `app/buildInfo` keeps upstream's keys (`qt`, `libtorrent`, `boost`, `openssl`, `zlib`, `bitness`, `platform`). All carry real values except `qt`, which carries the baseline's minimum Qt version for client compatibility. An added `millrace` key carries the Millrace version.

### 6.11 GUI

`mr-gui` is a GTK 4 application (application ID `org.millrace.Millrace`). It holds a `CoreHandle`, receives snapshots and events on the GLib main context through an async channel, and sends commands. It never calls the engine.

Main window, as upstream:

- Menu bar (File, Edit, View, Tools, Help), toolbar with upstream's actions including the Open Destination Folder button from 5.3.0, search and filter field with the pattern-format menu, status bar (DHT nodes, connection status, external IP, free space, speed-limit buttons, alternative-limits toggle).
- Top-level tabs: Transfers, Search, RSS, Execution Log. Search, RSS and Log visibility follow the View menu.
- Left filter pane: Status, Categories (tree when subcategories are enabled), Tags, Trackers (with favicons), Tracker status. Context menus include start, stop, force start and remove for the filtered set.
- Transfer list: `gtk::ColumnView` over a `gio::ListStore` of row objects, wrapped in `FilterListModel` and `SortListModel`. The columns are the upstream set: queue position, name, size, total size, progress, status, seeds, peers, down speed, up speed, ETA, ratio, popularity, category, tags, added on, completed on, tracker, down limit, up limit, downloaded, uploaded, session download, session upload, remaining, time active, save path, completed, ratio limit, last seen complete, last activity, availability, incomplete save path, info-hash v1, info-hash v2, reannounce in, private, created on. Column visibility, order, width and sort persist. Row objects are updated property by property from snapshot differences so unchanged cells do not redraw.
- Properties panel tabs: General (with downloaded-pieces and availability bars), Trackers (sticky DHT, PeX and LSD rows, per-endpoint status), Peers (columns: country, IP, port, connection, flags, client, peer-ID client, progress, down speed, up speed, downloaded, uploaded, relevance, files, contribution), HTTP Sources, Content (tree with tri-state selection, priority combo, rename, per-file progress, remaining, availability, Copy path), Speed (graph with period selector and per-series toggles). Custom drawing uses `gtk::DrawingArea` with cairo.

Dialogs and secondary windows, one per upstream `.ui` file: Add New Torrent (attached and detached modes, shared dialog for multiple torrents), Download from URLs, Options (Behaviour, Downloads, Connection, Speed, BitTorrent, Search, RSS, WebUI, Advanced), Torrent Creator, Torrent Options, Statistics, Speed Limits, Category, Tags, Add Trackers, Tracker Entries, Add Peers, Ban List, IP Subnet Whitelist, Cookies, Watched Folder Options, Preview Select, Deletion Confirmation, Shutdown Confirmation, Torrent Content Layout, UI Theme, Plugins, Search Plugin Select and Source, RSS Feed, RSS Auto-downloader, Stack Trace, About.

Behaviour carried over: drag and drop of files and links onto the window, configurable double-click actions, keyboard shortcuts as defined in `mainwindow.ui` and the widgets, UI lock with password, start minimised, minimise and close to tray, exit confirmation, splash screen option, alternating row colours, icons in menus option, the speed-in-title-bar option, the "when downloads complete" actions (exit, shut down, suspend, hibernate, reboot) with countdown dialog, torrent-added and torrent-finished notifications.

The Advanced page lists the rows of upstream's `AdvSettingsRows` enum that apply to Linux with libtorrent 2: resume data storage type, content remove option, network interface and address, resume and statistics save intervals, `.torrent` size limit, recheck confirmation and recheck on completion, instance name, refresh interval, host and country resolution, notification options and timeout, tag and tracker removal confirmations, reannounce on address change, tracker favicons, save-path history length, speed widget, icons in menus, attached add dialog, embedded tracker options, ignore SSL errors, Python path, start session paused, shutdown timeout, then the libtorrent section (bdecode limits, async I/O threads, hashing threads, file pool size, checking memory, disk queue size, disk I/O type and read and write modes, piece extent affinity, suggest mode, send buffer watermarks, connection speed, seeding outgoing connections, socket buffer and backlog sizes, outgoing port range, UPnP lease duration, DSCP, uTP mixed mode, hostname cache TTL, IDN, multiple connections per IP and per peer ID, HTTPS tracker certificate validation, SSRF mitigation, privileged-port blocking, choking algorithms, announce options, peer turnover, request queue size, maximum outstanding block requests, DHT bootstrap nodes, WebTorrent STUN server on libtorrent 2.1, I2P tunnel options).

RSS article pane (V9): article HTML is sanitised to paragraphs, line breaks, emphasis, links, lists and images, and rendered into a `gtk::TextView` with text tags. Images load through the download manager and the RSS image cache. WebKitGTK is not a dependency.

File choosers use `gtk::FileDialog`. Opening a file uses the default handler through GIO.

### 6.12 Desktop integration

`mr-desktop` uses `zbus` for all D-Bus work.

| Function | Interface |
|---|---|
| Notifications with click actions and timeout | `org.freedesktop.Notifications` |
| Sleep inhibition while torrents are active (separate options for downloading and seeding) | the backends upstream probes, in upstream's order: `org.gnome.SessionManager`, `org.freedesktop.login1`, `org.freedesktop.PowerManagement.Inhibit` |
| Shut down, reboot, suspend, hibernate | `org.freedesktop.login1.Manager` (V5) |
| Open containing folder with the item selected | `org.freedesktop.FileManager1.ShowItems`, falling back to starting the usual file manager with the item, then to opening the directory |
| Tray icon and menu, normal and monochrome styles, monochrome following the colour scheme | StatusNotifierItem through `ksni` (V6) |

Installed files, adapted from `dist/unix`: desktop entry with MIME types `application/x-bittorrent` and `x-scheme-handler/magnet`, AppStream metainfo for both binaries, menu icons, the `millrace-nox@.service` systemd template unit (same directives as upstream, including `TimeoutStopSec=1800`), man pages for both binaries.

### 6.13 Application shell

Command line, parsed with `clap`, same options as `src/app/cmdoptions.cpp`:

| Option | Applies to |
|---|---|
| `-h`, `--help`; `-v`, `--version` | both |
| `--confirm-legal-notice` | both |
| `--webui-port=<port>`, `--torrenting-port=<port>` | both |
| `--profile=<dir>`, `--configuration=<name>`, `--relative-fastresume` | both |
| `-d`, `--daemon` | `millrace-nox` |
| `--no-splash` | `millrace` |
| positional torrent files and URLs, with `--save-path=<path>`, `--add-stopped=<true\|false>`, `--seed-mode`, `--category=<name>`, `--sequential`, `--first-and-last`, `--skip-dialog=<true\|false>` | both |

Each option can also be given as an environment variable using upstream's `QBT_<OPTION_NAME>` convention, with the `QBT_` prefix kept so existing container configurations work.

Other shell behaviour:

- Single instance per profile. A lock file plus a Unix domain socket in the profile. A second invocation forwards its torrent parameters to the running instance and exits. A lock file naming the caller's own PID is treated as stale (5.3.1 fix).
- `--daemon` forks before the tokio runtime or any thread starts.
- Legal notice must be accepted once per profile: dialog in the GUI, prompt or `--confirm-legal-notice` in nox.
- `SIGINT` and `SIGTERM` trigger orderly shutdown. Fatal signals and Rust panics print a stack trace to stderr and the log; the GUI shows the Stack Trace dialog.
- File logger with path, rotation size, backup, and age-based deletion from the `file_log_*` preferences.
- External programs on torrent added and on torrent finished, with upstream's substitutions: `%N` name, `%L` category, `%G` tags, `%F` content path, `%R` root path, `%D` save path, `%C` file count, `%Z` size, `%T` current tracker, `%I` info-hash v1, `%J` info-hash v2, `%K` torrent ID, `%M` comment. Argument splitting follows upstream's Unix rules.

### 6.14 Internationalisation

Upstream ships 61 GUI translation files in `src/lang` and 61 WebUI translation files in `src/webui/www/translations`, in Qt Linguist `.ts` format keyed by context and source string. `cargo xtask vendor` copies them into the repository. The build scripts of `mr-i18n` and `mr-webapi` convert them with `mr-linguist` into per-locale catalogues keyed by (context, source, disambiguation) with Qt's plural rules, so no generated catalogue is in the repository. `mr-i18n` exposes `tr(context, source)` and a plural variant. Source strings in Millrace code are copied from upstream so existing translations apply. `tr` rewrites Qt `&` mnemonics to GTK `_` mnemonics and keeps `%1`-style placeholders. The WebUI catalogues feed the substitution in 6.10. Locale comes from the `locale` preference.

## 7. Feature inventory

Sections 6.4 to 6.14 name the features. This section defines how the inventory becomes checkable. `xtask inventory` generates `docs/parity/*.md` checklists from the upstream tree, and each checklist item links to the test or review that covers it.

| ID | Checklist | Generated from |
|---|---|---|
| 7.1 | Web API actions and parameters | `m_allowedMethod`, `*controller.h`, `requireParams` calls, `WebAPI_Changelog.md` |
| 7.2 | Preference keys | `AppController::preferencesAction` and `setPreferencesAction` |
| 7.3 | Session settings and their `settings_pack` mapping | `sessionimpl.cpp` |
| 7.4 | Command-line options and environment variables | `cmdoptions.cpp` |
| 7.5 | Profile files and keys | `profile_p.cpp`, `preferences.cpp`, resume storage sources |
| 7.6 | Session signals and Lua API | `session.h`, `pluginsengine.cpp`, `luaclasses.cpp` |
| 7.7 | RSS rule fields and search plugin protocol | `rss_autodownloadrule.cpp`, `nova3` |
| 7.8 | Changelog features since 5.0 | `Changelog` entries from 5.0.0 onward, excluding the `BUGFIX`, `COSMETIC`, `WINDOWS` and `MACOS` tags |
| 7.9 | GUI widgets and actions | every `QAction`, input widget and column in `src/gui/**/*.ui` and the model column enums |

An item is done when its test passes or, for 7.9, when a reviewer has ticked it against a running build. Items covered by V1 to V11 are marked excluded with the deviation ID.

## 8. Dependencies

System libraries: libtorrent-rasterbar 2.0.10+ or 2.1.x (with its Boost and OpenSSL dependencies), GTK 4.12+, SQLite (bundled through `rusqlite`), Python 3.13+ at run time for search.

| Area | Crates |
|---|---|
| Bridge | `cxx`, `cxx-build`, `pkg-config`, `cmake` (vendored build) |
| Async | `tokio`, `futures`, `arc-swap` |
| HTTP server | `hyper`, `hyper-util`, `tokio-rustls`, `rustls`, `flate2`, `multer` |
| HTTP client | `reqwest` (rustls), `cookie_store` |
| Serialisation | `serde`, `serde_json`, a bencode crate chosen in M2 against the fastresume fixtures |
| Storage | `rusqlite` (bundled) |
| Crypto | `pbkdf2`, `sha2`, `sha1`, `subtle`, `rand` |
| RSS | `quick-xml` or `feed-rs`, `regex`, `chrono` |
| Mail, GeoIP, DNS | `lettre`, `maxminddb`, `hickory-resolver` |
| Lua | `mlua` with features `lua55`, `vendored`, `send` |
| GUI | `gtk4` 0.11, `glib`, `gio`, `cairo-rs`, `async-channel` |
| Desktop | `zbus`, `ksni`, `trash` |
| System | `nix`, `rtnetlink`, `notify` (inotify), `clap`, `backtrace`, `tracing` |

Every dependency is checked by `cargo deny` for GPL-2.0-or-later compatibility and known advisories.

## 9. Non-functional requirements

Performance is measured relative to upstream 5.3.1 with libtorrent 2.0.x on the same machine and the same profile of 10,000 torrents.

| Metric | Requirement |
|---|---|
| Start to Web API ready | no more than 1.2 times upstream |
| Resident memory when idle | no more than 1.2 times upstream nox; GUI compared with upstream GUI |
| Full `sync/maindata` response time | no more than upstream |
| Incremental `sync/maindata` with 1% of torrents changed | no more than upstream |
| Transfer throughput on the loopback swarm | within 5% of upstream (same engine) |
| GUI transfer list | scrolling and sorting stay at display refresh rate with 10,000 rows on the reference machine |

Security:

- All WebUI protections listed in 6.10 are on by default exactly where upstream has them on by default.
- Password and API-key comparison is constant time.
- `app/getDirectoryContent`, alternative WebUI serving and file download endpoints reject path traversal as upstream does.
- The bridge is fuzzed at the alert-conversion and add-torrent boundaries with malformed `.torrent` and resume inputs.
- No network request is made that upstream would not make with the same settings.

Reliability:

- Kill -9 at any point leaves a profile that loads. Resume and config files are written to a temporary file and renamed.
- A panic in a Web API handler, an RSS parse, a search job or a plugin callback is caught at the task boundary, logged, and does not stop the session.

## 10. Testing and parity verification

Unit tests port upstream's `test/` suite (path handling, HTTP request parser, tracker entry parsing, torrent descriptor parsing, version, string, number, date, gzip, I/O and file-system utilities) using upstream's `test/testdata`.

`mr-core` tests run against the mock engine with scripted alert sequences.

The parity harness (`xtask parity`) is the main acceptance tool:

- It starts upstream `qbittorrent-nox` 5.3.1, built from the tag against libtorrent 2.0.x in a container, and `millrace-nox`, each with a fresh profile seeded from the same fixture.
- A local swarm supplies content: a minimal tracker, the bridge's seeder example, and fixture torrents covering v1, v2, hybrid, multi-file, private, web-seeded, padded and magnet-only cases.
- A scripted client replays the same Web API sequence against both and compares status, headers and bodies after normalising volatile fields (timestamps, rates, ports, peer IDs, `rid`, cookies, free space, version strings).
- After each scenario it compares the save directories file by file and compares the profiles: `millrace.conf` against `qBittorrent.conf` key by key, `categories.json`, `watched_folders.json`, RSS files, and the decoded `qBt-*` fields of resume data.
- Scenario scripts live in `tests/parity/scenarios/` and are the executable form of checklists 7.1 to 7.7.

Cross-profile tests: a profile written by upstream loads in Millrace through `--import-profile`, and a Millrace profile with file names restored loads in upstream, for both resume storage types.

WebUI tests run upstream's `src/webui/www/test` suite and a Playwright smoke pass of the vendored WebUI against `millrace-nox`.

Third-party client tests run the `qbittorrent-api` Python test suite and a Sonarr download-client connection test against `millrace-nox`.

GUI tests cover models and view logic headlessly. End-to-end GUI checks are the 7.9 checklist.

CI runs formatting, `clippy -D warnings`, unit tests, the mock-engine suite and `cargo deny` on every change, and the parity harness on both libtorrent lines nightly.

## 11. Milestones

Each milestone ends with its acceptance checks green in CI.

| ID | Scope | Acceptance |
|---|---|---|
| M0 | Workspace, toolchain pin, CI, vendoring of upstream assets, `xtask inventory`, parity harness skeleton that boots upstream nox | Checklists 7.1 to 7.9 generated; harness logs in to upstream and records `app/preferences` |
| M1 | `mr-lt-sys` and `mr-engine`: session lifecycle, settings by name, add and remove, alerts, torrent handle operations, create-torrent, seeder example | Example binary downloads each fixture torrent from the local swarm on libtorrent 2.0 and 2.1; bridge fuzz targets run clean for a fixed budget |
| M2 | `mr-config`, core session with add pipeline, state derivation, save paths, categories, tags, legacy resume store, logger; `millrace-nox` with command line, profile, legal notice, single instance, signals | A torrent added from the command line downloads, survives restart and reports upstream's state sequence; cross-profile test passes for `Legacy` storage |
| M3 | `mr-webapi`: server, authentication and protections, `auth`, `app`, `torrents`, `transfer`, `sync`, `log`, `clientdata`, static WebUI with translations | Parity scenarios for those controllers pass; vendored WebUI smoke pass; `qbittorrent-api` and Sonarr tests pass |
| M4 | Remaining core: queueing, share limits, scheduler, IP filter, watched folders, SQLite store, torrent creator and its controller, embedded tracker, port forwarding, proxy, I2P, SSL torrents, WebTorrent setting, `.torrent` backups, statistics; `mr-net` services; external programs and mail | Checklists 7.2 and 7.3 fully covered; behaviour scenarios pass |
| M5 | `mr-rss` and the `rss` controller | Feed and rule fixture corpora produce the same articles and matches as upstream; RSS scenarios pass |
| M6 | `mr-search` and the `search` controller | Searches with the bundled plugins return the same parsed rows as upstream for recorded plugin output |
| M7 | `mr-plugins` | Upstream example plugins load and receive every event in a scripted scenario |
| M8 | GUI shell: application, main window, transfer list, filters, status bar, Add New Torrent, deletion dialog; 10,000-row benchmark | Benchmark meets section 9; the corresponding part of 7.9 ticked |
| M9 | Properties panel and all remaining dialogs, Search, RSS and Log tabs, Options | 7.9 complete apart from desktop items |
| M10 | `mr-desktop`, tray, notifications, inhibition, power actions, MIME handling, themes, all locales | Desktop items in 7.9 ticked on GNOME and KDE, Wayland and X11 |
| M11 | Packaging, performance pass, full parity audit, documentation | Section 9 table met; every checklist item done or excluded by deviation ID |

M3 yields a usable headless client. M5, M6 and M7 are independent of each other and of M8.

## 12. Packaging

- Release artefacts match what upstream publishes for Linux: an AppImage for `millrace` and a statically linked `millrace-nox`, each for both targets, built with the `vendored` libtorrent feature.
- `cargo xtask install --prefix` places binaries, desktop entry, metainfo, icons, man pages and the systemd unit for distribution packagers.
- Version numbering is Millrace's own. The emulated upstream version is a compile-time constant printed by `--version` beside it.

## 13. Re-baselining

Moving to a later upstream release: diff `src/`, `Changelog` and `WebAPI_Changelog.md` between the old and new tags, re-vendor `www`, `nova3`, `lang`, icons and test data, regenerate the section 7 checklists, add scenarios for new items, update the emulated version constants and the upstream container image in the harness.

## 14. Risks and open questions

| ID | Item | Handling |
|---|---|---|
| R1 | The bridge surface is large and libtorrent 2.0 and 2.1 differ in API. | Surface derived mechanically from upstream call sites in M1; version differences confined to the shim behind `cfg(lt_2_1)`; both lines in nightly CI. |
| R2 | `ColumnView` cost with 10,000 frequently updating rows. | Benchmarked in M8 before any further GUI work. If it fails, the transfer list moves to a custom virtualised widget without changing the model layer. |
| R3 | Private trackers reject the unknown client (V4). | Documented. Opt-in emulation of upstream's peer ID is deliberately not offered; see O2. |
| R4 | Web API clients branch on `app/version`. | Emulated version string (D9), verified with `qbittorrent-api` and Sonarr. |
| R5 | QSettings INI edge cases (escaping, list quoting, `@Variant`). | Reader and writer tested against a corpus of real `qBittorrent.conf` files; unknown values round-trip verbatim. |
| R6 | Upstream moves; 5.4 will add features during development. | Baseline frozen at 5.3.1 until M11, then section 13. |
| O1 | Project name. | Decide before M0 creates crate names. |
| O2 | Whether an opt-in "identify as qBittorrent" option should exist for private trackers. | Default answer in this draft: no. |
| O3 | GTK 4 against Qt through a C++ GUI layer. Keeping the GUI in C++ and Qt Widgets over a Rust core would preserve `.qbtheme` themes and the exact look, at the price of a GUI that is not Rust. | This draft chooses GTK 4 (D3). |
| O4 | Whether libtorrent 1.2 support is wanted (D2). | Default answer: no. |
