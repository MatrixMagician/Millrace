# Review of the Millrace specification

Reviewed `docs/spec.md` (draft 1) against upstream `release-5.3.1` at `f3cfbcc`. Paths of the form `src/...` are upstream paths. `docs/spec.md` stays as written. Where this review and the draft disagree, implementation follows this review unless the owner overrules it.

## What holds

These claims were checked against the source and are correct: the tag and commit, the Web API version, the source size, all 132 Web API actions, the 19 state strings, the 24 Lua event handlers, the PBKDF2 parameters, the session cookie name, the 1500 ms refresh default, the command-line options and the Python 3.13 minimum. Every crate and feature the review looked up on crates.io exists, including `mlua` with `lua55`.

## Changes that affect the architecture

### A1. Publish a snapshot after every mutation, not only on the refresh tick (6.1)

Upstream changes state on one thread, so a request sees the effect of the request before it. `TorrentImpl::setCategory` assigns `m_category` before it returns. With snapshots published only on the tick, `POST torrents/setCategory` followed by `GET torrents/info` returns the old category for up to 1.5 seconds. That breaks wire parity, and Sonarr and the WebUI both use this pattern.

The actor publishes a new snapshot before it answers a mutating command. The tick remains for values that arrive from libtorrent.

### A2. Do not use a lossy channel for session events (6.1)

A `tokio::sync::broadcast` receiver that falls behind loses events. Upstream signals are never lost. The incremental `sync/maindata` response, plugins, notification mail and external programs all depend on them.

Each subscriber gets its own unbounded `mpsc` queue. Subscribers are few and fixed. Each event carries an `Arc` of the torrent entry as it was when the event fired.

### A3. Removal needs an ordering rule (6.1, 6.9)

Upstream sends `torrentAboutToBeRemoved` before it removes the torrent, and handlers may still read the torrent. An asynchronous event arrives after removal. The `Arc` from A2 keeps the data readable. A plugin that calls a mutating method inside `onTorrentAboutToBeRemoved` gets an error, where upstream lets the call through. This is a new deviation, V12.

### A4. The actor must never wait for the Lua thread (6.9)

A plugin setter waits for the actor. If the actor ever waits for a plugin, both stop. The Lua thread is always the one that waits.

### A5. Decode one kind of `@Variant` value (6.5, R5)

R5 keeps unknown values verbatim. The all-time totals are not unknown. Upstream writes `Stats/AllStats` as a `QVariantHash`, which QSettings stores as a binary `@Variant(...)`. An importer that does not decode it loses the user's lifetime upload and download figures. `mr-config` needs a `QDataStream` reader and writer for a hash of strings to 64-bit integers.

### A6. Build the two binaries as two packages (6.2)

Cargo merges the features of one package across a workspace build. If `gui` is a feature of `mr-app`, `cargo build --workspace` links GTK into `millrace-nox`. `mr-app` becomes a library without a `gui` feature. Two small packages, `millrace` and `millrace-nox`, depend on it, and only the first depends on `mr-gui`.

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
| C8 | 3 (D14), 12 | glibc targets only, and a static `millrace-nox`. | A static glibc binary cannot load name-service modules, so host lookups inside libtorrent may fail. Use the musl targets for the static binary, or ship a dynamic one. Decide by M11. |
| C9 | 7.3 | One settings list. | Some `settings_pack` fields need libtorrent 2.0.12, 2.0.13 or 2.1. The checklist marks the ones that are absent from 2.0.11, the version Debian 13 ships. |

## Open questions

| ID | Resolution |
|---|---|
| O1 | Keep the name. The repository already uses it. |
| O2, O3, O4 | The draft's defaults stand. |

## Size

`cargo xtask inventory` lists about 2,370 items to cover. Upstream has 133,000 lines of C++. This is a programme of many changes, and M3 is the first point at which it is useful to a user.
