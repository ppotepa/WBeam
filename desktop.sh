#!/usr/bin/env bash
# Builds the panel if it changed and opens it: desktop.sh [--release | --dev | --build] [arguments of the panel]
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$(readlink -f "${BASH_SOURCE[0]}")")" && pwd)"
PANEL_DIR="$ROOT_DIR/desktop/apps/desktop-tauri"
export WBEAM_ROOT="$ROOT_DIR"
# Where rustup puts cargo: a terminal that was open during its installation does not know it yet.
command -v cargo >/dev/null 2>&1 || PATH="$PATH:$HOME/.cargo/bin"

mode=release
case "${1:-}" in
  --release) shift ;;
  --dev) mode=dev; shift ;;
  --build) mode=build; shift ;;
  -h|--help) sed -n 2p "$0" | cut -c3-; exit 0 ;;
esac

if [[ "$mode" != build && -z "${WAYLAND_DISPLAY:-}${DISPLAY:-}" ]]; then
  echo "[desktop] There is no desktop here. Run this in a terminal of your desktop session, not over ssh." >&2
  exit 1
fi

need_node() {
  local major
  major="$(node -p 'process.versions.node.split(".")[0]' 2>/dev/null || echo 0)"
  (( major >= 18 )) && return 0
  echo "[desktop] Node.js 18 or newer is needed to build the panel. Yours: $(node -v 2>/dev/null || echo none)." >&2
  exit 1
}

cd "$PANEL_DIR"
if [[ "$mode" == dev ]]; then
  need_node
  [[ -d node_modules ]] || npm ci
  exec npm run tauri dev -- -- -- "$@"
fi

panel="$PANEL_DIR/src-tauri/target/release/wbeam-desktop-tauri"
# At login there is no time and no terminal for a build.
if [[ "$mode" == build || ! -x "$panel" || " $* " != *' --hidden '* ]]; then
  need_node
  # npm says nothing for a long while.
  [[ -x "$panel" ]] || echo "[desktop] Building the panel. The first time takes several minutes."
  if [[ ! -d node_modules || package-lock.json -nt node_modules ]]; then npm ci; fi
  if [[ ! -f dist/index.html || -n "$(find src index.html package-lock.json vite.config.* -newer dist/index.html -print -quit)" ]]; then
    npm run build
  fi
  # Without this feature the app looks for its page on the development server.
  cargo build --release --features tauri/custom-protocol --manifest-path src-tauri/Cargo.toml
fi
[[ "$mode" != build ]] || exit 0
exec "$panel" "$@"
