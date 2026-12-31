# Builds the RPM on the oldest system that it is for.
FROM registry.fedoraproject.org/fedora:43
ARG RUST_VERSION
ENV LANG=C.UTF-8 RUSTUP_HOME=/opt/rustup
RUN dnf -y --setopt=fastestmirror=1 --setopt=minrate=300k --setopt=timeout=15 install ca-certificates curl git gcc gcc-c++ make pkgconf-pkg-config python3 rpm-build tar gzip xz \
      dbus-devel gstreamer1-devel gstreamer1-plugins-base-devel webkit2gtk4.1-devel gtk3-devel libsoup3-devel \
    && dnf clean all
COPY --from=docker.io/library/node:22-bookworm-slim /usr/local /usr/local
RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
      | CARGO_HOME=/opt/cargo sh -s -- -y --no-modify-path --profile minimal --default-toolchain "$RUST_VERSION"
ENV PATH=/opt/cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
WORKDIR /src
