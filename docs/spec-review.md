# Review of the Millrace specification

Reviewed `docs/spec.md` (draft 1) against upstream `release-5.3.1` at `f3cfbcc`. Paths of the form `src/...` are upstream paths. `docs/spec.md` stays as written. The owner accepted this review on 2026-12-23. Where the two disagree, implementation follows this review.

## What holds

These claims were checked against the source and are correct: the tag and commit, the Web API version, the source size, all 132 Web API actions, the 19 state strings, the 24 Lua event handlers, the PBKDF2 parameters, the session cookie name, the 1500 ms refresh default, the command-line options and the Python 3.13 minimum. Every crate and feature the review looked up on crates.io exists, including `mlua` with `lua55`.

## Changes that affect the architecture

### A1. Publish a snapshot after every mutation, not only on the refresh tick (6.1)

Upstream applies most changes to an existing torrent on one thread, before it answers. For example, `TorrentImpl::setCategory` assigns `m_category` before it returns. With snapshots published only on the tick, `POST torrents/setCategory` followed by `GET torrents/info` returns the old category for up to 1.5 seconds. That breaks wire parity, and Sonarr and the WebUI both use this pattern.

The actor publishes a new snapshot before it answers a mutating command. Adding a torrent stays asynchronous, as it is upstream. The tick remains for values that arrive from libtorrent.

### A2. Do not use a lossy channel for session events (6.1)

A `tokio::sync::broadcast` receiver that falls behind loses events. Upstream signals are never lost. The incremental `sync/maindata` response, plugins, notification mail and external programs all depend on them.

Each subscriber gets its own unbounded `mpsc` queue. Subscribers are few and fixed. Each event carries an `Arc` of the torrent entry as it was when the event fired.

### A3. Plugin handlers run later than upstream's (6.1, 6.9)

Upstream calls every plugin handler synchronously, inside the signal. The session cannot change until the handler returns. The draft puts plugins on their own thread, so by the time a handler runs, the session may have moved on. The `Arc` from A2 lets the handler read the torrent as it was when the event fired.

Removal is the case that shows. Upstream sends `torrentAboutToBeRemoved` before it removes the torrent, and a handler may still change the torrent. In Millrace that change gets an error, because the torrent is already gone. This is a new deviation, V12.

### A4. The actor must never wait for the Lua thread (6.9)

A plugin setter waits for the actor. If the actor ever waits for a plugin, both stop. The Lua thread is always the one that waits.

### A5. Decode one kind of `@Variant` value (6.5, R5)

R5 keeps unknown values verbatim, so copying the file is safe. Reading and updating the all-time totals is not possible that way. Upstream writes `Stats/AllStats` as a `QVariantHash`, which QSettings stores as a binary `@Variant(...)`. Without decoding, Millrace would show zero and then overwrite the user's lifetime figures. `mr-config` needs a `QDataStream` reader and writer for a hash of strings to 64-bit integers.

### A6. Build the two binaries as two packages (6.2)

Cargo merges the features of one package across a workspace build. If `gui` is a feature of `mr-app`, `cargo build --workspace` links GTK into `millrace-nox`. `mr-app` becomes a library without a `gui` feature. Two small packages, `millrace` and `millrace-nox`, depend on it, and only the first depends on `mr-gui`.

### New deviations

| ID | Upstream behaviour | Millrace |
|---|---|---|
| V12 | A plugin can still change a torrent while handling `onTorrentAboutToBeRemoved`. | The change gets an error. See A3. |
| V13 | With a network interface and "all IPv6 addresses" configured, and no IPv6 address on that interface, upstream listens on every interface. The same holds for IPv4. | Listens on the configured interface only, so a profile tied to a VPN does not leak. |
| V14 | The WebUI's server takes request lines of up to 70 MB and characters that HTTP does not allow in them. | A request line over 64 KiB gets status 414, and one that is not valid HTTP gets 400. Forms sent with `POST` have upstream's limits. |
| V15 | Release 5.3.1 calls only the Lua handlers whose arguments are all single torrents, because a header is missing. It never sends the signals for the answers of trackers. | Every handler is called with the arguments that upstream declares. |
| V16 | The changelog names the versions of Qt, Boost, OpenSSL and C++ that upstream needs, and its build systems. | Does not apply. Section 8 of the specification lists what Millrace needs. |
| V17 | The changelog names changes inside upstream's C++ that have no visible result, such as fewer copies. | Does not apply. Section 9 of the specification sets the goals for speed and memory. |

## Corrections

