# Millrace

A reimplementation of [qBittorrent](https://github.com/qbittorrent/qBittorrent) 5.3.1 in Rust, for Linux. It keeps libtorrent-rasterbar as the BitTorrent engine.

There is no usable client yet. The repository holds:

- the tooling, the vendored upstream assets and the parity checklists
- `mr-config`, which reads and writes the settings file format
- `mr-lt-sys` and `mr-engine`, the bridge to libtorrent 2.0.10+ and 2.1
- `mr-swarm`, a BitTorrent swarm on the loopback interface for tests

- [Specification](docs/spec.md) and [its review](docs/spec-review.md)
- [Parity checklists](docs/parity/README.md)

## Development

The program targets Linux. `xtask` also runs on macOS.

```sh
cargo xtask vendor      # copy upstream assets into vendor/
cargo xtask inventory   # regenerate docs/parity
cargo xtask parity      # boot upstream in a container and record its responses
```

`parity` needs the image from `containers/upstream-nox.Containerfile`, tagged `millrace-upstream-nox:5.3.1`, and one of `container`, `docker` or `podman`. Set `MR_CONTAINER` to choose one. On macOS, give Apple's builder enough memory:

```sh
container build --cpus 12 --memory 32g -t millrace-upstream-nox:5.3.1 \
  -f containers/upstream-nox.Containerfile containers
```

The engine crates need Linux. Build `containers/dev.Containerfile` as `millrace-dev:1`, then run any command against either libtorrent version:

```sh
containers/run 2.0 cargo test --workspace
containers/run 2.1 cargo test --workspace
containers/fuzz 2.1 60   # 60 seconds of damaged input, with memory checks
```

To regenerate the Qt recordings that test `mr-config`, build the image and run it over the corpus directory:

```sh
container build --cpus 12 --memory 32g -t millrace-qsettings-oracle:1 \
  -f containers/qsettings-oracle.Containerfile .
container run --rm -v "$PWD/crates/mr-config/tests/corpus:/corpus" millrace-qsettings-oracle:1
```

## Licence

Source code is GPL-2.0-or-later. As upstream does, the copyright holders also permit linking it with OpenSSL and distributing the result. Binaries are GPL-3.0-or-later, because they include GPL-3.0-or-later icons. Files under `vendor/upstream` come from qBittorrent and keep their own licences.
