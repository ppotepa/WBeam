#!/usr/bin/env bash
# All tests of WayBeam, as on GitHub: scripts/check.sh [scripts] [panel] [host] [native] [app]
# Without names it runs all of them. Needs the packages of docs/DEVELOPMENT.md.
set -Eeuo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PANEL="$ROOT_DIR/desktop/apps/desktop-tauri"
cd "$ROOT_DIR"

check_scripts() {
  local test
  bash scripts/ci/check-shell-syntax.sh
  for test in scripts/ci/test-*.sh; do bash "$test"; done
}

check_panel() { (cd "$PANEL" && npm ci && npm test && npm run build); }
check_host() { cargo test --locked --manifest-path host/rust/Cargo.toml --workspace; }
check_native() { cargo test --locked --manifest-path "$PANEL/src-tauri/Cargo.toml"; }
# Lint finds what the tests cannot, such as a call that Android 5 does not have.
check_app() { (cd android && bash ./gradlew --no-daemon :app:testDebugUnitTest :app:assembleDebug :app:lintDebug); }

[[ $# -gt 0 ]] || set -- scripts panel host native app
for part in "$@"; do
  declare -F "check_$part" >/dev/null || { echo "There is no check '$part'" >&2; exit 2; }
done
for part in "$@"; do
  echo "== $part"
  "check_$part"
done
echo "== all passed: $*"
