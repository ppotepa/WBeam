#!/usr/bin/env bash
# Starts the service: run_wbeamd.sh [control port] [stream port]
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "$(readlink -f "${BASH_SOURCE[0]}")")/../.." && pwd)"
# shellcheck source=host/scripts/wbeam_config.sh
source "$ROOT_DIR/host/scripts/wbeam_config.sh"
wbeam_load_config "$ROOT_DIR"

control_port="${1:-${WBEAM_CONTROL_PORT:-5001}}"
stream_port="${2:-${WBEAM_STREAM_PORT:-5000}}"
args=(--control-port "$control_port" --stream-port "$stream_port" --root "$ROOT_DIR")
[[ -z "${WBEAM_LOCK_FILE:-}" ]] || args+=(--lock-file "$WBEAM_LOCK_FILE")
[[ -z "${WBEAM_RUST_LOG_DIR:-}" ]] || args+=(--log-dir "$WBEAM_RUST_LOG_DIR")

# A package has its programs in bin, a source checkout where Cargo puts them.
for daemon in "${WBEAM_DAEMON_BIN:-}" "$ROOT_DIR/bin/wbeamd-server" "$ROOT_DIR/host/rust/target/release/wbeamd-server"; do
  if [[ -n "$daemon" && -x "$daemon" ]]; then
    exec "$daemon" "${args[@]}"
  fi
done
echo "[wbeam] The service is not built yet. Run: ./waybeam host build" >&2
exit 1
