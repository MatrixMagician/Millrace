# Builds a `millrace-nox` that runs on every Linux. It uses musl, because a static program with glibc cannot load
# the modules that look up host names.
FROM docker.io/library/alpine:3.23
RUN apk add --no-cache \
    build-base ca-certificates curl git linux-headers perl pkgconf python3 \
    libtorrent-rasterbar-dev libtorrent-rasterbar-static boost-dev boost-static openssl-dev openssl-libs-static \
    zlib-dev zlib-static
ENV RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:$PATH
RUN curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain 1.100.1
# Name the target with `--target` when building. Without it the flags reach the proc macros, which cannot be static.
ENV RUSTUP_TOOLCHAIN=1.100.1 PKG_CONFIG_ALL_STATIC=1 PKG_CONFIG_ALLOW_CROSS=1 RUSTFLAGS="-C target-feature=+crt-static"
WORKDIR /work
