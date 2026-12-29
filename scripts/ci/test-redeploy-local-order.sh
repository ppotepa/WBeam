#!/usr/bin/env bash
# redeploy-local replaces the user service only after the host build succeeded:
# a failed build must leave the running daemon and its unit in place.
set -Eeuo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
tree="$tmp/tree"
mkdir -p "$tree" "$tmp/bin" "$tmp/home/.config/systemd/user"
cp "$ROOT_DIR/redeploy-local" "$tree/redeploy-local"
cat > "$tree/wbeam" <<'MOCK'
#!/usr/bin/env bash
printf 'wbeam %s\n' "$*" >> "$WBEAM_TEST_LOG"
if [[ "$1 $2" == "host build" && "${WBEAM_TEST_BUILD_FAIL:-0}" == 1 ]]; then
  exit 1
fi
MOCK
cat > "$tmp/bin/systemctl" <<'MOCK'
#!/usr/bin/env bash
printf 'systemctl %s\n' "$*" >> "$WBEAM_TEST_LOG"
MOCK
chmod +x "$tree/redeploy-local" "$tree/wbeam" "$tmp/bin/systemctl"

export WBEAM_TEST_LOG="$tmp/calls.log"
unit="$tmp/home/.config/systemd/user/wbeam-daemon.service"
redeploy() {
  env HOME="$tmp/home" PATH="$tmp/bin:$PATH" WBEAM_BUILD_REV=test-rev "$@" \
    "$tree/redeploy-local" --no-android --no-desktop-build --no-desktop-start --no-auto-deps
}

# A failing build exits before anything stops or removes the service.
: > "$WBEAM_TEST_LOG"
printf '[Unit]\n' > "$unit"
status=0
redeploy WBEAM_TEST_BUILD_FAIL=1 > "$tmp/fail.log" 2>&1 || status=$?
[[ "$status" -ne 0 ]]
grep -Fxq 'wbeam host build' "$WBEAM_TEST_LOG"
! grep -Fq 'systemctl --user' "$WBEAM_TEST_LOG"
[[ -f "$unit" ]]

# A successful build replaces the service after it, not before.
: > "$WBEAM_TEST_LOG"
printf '[Unit]\n' > "$unit"
redeploy > "$tmp/ok.log" 2>&1
grep -Fq '[redeploy-local] DONE' "$tmp/ok.log"
[[ ! -e "$unit" ]]
build_line="$(grep -nFx 'wbeam host build' "$WBEAM_TEST_LOG" | cut -d: -f1)"
stop_line="$(grep -nF 'systemctl --user stop wbeam-daemon.service' "$WBEAM_TEST_LOG" | cut -d: -f1)"
[[ -n "$build_line" && -n "$stop_line" && "$build_line" -lt "$stop_line" ]]

echo '[redeploy-local][PASS] a failed build keeps the service; a successful build replaces it after the build'
