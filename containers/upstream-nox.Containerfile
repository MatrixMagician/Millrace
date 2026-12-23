# Upstream qbittorrent-nox 5.3.1 against libtorrent 2.0.x. The parity oracle.
FROM docker.io/library/debian:trixie AS build
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates git g++ cmake ninja-build pkg-config \
    libtorrent-rasterbar-dev libboost-dev libssl-dev zlib1g-dev \
    qt6-base-dev qt6-base-private-dev qt6-tools-dev qt6-l10n-tools
ARG TAG=release-5.3.1
ARG COMMIT=f3cfbccd42dc07e7aa174b525f6d6dfd2d0595a0
RUN git clone --depth 1 -b ${TAG} https://github.com/qbittorrent/qBittorrent /src \
    && test "$(git -C /src rev-parse HEAD)" = "${COMMIT}"
RUN cmake -S /src -B /build -G Ninja -DCMAKE_BUILD_TYPE=Release -DGUI=OFF \
      -DCMAKE_INSTALL_PREFIX=/opt/qbt \
    && cmake --build /build && cmake --install /build

FROM docker.io/library/debian:trixie
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates curl python3 libtorrent-rasterbar2.0t64 \
    libqt6core6t64 libqt6network6 libqt6sql6 libqt6sql6-sqlite libqt6xml6 \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /opt/qbt /opt/qbt
ENV PATH=/opt/qbt/bin:$PATH
ENTRYPOINT ["qbittorrent-nox"]
