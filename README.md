# Millrace

A reimplementation of [qBittorrent](https://github.com/qbittorrent/qBittorrent) 5.3.1 in Rust, for Linux. It keeps libtorrent-rasterbar as the BitTorrent engine.

`millrace-nox` runs without a desktop. It serves qBittorrent's WebUI and Web API, so a browser, Sonarr or `qbittorrent-api` can control it, and it imports a qBittorrent profile. `millrace` adds a window made with GTK 4. It has qBittorrent's dialogs, tabs and options, but nobody has tried it on a real desktop. [What is still open](docs/spec-review.md#open-after-m9) has the details. The repository holds:

- the tooling, the vendored upstream assets and the parity checklists
- `mr-config`, which reads and writes the settings file format
- `mr-lt-sys` and `mr-engine`, the bridge to libtorrent 2.0.10+ and 2.1
- `mr-core`, the torrent session, and `mr-app` with `millrace-nox`, the program around it
- `mr-webapi`, the Web API and the WebUI, and `mr-http`, the HTTP server under it and the embedded tracker
- `mr-net`, which downloads over HTTP, sends notification mail, updates dynamic DNS and finds the country and host name of peers
- `mr-rss`, the feeds and the rules that download from them
- `mr-search`, which finds torrents with qBittorrent's search plugins in Python
- `mr-plugins`, which runs Lua plugins
- `mr-i18n`, qBittorrent's translations of the window, and `mr-linguist`, which reads the files of Qt Linguist for it and for the WebUI
- `mr-gui`, the window, and `millrace`, the program with it
- `mr-parity`, which compares the Web API with recorded answers of qBittorrent
- `mr-swarm`, a BitTorrent swarm on the loopback interface for tests

- [Specification](docs/spec.md) and [its review](docs/spec-review.md)
- [Parity checklists](docs/parity/README.md)

## Trying it

```sh
containers/run 2.0 cargo build -p millrace-nox
millrace-nox --profile=/some/folder --webui-port=8080             # prints a password for the WebUI
millrace-nox --profile=/some/folder --save-path=/some/downloads file.torrent
millrace-nox --profile=/some/folder "magnet:?xt=urn:btih:..."   # hands the link to the running one
millrace-nox --import-profile=$HOME                              # copies a qBittorrent profile
```

The log is in `millrace/data/logs/millrace.log` in the profile, and in `~/.local/share/millrace/logs` without `--profile`.

## Development

The program targets Linux. `xtask` also runs on macOS.

```sh
cargo xtask vendor      # copy upstream assets into vendor/
cargo xtask install --prefix /usr --destdir package  # put the programs from target/release and their files into a folder
cargo xtask inventory   # regenerate docs/parity
cargo xtask parity      # boot upstream in a container and record its responses
cargo xtask record-states    # record the torrent states that upstream reports
cargo xtask record-api       # record what upstream answers to the scenarios of the Web API
cargo xtask record-preferences  # record what upstream makes of app/setPreferences
cargo xtask record-upgrades  # record what upstream makes of old settings
cargo xtask record-profile   # record a profile that upstream wrote
cargo xtask record-database  # record the database that upstream makes of that profile
cargo xtask record-translations folder  # record what is in the .qm files that Qt's lrelease made
cargo xtask cross-profile    # take a profile from upstream to Millrace and back
```

`containers/static folder [arm64|amd64]` builds a `millrace-nox` that needs no libraries of the system. The scripts in `containers/performance` compare the speed and memory of `millrace-nox` with upstream's. `window.py` there compares the memory of the windows, in the image of `containers/upstream-gui.Containerfile`.

`containers/appimage [arm64|amd64]` builds the AppImage of `millrace`, which brings GTK along and needs glibc 2.34 or newer. It uses an image that has to be built first, and `tests/appimage/run` then tries the result on another distribution:

```sh
container build --platform linux/arm64 --cpus 12 --memory 32g -t millrace-appimage:arm64 \
  -f containers/appimage.Containerfile containers
containers/appimage arm64
tests/appimage/run ~/.cache/millrace/appimage-arm64/appimage/millrace-0.1.0-aarch64.AppImage docker.io/library/ubuntu:22.04
```

`record-states`, `record-api` and `cross-profile` run test programs beside upstream. Build them first with `containers/run cargo build --workspace`.

All of them from `parity` on need the image from `containers/upstream-nox.Containerfile`, tagged `millrace-upstream-nox:5.3.1`, and one of `container`, `docker` or `podman`. Set `MR_CONTAINER` to choose one. On macOS, give Apple's builder enough memory:

```sh
container build --cpus 12 --memory 32g -t millrace-upstream-nox:5.3.1 \
  -f containers/upstream-nox.Containerfile containers
```

The engine crates need Linux. Build `containers/dev.Containerfile` as `millrace-dev:1`, then run any command against either libtorrent version:

```sh
containers/run 2.0 cargo test --workspace
containers/run 2.1 cargo test --workspace
containers/test 2.0      # the same tests, every program at the same time
tests/clients/all millrace   # Sonarr, qbittorrent-api and a browser against the build for 2.0
containers/fuzz 2.1 60   # 60 seconds of damaged input, with memory checks
```

To regenerate the Qt recordings that test `mr-config`, build the image and run it over the corpus directory:

```sh
container build --cpus 12 --memory 32g -t millrace-qsettings-oracle:1 \
  -f containers/qsettings-oracle.Containerfile .
container run --rm -v "$PWD/crates/mr-config/tests/corpus:/corpus" millrace-qsettings-oracle:1
```

The same image records the date formats of every locale for `mr-net`:

```sh
container run --rm -v "$PWD/crates/mr-net:/net" --entrypoint /build/date-formats \
  millrace-qsettings-oracle:1 /net/src /net/testdata
```

It also records the plural forms of every language for `mr-linguist`, and makes the `.qm` files that upstream's build would make:

```sh
container run --rm --env LC_ALL=C.UTF-8 -v "$PWD/crates/mr-linguist:/linguist" -v "$PWD/vendor/upstream/src/lang:/lang" \
  --entrypoint /build/plural-forms millrace-qsettings-oracle:1 /lang /linguist/testdata/plural-forms.tsv
mkdir -p target/qm
container run --rm --env LC_ALL=C.UTF-8 -v "$PWD:/work" -w /work --entrypoint sh millrace-qsettings-oracle:1 -c '
  for file in vendor/upstream/src/lang/*.ts vendor/upstream/src/webui/www/translations/*.ts; do
    /usr/lib/qt6/bin/lrelease -removeidentical -silent "$file" -qm "target/qm/$(basename "$file" .ts).qm"
  done'
cargo xtask record-translations target/qm
```

## Licence

Source code is GPL-2.0-or-later. As upstream does, the copyright holders also permit linking it with OpenSSL and distributing the result. Binaries are GPL-3.0-or-later, because they include GPL-3.0-or-later icons. Files under `vendor/upstream` come from qBittorrent and keep their own licences.
