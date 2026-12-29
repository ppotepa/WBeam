#!/usr/bin/env bash
# Fedora setup dry runs with a fake dnf and a fake os-release. Nothing is installed.
set -Eeuo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/bin"
printf 'ID=fedora\nVERSION_ID=43\n' > "$tmp/os-release"
cat > "$tmp/bin/dnf" <<'MOCK'
#!/bin/sh
printf 'dnf %s\n' "$*" >> "$WBEAM_TEST_DNF_LOG"
MOCK
cat > "$tmp/bin/groups" <<'MOCK'
#!/bin/sh
printf '%s : users wheel\n' "$1"
MOCK
chmod +x "$tmp/bin/"*
export PATH="$tmp/bin:$PATH" WBEAM_OS_RELEASE_FILE="$tmp/os-release" WBEAM_TEST_DNF_LOG="$tmp/dnf.log"

# The base list is what the Fedora runtime needs: the GStreamer plugins that
# the RPM requires, PipeWire's GStreamer source and polkit for pkexec.
bash "$ROOT_DIR/scripts/fedora-setup.sh" --dry-run --yes --no-android-sdk > "$tmp/base.out"
for package in gstreamer1-plugins-base gstreamer1-plugins-bad-free pipewire-gstreamer polkit; do
  grep -Eq "DRY-RUN: sudo dnf install -y .* $package( |\$)" "$tmp/base.out"
done
echo '[fedora-setup][PASS] base dry run lists the runtime GStreamer, PipeWire and polkit packages'
