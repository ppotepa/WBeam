#!/usr/bin/env bash
# Does the picture hold for hours and under rough treatment? See endurance.py.
#   try-endurance.sh ROOT [MINUTES]     as root in a container with GNOME,
#                                       pipewire, python3-gi (gtk3), iproute and
#                                       iproute-tc, started with --cap-add NET_ADMIN
# WBEAM_TEST_STEPS=plain,turn takes only these steps.
set -Eeuo pipefail
trap 'echo "[endurance][FAIL] line $LINENO" >&2; tail -n 25 /tmp/picture/{service,shell}.log >&2 2>/dev/null || true' ERR
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(realpath "${1:?the directory of WayBeam}")"
minutes="${2:-20}"
desktop=gnome
. "$here/desktop.sh"

export WBEAM_TEST_CAPS=+net_admin
as_tester "$@"
with_session_bus "$@"

trap 'kill $(jobs -p) 2>/dev/null || true' EXIT
start_desktop
add_speakers
choose_sink speakers
add_keyboard
write_session 5000 1
write_session 5002 2
gst-launch-1.0 -q audiotestsrc num-buffers=50 samplesperbuffer=960 volume=0.5 \
  ! audio/x-raw,rate=48000,channels=2,format=S16LE ! wavenc ! filesink location="$log/t-tone.wav"
# The service starts and ends there, to be restarted.
export WBEAM_ROOT="$root"
PYTHONDONTWRITEBYTECODE=1 python3 -u "$here/endurance.py" "$root" "$minutes"
