#!/usr/bin/env bash
# Check legacy setup migration and failure handling using temporary files/mocks.
set -Eeuo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
source "$ROOT_DIR/scripts/evdi-compat.sh"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/etc/udev/rules.d" "$tmp/bin" "$tmp/lib"
old_rule="$tmp/etc/udev/rules.d/50-evdi.rules"
cat > "$old_rule" <<'RULES'
# EVDI DRM device rule
KERNEL=="card[0-9]*", SUBSYSTEM=="drm", ATTRS{vendor}=="0x1d0f", MODE="0666"
# This administrator's unrelated rule must survive migration.
SUBSYSTEM=="usb", ATTR{idVendor}=="1234", MODE="0660"
RULES
cp "$old_rule" "$tmp/original.rules"
DRY_RUN=0 evdi_write_configuration "$tmp/etc"
cmp "$old_rule.wbeam-backup" "$tmp/original.rules"
! grep -Fq 'MODE="0666"' "$old_rule"
grep -Fq 'SUBSYSTEM=="usb", ATTR{idVendor}=="1234", MODE="0660"' "$old_rule"
grep -Fxq evdi "$tmp/etc/modules-load.d/wbeam-evdi.conf"
grep -Fxq 'options evdi initial_device_count=4' "$tmp/etc/modprobe.d/wbeam-evdi.conf"
grep -Fq 'KERNELS=="evdi*", GROUP="video", MODE="0660", TAG+="uaccess"' "$tmp/etc/udev/rules.d/70-wbeam-evdi.rules"
DRY_RUN=0 evdi_write_configuration "$tmp/etc"
cmp "$old_rule.wbeam-backup" "$tmp/original.rules"

echo '[evdi-setup][PASS]'