| ID | Section | Draft | Correction |
|---|---|---|---|
| C1 | 6.5 | The config directory lists seven files. | Add `millrace-data.conf` (all-time totals), `lockfile` and `ipc-socket`. Upstream also reads rules from a legacy `qBittorrent-rss.conf` when `download_rules.json` is absent. |
| C2 | 6.5 | `--profile` uses `config`, `data` and `cache`. | Upstream also has `downloads`, the default save path under a custom profile. |
| C3 | 6.5, 9 | Files are written to a temporary file and renamed. | Upstream writes `<name>_new.conf`, deletes the original, then renames. On start it recovers from a leftover `_new` file. Millrace renames over the original, and must still read a leftover `_new` file in an imported profile. |
| C4 | 6.10 | `setPreferences` accepts the same set that `preferences` returns. | The sets differ. `add_trackers_url_list`, `current_interface_name` and `web_ui_api_key` are read only. `web_ui_password` is write only. |
| C5 | 6.9 | Standard libraries as upstream opens them. | Also reproduce the sandbox: upstream removes 11 base functions and `string.dump`, limits a plugin file to 1 MiB and stops a call after 1 second. |
| C6 | 6.6 | SMTP through `lettre`. | Upstream uses CRAM-MD5 when the server offers it. `lettre` supports PLAIN, LOGIN and XOAUTH2 only, so CRAM-MD5 needs our own code. |
| C7 | 3 (D10), 8 | Everything is GPL-2.0-or-later. | Upstream's source is GPL-2.0-or-later with an OpenSSL linking exception. Its binaries are GPL-3.0-or-later because some icons are. Millrace vendors those icons, so its binaries are GPL-3.0-or-later too, and `cargo deny` should check against version 3. The repository `LICENSE` is already the version 3 text. The OpenSSL exception must be carried over for code ported from upstream. |
| C8 | 3 (D14), 12 | glibc targets only, and a static `millrace-nox`. | A static glibc binary cannot load name-service modules, so host lookups inside libtorrent may fail. Decided in M11: the static binary uses the musl targets, and `containers/static` builds it with the static libtorrent of Alpine, so there is no `vendored` feature. The aarch64 one finds host names and loads HTTPS pages on Fedora. |
| C9 | 7.3 | One settings list. | Some `settings_pack` fields need libtorrent 2.0.12, 2.0.13 or 2.1. The checklist marks the ones that are absent from 2.0.11, the version Debian 13 ships. |
| C10 | 7.9 | The GUI checklist comes from `.ui` files and column enums. | Upstream builds many menu actions in C++ code, including the whole transfer-list context menu. The checklist lists those too. |
| C11 | 6.3 | The `Engine` trait names torrents by `TorrentId`, an info-hash. | It names them by a number that the caller chooses. A hybrid torrent gains a second hash when its metadata arrives. `TorrentId` stays the name used above the engine. |
| C12 | 6.13 | No mention of the locale. | libtorrent 2.0 cannot open non-ASCII file names in a process without a UTF-8 locale. Services and containers often have none. The bridge switches the character type to `C.UTF-8`, as Qt does. |
| C13 | 6.4 | `TorrentId` is the v1 info-hash, or the truncated SHA-256 for v2-only torrents. | It is the truncated SHA-256 whenever the torrent has one, so for hybrid torrents too (`InfoHash::toTorrentID` calls `get_best`). File names in `BT_backup` depend on this. |
| C14 | 6.5 | `web_clientdata.json` is in the config directory. | It is in the data directory, as a running upstream 5.3.1 shows. |
| C15 | 8 | `multer` parses forms and `cookie_store` keeps cookies. | Both are our own code. Upstream's form parser and cookie format differ from what these crates do. |
| C16 | 6.10 | The code that finds the changes for `sync/maindata` is ported exactly. | The answers are upstream's, but the changes come from comparing two snapshots and not from signals. |

## Open after M9

Every entry of checklist 7.9 has a test or is excluded by a deviation. The tray icon, notifications, sleep inhibition, power actions, themes and languages of M10 work in tests, but nobody has tried them on GNOME or KDE. The desktop entry in `dist` makes `millrace` open `.torrent` files and magnet links. `cargo xtask install` puts it in place with the programs, their icons, man pages, metainfo and systemd unit.

The AppImage of `millrace` and the static `millrace-nox` exist for aarch64 and x86_64. The AppImage is built on AlmaLinux 9, which has a GTK that is new enough and the oldest glibc of the candidates, so it needs glibc 2.34. It was tried on Ubuntu 22.04, and the aarch64 one on Fedora 43 too. The x86_64 files have only run under Rosetta on a Mac, not on such a processor.

The window appears in the language of the user, with these gaps:

- OK, Cancel, Apply, the text of the crash report and a few sentences of our own stay in English, because upstream's files have no translation for them. So do the lines of the log and the reasons of errors from other crates.
- The tests show the window in German only. Nobody has looked at the layout from right to left, or at how longer texts fit.

The window does not meet the performance goal of section 9 for sorting. With 10,000 rows, a sort takes 6 to 14 ms and the frame after it 16 to 17 ms, so both together take 22 to 30 ms. The slowest took about 34 ms. A 60 Hz display has 17 ms for both. These are medians for three columns in both directions, from the top and from the middle of the list. Before the list filled only the cells on the screen, both together took 34 to 75 ms. Scrolling takes 9 to 10 ms for a frame, and a jump by 5000 pixels 15 ms, with single ones just over 17 ms. `crates/mr-gui/examples/transfer_list.rs` measures this. These numbers come from Xvfb without a GPU. Nobody has run the window on a real display yet.

