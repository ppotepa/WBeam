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

# Whether another account listens where a request to the service arrives.
port_of_another_account() {
  local hex
  printf -v hex '%04X' "$1"
  { cat /proc/net/tcp /proc/net/tcp6 2>/dev/null || true; } | awk -v port="$hex" -v user="$(id -u)" '
    $4 == "0A" && $8 != user {
      split($2, local, ":")
      if (local[2] == port && (local[1] == "0100007F" || local[1] == "00000000" ||
          local[1] == "00000000000000000000000000000000" || local[1] == "0000000000000000FFFF00000100007F")) found = 1
    }
    END { exit !found }'
}
