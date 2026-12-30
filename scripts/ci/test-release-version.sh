#!/usr/bin/env bash
# Versions of releases, and one version in all parts.
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"
fail() { echo "[version][FAIL] $*" >&2; exit 1; }

base="$(wbeam_version_base "$ROOT_DIR")"
[[ "$(wbeam_version "v$base")" == "$base" ]] || fail "stable tag"
[[ "$(wbeam_version "v$base-rc.2")" == "$base-rc.2" ]] || fail "rc tag"
for tag in "$base" v9.9.9 "v$base-rc" "v$base-rc.1.x"; do
  if wbeam_version "$tag" 2>/dev/null; then fail "$tag was accepted"; fi
done

previous=0
for version in 0.1.9 0.2.0-alpha.0 0.2.0-alpha.1 0.2.0-beta.1 0.2.0-beta.12 0.2.0-rc.1 0.2.0 0.2.1 0.10.0-rc.1 1.0.0; do
  code="$(wbeam_version_code "$version")"
  (( code > previous )) || fail "$version has the code $code, not above $previous"
  previous="$code"
done

grep -Fq "\"version\": \"$base\"" "$ROOT_DIR/desktop/apps/desktop-tauri/package.json" || fail package.json
grep -Fq "\"version\": \"$base\"" "$ROOT_DIR/desktop/apps/desktop-tauri/src-tauri/tauri.conf.json" || fail tauri.conf.json
grep -Fxq "version = \"$base\"" "$ROOT_DIR/desktop/apps/desktop-tauri/src-tauri/Cargo.toml" || fail "the panel's Cargo.toml"
grep -Fxq "version = \"$base\"" "$ROOT_DIR/host/rust/Cargo.toml" || fail "the service's Cargo.toml"
echo "[version] $base in all parts, codes rise"
