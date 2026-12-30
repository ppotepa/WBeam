#!/usr/bin/env bash
# Versions of releases, and one version in all parts.
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"
fail() { echo "[version][FAIL] $*" >&2; exit 1; }

base="$(wbeam_version_base "$ROOT_DIR")"
[[ "$(wbeam_version "v$base")" == "$base" ]] || fail "stable tag"
[[ "$(wbeam_version "v$base-rc.2")" == "$base-rc.2" ]] || fail "rc tag"
# The numbers with a higher end would pass the next stage.
for tag in "$base" v9.9.9 "v$base-rc" "v$base-rc.1.x" "v$base-alpha.30" "v$base-beta.30" "v$base-rc.39"; do
  if wbeam_version "$tag" 2>/dev/null; then fail "$tag was accepted"; fi
done

previous=0
for version in 0.1.9 0.2.0-alpha.0 0.2.0-alpha.29 0.2.0-beta.0 0.2.0-beta.29 0.2.0-rc.0 0.2.0-rc.38 0.2.0 0.2.1 0.10.0-rc.1 1.0.0; do
  code="$(wbeam_version_code "$version")"
  (( code > previous )) || fail "$version has the code $code, not above $previous"
  previous="$code"
done

grep -Fq "\"version\": \"$base\"" "$ROOT_DIR/desktop/apps/desktop-tauri/package.json" || fail package.json
grep -Fq "\"version\": \"$base\"" "$ROOT_DIR/desktop/apps/desktop-tauri/src-tauri/tauri.conf.json" || fail tauri.conf.json
grep -Fxq "version = \"$base\"" "$ROOT_DIR/desktop/apps/desktop-tauri/src-tauri/Cargo.toml" || fail "the panel's Cargo.toml"
grep -Fxq "version = \"$base\"" "$ROOT_DIR/host/rust/Cargo.toml" || fail "the service's Cargo.toml"
# The script for the next release reaches every part.
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
panel=desktop/apps/desktop-tauri
files=(config/wbeam.conf host/rust/Cargo.toml host/rust/Cargo.lock "$panel/package.json" "$panel/package-lock.json"
  "$panel/src-tauri/tauri.conf.json" "$panel/src-tauri/Cargo.toml" "$panel/src-tauri/Cargo.lock")
for file in "${files[@]}"; do
  install -D -m 644 "$ROOT_DIR/$file" "$tmp/$file"
done
WBEAM_SOURCE_DIR="$tmp" bash "$ROOT_DIR/scripts/ci/set-version.sh" 77.0.1
for file in "${files[@]}"; do
  grep -q '77\.0\.1' "$tmp/$file" || fail "set-version.sh left $file"
  # Nothing but WayBeam's own version changes.
  if diff "$ROOT_DIR/$file" "$tmp/$file" | grep '^>' | grep -v '77\.0\.1'; then fail "set-version.sh changed more in $file"; fi
done
[[ "$(grep -c '77\.0\.1' "$tmp/host/rust/Cargo.lock")" == 5 ]] || fail "the service's lock file"
echo "[version] $base in all parts, codes rise"
