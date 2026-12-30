#!/usr/bin/env bash
# What the driver check finds, with stand-ins for the kernel.
# No kernel/package changes, physical EVDI devices or elevated privileges.
set -Eeuo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
source "$ROOT_DIR/scripts/virtual-deps-check.sh"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/mock-bin" "$tmp/sys/evdi.7/drm/card7" "$tmp/dri" "$tmp/config"
ln -s /dev/null "$tmp/dri/card7"
# A physical card0 alone must never satisfy EVDI detection.
ln -s /dev/null "$tmp/dri/card0"
[[ "$(evdi_find_drm_devices "$tmp/sys" "$tmp/dri")" == "$tmp/dri/card7" ]]
rm "$tmp/dri/card7"
if evdi_find_drm_devices "$tmp/sys" "$tmp/dri"; then
  echo '[evdi][FAIL] physical card0 was accepted as EVDI' >&2
  exit 1
fi
ln -s /dev/null "$tmp/dri/card7"

cat > "$tmp/mock-bin/uname" <<'MOCK'
#!/bin/sh
if [ "${1:-}" = -s ]; then printf 'Linux\n'; else printf '999.0.0-wbeam-fixture\n'; fi
MOCK
cat > "$tmp/mock-bin/modinfo" <<'MOCK'
#!/bin/sh
exit "${WBEAM_TEST_MODINFO_CODE:-0}"
MOCK
cat > "$tmp/mock-bin/lsmod" <<'MOCK'
#!/bin/sh
if [ "${WBEAM_TEST_LOADED:-1}" = 1 ]; then printf 'evdi 20480 0\n'; fi
MOCK
chmod +x "$tmp/mock-bin/"*
export PATH="$tmp/mock-bin:$PATH"
export XDG_CONFIG_HOME="$tmp/config"

# Simulate sysfs enumeration and permissions at the OS boundary. The real
# discovery function was tested above with an EVDI sysfs tree and a character node.
evdi_find_drm_devices() {
  if [[ "${WBEAM_TEST_DRM_PRESENT:-1}" == 1 ]]; then printf '/dev/null\n'; fi
}
evdi_device_accessible() {
  [[ "${WBEAM_TEST_DRM_ACCESS:-1}" == 1 && -r "$1" && -w "$1" ]]
}

assert_failure() {
  local expected="$1" result status=0
  result="$(virtual_deps_main --json --backend evdi)" || status=$?
  [[ "$status" -eq 1 ]] || { printf '[evdi][FAIL] expected exit 1, got %s: %s\n' "$status" "$result" >&2; exit 1; }
  jq -e --arg expected "$expected" '.ok == false and (.missing | index($expected) != null)' <<<"$result" >/dev/null || {
    printf '[evdi][FAIL] missing diagnostic %s: %s\n' "$expected" "$result" >&2
    exit 1
  }
}

evdi_find_runtime_library() { [[ "${WBEAM_TEST_LIBRARY:-1}" == 1 ]] && echo /usr/lib64/libevdi.so.1; }

virtual_deps_main --json --backend evdi | jq -e '.ok == true and (.missing | length) == 0' >/dev/null
WBEAM_TEST_LIBRARY=0 assert_failure libevdi-runtime-library
WBEAM_TEST_DRM_PRESENT=0 assert_failure evdi-drm-device
WBEAM_TEST_DRM_ACCESS=0 assert_failure evdi-drm-access

# A loaded module remains usable even if its on-disk package is temporarily
# absent; a historical DKMS error must not invalidate this runtime state.
(
  printf 'error: stale build failure\n' > "$tmp/stale-make.log"
  evdi_find_build_log() { printf '%s\n' "$tmp/stale-make.log"; }
  result="$(WBEAM_TEST_MODINFO_CODE=1 virtual_deps_main --json --backend evdi)"
  jq -e '.ok == true and (.missing | length) == 0' <<<"$result" >/dev/null
)
WBEAM_TEST_LOADED=0 assert_failure evdi-module-loaded
status=0
result="$(WBEAM_TEST_LOADED=0 virtual_deps_main --json --backend evdi)" || status=$?
jq -e '[.missing[] | select(startswith("kernel-headers-for-"))] | length == 0' <<<"$result" >/dev/null
WBEAM_TEST_LOADED=0 WBEAM_TEST_MODINFO_CODE=1 assert_failure evdi-kernel-module
status=0
result="$(WBEAM_TEST_LOADED=0 WBEAM_TEST_MODINFO_CODE=1 virtual_deps_main --json --backend evdi)" || status=$?
jq -e '[.missing[] | select(startswith("kernel-headers-for-"))] | length == 1' <<<"$result" >/dev/null

echo '[evdi][PASS]'
