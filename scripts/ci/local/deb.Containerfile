# Builds the DEB on the oldest system that it is for.
FROM docker.io/library/debian:12
ARG RUST_VERSION
ENV DEBIAN_FRONTEND=noninteractive LANG=C.UTF-8 RUSTUP_HOME=/opt/rustup
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl git build-essential pkg-config python3 dpkg-dev \
      libdbus-1-dev libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev \
    && rm -rf /var/lib/apt/lists/*
COPY --from=docker.io/library/node:22-bookworm-slim /usr/local /usr/local
RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
      | CARGO_HOME=/opt/cargo sh -s -- -y --no-modify-path --profile minimal --default-toolchain "$RUST_VERSION"
ENV PATH=/opt/cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
WORKDIR /src
