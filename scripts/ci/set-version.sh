#!/usr/bin/env bash
# Writes the version of the next release into every part: set-version.sh 0.2.0
set -Eeuo pipefail
cd "${WBEAM_SOURCE_DIR:-$(dirname "${BASH_SOURCE[0]}")/../..}"
new="${1:-}"
[[ "$new" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "Give the version like this: set-version.sh 0.2.0" >&2; exit 2; }
panel=desktop/apps/desktop-tauri
sed -i "s/^WBEAM_VERSION_BASE=.*/WBEAM_VERSION_BASE=$new/" config/wbeam.conf
sed -i "s/^version = \".*\"$/version = \"$new\"/" host/rust/Cargo.toml "$panel/src-tauri/Cargo.toml"
# Only the head of these files names the version of WayBeam itself.
sed -i "1,12s/\"version\": \".*\"/\"version\": \"$new\"/" \
  "$panel/package.json" "$panel/package-lock.json" "$panel/src-tauri/tauri.conf.json"
# The release builds refuse a lock file that does not fit.
sed -i "/^name = \"wbeam/{n;s/^version = \".*\"$/version = \"$new\"/}" \
  host/rust/Cargo.lock "$panel/src-tauri/Cargo.lock"
