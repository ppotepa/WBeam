# Runs scripts/check.sh and signs the app: what GitHub's ubuntu-24.04 runner has of it.
FROM docker.io/library/ubuntu:24.04
ARG RUST_VERSION
ENV DEBIAN_FRONTEND=noninteractive LANG=C.UTF-8 \
    RUSTUP_HOME=/opt/rustup ANDROID_HOME=/opt/android JAVA_HOME=/usr/lib/jvm/java-17-openjdk-amd64
RUN apt-get update && apt-get install -y --no-install-recommends \
      build-essential ca-certificates curl git jq unzip xz-utils python3 procps iproute2 file gnupg \
      openjdk-17-jdk-headless rpm cpio desktop-file-utils dpkg-dev apt-utils createrepo-c \
      pkg-config libdbus-1-dev libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev \
      gstreamer1.0-tools gstreamer1.0-plugins-base gstreamer1.0-plugins-bad gstreamer1.0-plugins-ugly \
      libwebkit2gtk-4.1-dev libgtk-3-dev libsoup-3.0-dev \
    && rm -rf /var/lib/apt/lists/*
COPY --from=docker.io/library/node:22-bookworm-slim /usr/local /usr/local
RUN curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
      | CARGO_HOME=/opt/cargo sh -s -- -y --no-modify-path --profile minimal --default-toolchain "$RUST_VERSION"
# This accepts Google's licences for the build tools of the app.
RUN curl -fsSLo /tmp/tools.zip https://dl.google.com/android/repository/commandlinetools-linux-14742923_latest.zip \
    && unzip -q /tmp/tools.zip -d /tmp/tools && mkdir -p $ANDROID_HOME/cmdline-tools \
    && mv /tmp/tools/cmdline-tools $ANDROID_HOME/cmdline-tools/latest && rm /tmp/tools.zip \
    && (yes || true) | $ANDROID_HOME/cmdline-tools/latest/bin/sdkmanager --licenses > /dev/null \
    && $ANDROID_HOME/cmdline-tools/latest/bin/sdkmanager 'platforms;android-35' 'build-tools;35.0.0' > /dev/null
# The tests look at the rights of files, which root would hide.
RUN userdel -r ubuntu 2>/dev/null; useradd -m -u 1000 ci
ENV PATH=/opt/cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
USER ci
WORKDIR /src
