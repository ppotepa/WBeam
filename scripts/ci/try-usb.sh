#!/usr/bin/env bash
# The cable without USB debugging, without a cable: a pretend device on a virtual
# USB port (usb_device.py), the real service, and pictures-like data through the
# tunnel next to the direct way.
#   try-usb.sh ROOT     as root; ROOT is a checkout with a built wbeamd-server or
#                       /usr/lib/waybeam. Needs the kernel modules dummy_hcd and usb_f_fs.
set -Eeuo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(realpath "${1:?the directory of WayBeam}")"
server="${WBEAM_SERVER_BIN:-$root/bin/wbeamd-server}"
[[ -x "$server" ]] || server="$root/host/rust/target/release/wbeamd-server"
[[ "$(id -u)" == 0 ]] || { echo "[usb] run this as root" >&2; exit 1; }

control=5201 stream=5200
work="$(mktemp -d)"
rule=/etc/udev/rules.d/70-wbeam-cable.rules
had_rule=0; [[ -e "$rule" ]] && had_rule=1
had_dummy=0; [[ -d /sys/module/dummy_hcd ]] && had_dummy=1
service="" device=""

stop_service() { [[ -z "$service" ]] || { kill -INT "$service" 2>/dev/null || true; wait "$service" || true; service=""; }; }
stop_device() { [[ -z "$device" ]] || { kill -INT "$device" 2>/dev/null || true; wait "$device" || true; device=""; }; }
cleanup() {
  stop_device
  stop_service
  if [[ "$had_rule" == 0 ]]; then rm -f "$rule"; udevadm control --reload-rules || true; fi
  [[ "$had_dummy" == 1 ]] || modprobe -r dummy_hcd 2>/dev/null || true
  rm -rf "$work" /run/usb-device-key
}
trap cleanup EXIT
trap 'echo "[usb][FAIL] line $LINENO" >&2; tail -n 20 "$work"/*.log "$work"/logs/* >&2 2>/dev/null || true' ERR

until_true() { local i; for ((i = 0; i < ${tries:-100}; i++)); do "$@" && return 0; sleep 0.2; done; echo "[usb] waited in vain: $*" >&2; return 1; }
ask() { curl -sS --fail-with-body --noproxy '*' -H @"$work/wbeam-api-header" "$@"; }
api="http://127.0.0.1:$control/v1"
devices() { ask "$api/usb-devices"; }
is() { devices | grep -q "\"state\":\"$1\""; }
in_state() { ask "$api/status?serial=usb:TESTPAD1&stream_port=$stream" | grep -q "\"state\":\"$1\""; }
start_stream() {
  ask -X POST "$api/start?serial=usb:TESTPAD1&stream_port=$stream&display_mode=virtual_monitor" > "$work/start.json"
  until_true in_state STREAMING
}

printf '#!/bin/sh\nexec python3 -I "%s" "$@"\n' "$here/usb_pictures.py" > "$work/streamer"
chmod +x "$work/streamer"

start_service() {
  env XDG_RUNTIME_DIR="$work" XDG_CONFIG_HOME="$work/config" XDG_STATE_HOME="$work/state" XDG_DATA_HOME="$work/data" \
    XDG_SESSION_TYPE=wayland XDG_CURRENT_DESKTOP=GNOME WBEAM_RUST_STREAMER_BIN="$work/streamer" \
    "$server" --control-port "$control" --stream-port "$stream" --root "$work" \
    --lock-file "$work/lock" --log-dir "$work/logs" >> "$work/service.log" 2>&1 &
  service=$!
  until_true healthy
}
healthy() { curl -fsS "$api/health" > /dev/null 2>&1; }

# The rule that the packages install.
if [[ "$had_rule" == 0 ]]; then
  install -m 0644 "$here/../../config/70-wbeam-cable.rules" "$rule"
  udevadm control --reload-rules
fi

start_service
python3 -I -u "$here/usb_device.py" 1600 2560 > "$work/device.log" 2>&1 &
device=$!
until_true is available
echo "[usb] found: $(devices)"

ask -X POST "$api/usb-connect?id=usb:TESTPAD1" > /dev/null
until_true is ready
echo "[usb] switched: $(devices)"
udevadm settle
for node in /sys/bus/usb/devices/*; do
  [[ "$(cat "$node/idVendor" 2>/dev/null)" == 18d1 ]] || continue
  udevadm info -q property "$node" | grep -q '^CURRENT_TAGS=.*:uaccess:'
  echo "[usb] the udev rule gives the user at the computer the accessory"
done

key=00112233445566778899aabbccddeeff
(umask 077; printf '%s\n' display_id=1 key=$key touch=1 clipboard=0 audio=0 > "$work/wbeam-session-$stream")
start_stream
until_true grep -q "goes to the computer's $control" "$work/device.log"
[[ "$(cat /run/usb-device-key)" == "$key" ]]
echo "[usb] streaming"

# The device asks with what is derived from the key of its session, through the cable.
token="$(python3 -I -c 'import hmac, sys; print(hmac.new(sys.argv[1].encode(), b"api", "sha256").hexdigest()[:32])' "$key")"
curl -fsS --noproxy '*' -H "Authorization: Bearer $token" \
  "http://127.0.0.1:$((control + 1000))/v1/status?serial=usb:TESTPAD1&stream_port=$stream" | grep -q STREAMING
python3 -I "$here/usb_pictures.py" measure "$stream" "$((stream + 1000))"

# A service that starts anew asks the accessory again.
stop_service
start_service
until_true is ready
echo "[usb] ready again after a restart of the service"

start_stream
ask -X POST "$api/stop?serial=usb:TESTPAD1&stream_port=$stream" > /dev/null
tries=25 until_true grep -q '"end": true' "$work/device.log"
echo "[usb] stop reached the device"

start_stream
began=$SECONDS
stop_device
tries=200 until_true in_state IDLE
echo "[usb] the stream ended $((SECONDS - began)) s after the cable was out"
[[ "$(devices)" == '{"devices":[]}' ]]
echo "[usb][PASS]"
