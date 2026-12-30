#!/usr/bin/env bash
# Settings. The first one found counts: the environment, the user's
# ~/.config/wbeam/wbeam.conf, the defaults in config/wbeam.conf.

wbeam_config_apply_file() {
  local line key value
  [[ -r "$1" ]] || return 0
  while IFS= read -r line || [[ -n "$line" ]]; do
    [[ "$line" =~ ^[[:space:]]*(WBEAM_[A-Z0-9_]+)[[:space:]]*=[[:space:]]*(.*)$ ]] || continue
    key="${BASH_REMATCH[1]}"
    value="${BASH_REMATCH[2]}"
    value="${value%"${value##*[![:space:]]}"}"
    if [[ "$value" =~ ^\"(.*)\"$ || "$value" =~ ^\'(.*)\'$ ]]; then value="${BASH_REMATCH[1]}"; fi
    [[ -v "$key" ]] || export "$key=$value"
  done < "$1"
}

wbeam_load_config() {
  wbeam_config_apply_file "${XDG_CONFIG_HOME:-$HOME/.config}/wbeam/wbeam.conf"
  wbeam_config_apply_file "$1/config/wbeam.conf"
}

# Never from the user's file: an old copy there would name an old version.
wbeam_version_base() {
  sed -n -E 's/^WBEAM_VERSION_BASE=([0-9]+\.[0-9]+\.[0-9]+).*$/\1/p' "$1/config/wbeam.conf" | head -n 1
}
