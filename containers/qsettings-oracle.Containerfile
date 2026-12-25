# Records QSettings behaviour into crates/mr-config/tests/corpus. See tests/oracles/qsettings.
FROM docker.io/library/debian:trixie
RUN apt-get update && apt-get install -y --no-install-recommends g++ cmake ninja-build qt6-base-dev qt6-l10n-tools
COPY tests/oracles/qsettings /src
RUN cmake -S /src -B /build -G Ninja && cmake --build /build
ENTRYPOINT ["/build/qsettings-oracle", "/corpus"]