The window also misses the goal for memory, which is 1.2 times upstream. With 10,000 stopped torrents it takes 400 MiB when idle, and upstream's window takes 225 MiB, so the ratio is 1.77. Much of that is OpenGL in software: with `GSK_RENDERER=cairo` and `GDK_DISABLE=gl,vulkan` it takes 262 MiB, a ratio of 1.16, which meets the goal. Millrace does not set these variables itself, and nobody has measured the window with a GPU. An empty GTK window takes 131 MiB in the same image, and 95 MiB with cairo. These are medians of three runs on Xvfb, where OpenGL runs in software. Each window had its own default size. Before the last savings, giving free memory back with `malloc_trim` saved only 22 to 35 MiB. `containers/performance/window.py` measures the comparison.

`millrace-nox` compares with `qbittorrent-nox` 5.3.1 as follows, on aarch64 with libtorrent 2.0 and 10,000 stopped torrents. The scripts are in `containers/performance`.

| Metric | Upstream | Millrace | Ratio | Goal |
|---|---|---|---|---|
| Start to Web API ready | 0.26 s | 0.26 s | 1.01 | 1.2 |
| Resident memory when idle | 195 MiB | 186 MiB | 0.96 | 1.2 |
| Full `sync/maindata` | 229 ms | 60 ms | 0.26 | 1.0 |
| `sync/maindata` with 1% changed | 5.29 ms | 5.18 ms | 0.98 | 1.0 |
| Download over loopback, TCP | 552 MiB/s | 584 MiB/s | 1.06 | 0.95 or more |

The incremental answer meets its goal only just, and the runs overlap: six gave 4.97 to 6.41 ms, and upstream's 4.94 to 5.84 ms. In the same alternating runs, the version before the last change took 5.96 ms. Single downloads vary from 469 to 939 MiB/s, and other containers ran at the same time, so the throughput shows no loss but does not prove the 5%.

The window differs from upstream in these points:

- It does not restore its position, because GTK 4 has no way to do so.
- The splash screen shows the name and the version instead of upstream's picture, and comes with the main window instead of before it.
- An icon of a tracker may have 1 MiB at most.

`tests/parity/known-differences.json` lists the differences that the recorded scenarios show. No scenario shows these:

- International host names in the addresses of trackers and web seeds keep their spelling. Upstream converts some.
- An IPv6 address of a peer loses the interface after `%`, in `torrents/addPeers` and `transfer/banPeers`.
- A banned IPv6 range whose end comes before its start stays in the list, as in upstream, but libtorrent does not get it.
- A new torrent waits until the files of the torrents before it are checked. In upstream, a magnet link does not wait.
- `torrentcreator/status` lists a new task after every unfinished one. Upstream sorts by whether a task has finished but does not sort again when one does, so a new task can also come before older ones.
- If the file system of a deleted file cannot hold a trash folder, Millrace copies the file to the trash in the user's home. Upstream leaves the file in place and logs an error.
- An HTTPS key that does not match its certificate makes the WebUI fall back to HTTP. Upstream then answers nobody.
- A magnet link to a torrent with a v2 part gets its `.torrent` backup when the download is finished. Upstream fails to write that file.
- `formatDateTime` in a Lua plugin writes `tttt` as the name of the time zone, such as `Europe/Berlin`. Upstream writes a long name in words.
- The `.torrent` backup of a torrent stays known when the torrent's ID changes. Upstream loses track of it.

## Open after the parity audit of M11

One entry of the checklists is neither covered nor excluded. `5.1.1:8` in checklist 7.8 is about previews that did not open on Wayland. A preview now opens after its dialog has closed, as in upstream, but the tests run on X11 only. Somebody has to try it on Wayland.

The owner decided on the other eleven entries of the audit on 2026-12-25:

- V16 and V17 exclude eight entries of the changelog.
- The inventory leaves out two settings that upstream never uses, `TorrentImport/LastContentDir` and `TorrentImportDlg/dimensions`.
- A review covers `5.1.0:4`, the source of random numbers. Passwords, their salts, API keys and session IDs come from the default generator of `rand` 0.9, which is ChaCha with 12 rounds. The operating system seeds it. It does not seed itself again after a fork, but with `--daemon` only the child goes on.

Many entries of the WebUI are covered because its files equal upstream's. No test runs those pages in a browser.

## Open questions

| ID | Resolution |
|---|---|
| O1 | Keep the name. The repository already uses it. |
| O2, O3, O4 | The draft's defaults stand. |

## Size

`cargo xtask inventory` lists 2,624 items to cover. Upstream has 133,000 lines of C++. This is a programme of many changes, and M3 is the first point at which it is useful to a user.
