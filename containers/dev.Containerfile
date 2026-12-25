# Build and test environment. libtorrent 2.0.x comes from Debian, 2.1.x from source.
FROM docker.io/library/debian:trixie AS base
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates curl git g++ cmake ninja-build pkg-config \
    libtorrent-rasterbar-dev libboost-dev libssl-dev zlib1g-dev python3

FROM base AS lt21
ARG LT21_TAG=v2.1.3
RUN git clone --depth 1 --recurse-submodules --shallow-submodules -b ${LT21_TAG} \
      https://github.com/arvidn/libtorrent /lt \
    && cmake -S /lt -B /lt-build -G Ninja -DCMAKE_BUILD_TYPE=Release \
      -DCMAKE_CXX_STANDARD=20 -DCMAKE_INSTALL_PREFIX=/opt/libtorrent-2.1 -DCMAKE_INSTALL_LIBDIR=lib \
    && cmake --build /lt-build && cmake --install /lt-build

FROM base
RUN apt-get install -y --no-install-recommends \
    libgtk-4-dev librsvg2-common clang libclang-dev xvfb dbus procps
ENV RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:$PATH
RUN curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal \
      --default-toolchain 1.100.1 -c clippy -c rustfmt
COPY --from=lt21 /opt/libtorrent-2.1 /opt/libtorrent-2.1
WORKDIR /work
