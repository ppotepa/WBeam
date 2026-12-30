#!/usr/bin/env bash
# Version and places for the release builds.
set -Eeuo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
DIST_DIR="${WBEAM_DIST_DIR:-$ROOT_DIR/dist}"
# shellcheck source=host/scripts/wbeam_config.sh
source "$ROOT_DIR/host/scripts/wbeam_config.sh"

# A tag names a release: v0.2.0, v0.2.0-beta.1. Anything else is a test build.
wbeam_version() {
  local tag="${1:-}" base
  base="$(wbeam_version_base "$ROOT_DIR")"
  if [[ -z "$tag" ]]; then
    printf '%s-alpha.0\n' "$base"
    return 0
  fi
  if [[ ! "$tag" =~ ^v([0-9]+\.[0-9]+\.[0-9]+)(-(alpha|beta|rc)\.[0-9]+)?$ ]]; then
    echo "[version] $tag is not a release tag like v0.2.0 or v0.2.0-beta.1" >&2
    return 2
  fi
  if [[ "${BASH_REMATCH[1]}" != "$base" ]]; then
    echo "[version] the tag $tag does not fit WBEAM_VERSION_BASE=$base in config/wbeam.conf" >&2
    return 2
  fi
  printf '%s\n' "${tag#v}"
}

# Android installs only a higher number over an app: 0.2.0-beta.1 < 0.2.0-rc.1 < 0.2.0.
wbeam_version_code() {
  local stage=99
  [[ "$1" =~ ^([0-9]+)\.([0-9]+)\.([0-9]+)(-(alpha|beta|rc)\.([0-9]+))?$ ]] || return 2
  case "${BASH_REMATCH[5]}" in
    alpha) stage=$((10#${BASH_REMATCH[6]})) ;;
    beta) stage=$((30 + 10#${BASH_REMATCH[6]})) ;;
    rc) stage=$((60 + 10#${BASH_REMATCH[6]})) ;;
  esac
  (( stage <= 99 )) || return 2
  printf '%d\n' $((10#${BASH_REMATCH[1]} * 1000000 + 10#${BASH_REMATCH[2]} * 10000 + 10#${BASH_REMATCH[3]} * 100 + stage))
}

WBEAM_VERSION="${WBEAM_VERSION:-$(wbeam_version "${WBEAM_TAG:-}")}"
export WBEAM_VERSION WBEAM_BUILD_REV="$WBEAM_VERSION"
mkdir -p "$DIST_DIR"
