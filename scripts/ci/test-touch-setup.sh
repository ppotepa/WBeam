#!/usr/bin/env bash
# Check the touch permission setup with temporary files and mock commands.
set -Eeuo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/bin"
export WBEAM_TEST_COMMAND_LOG="$tmp/commands.log"
for command in modprobe udevadm setfacl; do
  printf '#!/bin/sh\necho "${0##*/} $*" >> "$WBEAM_TEST_COMMAND_LOG"\n' > "$tmp/bin/$command"
  chmod +x "$tmp/bin/$command"
done
printf '#!/bin/sh\necho "${WBEAM_TEST_UID:-0}"\n' > "$tmp/bin/id"
chmod +x "$tmp/bin/id"
export PATH="$tmp/bin:$PATH" WBEAM_TOUCH_CONFIG_ROOT="$tmp/etc"
setup="$ROOT_DIR/scripts/touch-setup.sh"
rule="$tmp/etc/udev/rules.d/70-wbeam-touch.rules"
fail() { echo "[touch-setup][FAIL] $*" >&2; exit 1; }

# A preview changes nothing and needs no rights.
WBEAM_TEST_UID=1000 bash "$setup" install --dry-run > "$tmp/dry-run.log"
[[ ! -e "$tmp/etc" && ! -e "$WBEAM_TEST_COMMAND_LOG" ]] || fail 'the preview changed something'
grep -Fq "write $rule" "$tmp/dry-run.log" || fail 'the preview does not show the rule'
if WBEAM_TEST_UID=1000 bash "$setup" install > "$tmp/user.log" 2>&1; then fail 'ran without rights'; fi
[[ ! -e "$tmp/etc" ]] || fail 'wrote files without rights'
if bash "$setup" > /dev/null 2>&1; then fail 'ran without an action'; fi

bash "$setup" install > /dev/null
grep -Fxq 'SUBSYSTEM=="misc", KERNEL=="uinput", TAG+="uaccess", OPTIONS+="static_node=uinput"' "$rule" \
  || fail 'the rule is wrong'
# Only the user at the computer, never everyone.
if grep -Eq 'MODE|GROUP' "$rule"; then fail 'the rule opens the device to others'; fi
grep -Fxq uinput "$tmp/etc/modules-load.d/wbeam-touch.conf" || fail 'the module is not loaded at boot'
grep -Fxq 'modprobe uinput' "$WBEAM_TEST_COMMAND_LOG" || fail 'the module is not loaded'
grep -Fxq 'udevadm trigger --action=change /sys/class/misc/uinput' "$WBEAM_TEST_COMMAND_LOG" \
  || fail 'the rule is not applied now'

bash "$setup" remove > /dev/null
[[ -z "$(find "$tmp/etc" -type f)" ]] || fail 'files are left after removal'
grep -Fxq 'setfacl -b /dev/uinput' "$WBEAM_TEST_COMMAND_LOG" || fail 'the permission stays after removal'
echo '[touch-setup][PASS] preview, rights, rule, boot and removal'
