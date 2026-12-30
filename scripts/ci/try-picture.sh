#!/usr/bin/env bash
# Extends a real desktop without a screen or a device: the service adds a
# display, a stand-in for the app shows it and touches it.
#   try-picture.sh ROOT [gnome|kde|sway]  as root in a container with that desktop,
#                                       pipewire with its tools, wl-clipboard and python3-gi (gtk3)
# ROOT is /usr/lib/waybeam or a checkout with built programs. KDE also needs a
# render device; without a graphics card "modprobe vgem" on the computer makes one.
# WBEAM_TEST_LINK=none|10mbit|gaps measures the data rate instead, see measure_rate.sh
# (the container needs --cap-add NET_ADMIN, iproute and iproute-tc).
# WBEAM_TEST_RELAY=PORT puts a program that buffers like adb between the two.
set -Eeuo pipefail
trap 'echo "[picture][FAIL] line $LINENO" >&2; tail -n ${WBEAM_TEST_LINES:-25} /tmp/picture/{service,shell,window}.log ~/.local/state/wbeam/logs/* >&2 2>/dev/null || true' ERR
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(realpath "${1:?the directory of WayBeam}")"
desktop="${2:-gnome}"
link="${WBEAM_TEST_LINK:-}"

. "$here/desktop.sh"

if [[ "$(id -u)" == 0 && -n "$link" ]]; then
  # Full packets of a real network, and only what leaves the stream's port is slowed.
  ip link set dev lo mtu 1500 gso_max_size 1500 gso_max_segs 1
  tc qdisc add dev lo root handle 1: prio bands 4 priomap 1 2 2 2 1 2 0 0 1 1 1 1 1 1 1 1
  tc filter add dev lo parent 1: protocol ip u32 match ip sport "${WBEAM_TEST_RELAY:-5000}" 0xffff flowid 1:4
  export WBEAM_TEST_CAPS=+net_admin
fi
as_tester "$@"
with_session_bus "$@"

trap 'kill $(jobs -p) 2>/dev/null || true' EXIT
start_desktop
start_service
main_screen=0
if [[ "$desktop" == kde ]]; then
  # The user wants it as the main screen, and had it left of the other one.
  main_screen=1
  mkdir -p ~/.local/state/wbeam && echo -1600,0 > ~/.local/state/wbeam/kde-display-1
fi
write_session 5000 1

# A streamer of before left the sound on its own sink.
add_speakers
choose_sink wbeam-sink-9
mkdir -p ~/.local/state/wbeam && printf '{ "name": "speakers" }' > ~/.local/state/wbeam/default-sink
for sound in silence:0 tone:0.5; do
  gst-launch-1.0 -q audiotestsrc num-buffers=100 samplesperbuffer=960 volume="${sound#*:}" \
    ! audio/x-raw,rate=48000,channels=2,format=S16LE ! wavenc ! filesink location="$log/${sound%:*}.wav"
done
# What was copied before the start stays on the computer.
add_keyboard
timeout 10 wl-copy "copied before"
session="serial=TESTPAD1&stream_port=5000"
# On Sway the service chooses its way by itself.
backend=$desktop
[[ "$desktop" != sway ]] || backend=auto
start_stream() {
  ask -X POST "http://127.0.0.1:5001/v1/start?$session&capture_backend=$backend&display_mode=virtual_monitor" \
    -H 'Content-Type: application/json' -d "{\"encoder\":\"h264\",\"size\":\"${WBEAM_TEST_SIZE:-1600x1000}\",\"fps\":60${WBEAM_TEST_BITRATE:+,\"bitrate_kbps\":$WBEAM_TEST_BITRATE}}" \
    > $log/start.json || { cat $log/start.json; false; }
}
start_stream
if [[ -n "$link" ]]; then . "$here/measure_rate.sh"; exit 0; fi
until_true eval '[[ "$(default_sink)" == speakers ]]'

# Somebody without the key gets no picture and does not disturb the real app.
if python3 "$here/picture_client.py" 5000 ffffffffffffffffffffffffffffffff 3 > $log/stranger.json; then false; fi
typing=()
# A key of a keyboard and a letter of an on-screen one.
[[ "$desktop" != sway ]] || typing=(--press 28 --text ż)
python3 "$here/picture_client.py" 5000 $key 12 --touch 0.25 0.75 --copy "from the device" "${typing[@]}" \
  --series $log/series.txt > $log/client.json &
client=$!
until_true eval '[[ "$(displays)" == 2 ]]'
if [[ "$desktop" == kde ]]; then
  placed() {
    kscreen-doctor -j | python3 -c 'import json, sys
ours, other = sorted(json.load(sys.stdin)["outputs"], key=lambda o: o["name"] != "Virtual-waybeam-1")
print("priority", ours["priority"], "left of the screen by", other["pos"]["x"] - ours["pos"]["x"], file=sys.stderr)
sys.exit(not (ours["priority"] == 1 and other["pos"]["x"] - ours["pos"]["x"] == 1600))' 2> $log/placed.txt
  }
  until_true placed || { cat $log/placed.txt >&2; false; }
  cat $log/placed.txt
fi
python3 -W ignore "$here/touch_window.py" 11 > $log/window.txt 2> $log/window.log &
# Two seconds of silence and two of a tone, into whatever is the default.
until_true eval '[[ "$(default_sink)" == wbeam-sink-1 ]]'
pw-play "$log/silence.wav"
pw-play "$log/tone.wav"
timeout 10 wl-copy "from the computer"
wait $client
cat $log/client.json
python3 - $log/client.json $log/series.txt <<'PY'
import json, sys
seen = json.load(open(sys.argv[1]))
assert seen["size"] == [1600, 1000], seen["size"]
assert seen["starts_with_keyframe"], "the first frame has to be complete"
assert {"input", "proof"} <= set(seen["offers"]), seen["offers"]
# A screen sends only what changes, and a desktop that draws without a graphics
# card draws few pictures: they have to keep coming, not to be many.
each_second = [json.loads(line)[1] for line in open(sys.argv[2])]
assert sum(frames > 0 for frames in each_second) >= 9, f"pictures in each second: {each_second}"
assert "audio" in seen["offers"], seen["offers"]
# The tone and its tail, at 50 packets a second, and nothing of the silence.
assert 90 <= seen["audio"] <= 130, f"{seen['audio']} sound packets for 2 s of tone"
assert seen["loudest"] > 5000, f"the tone arrived as {seen['loudest']}"
assert "clipboard" in seen["offers"], seen["offers"]
# Not what was copied before, and not the device's own text back.
assert seen["clipboard"] == ["from the computer"], seen["clipboard"]
PY
cat $log/window.txt
if [[ "$desktop" == sway ]]; then
  # Sway has no touch screen to offer: a tap is a click.
  grep -q '^button-1 0.25 0.75$' $log/window.txt
  grep -q '^key Return$' $log/window.txt
  grep -q '^key zabovedot$' $log/window.txt
else
  grep -q '^touch-begin 0.25 0.75$' $log/window.txt
  grep -q '^touch-end' $log/window.txt
fi
pasted="$(timeout 10 wl-paste --no-newline)"
[[ "$pasted" == "from the device" ]] || { echo "[picture] the desktop pastes: $pasted" >&2; false; }

ask -X POST "http://127.0.0.1:5001/v1/stop?$session" > /dev/null
until_true eval '[[ "$(default_sink)" == speakers ]]'
until_true eval '[[ "$(displays)" == 1 ]]'

if [[ "$desktop" == sway ]]; then
  # A turned device gets a display of its new shape.
  start_stream
  python3 "$here/picture_client.py" 5000 $key 6 --view 1000 1600 > $log/turn.json
  python3 "$here/picture_client.py" 5000 $key 6 > $log/turned.json
  grep -q '"size": \[1000, 1600\]' $log/turned.json || { cat $log/turn.json $log/turned.json; false; }
  until_true eval '[[ "$(displays)" == 2 ]]'
  # The display of a streamer that was killed goes with the next one.
  pkill -9 -x wbeamd-streamer
  sleep 3
  start_stream
  python3 "$here/picture_client.py" 5000 $key 6 > $log/again.json
  [[ "$(displays)" == 2 ]] || { echo "[picture] displays after a crash: $(displays)" >&2; false; }
  ask -X POST "http://127.0.0.1:5001/v1/stop?$session" > /dev/null
  until_true eval '[[ "$(displays)" == 1 ]]'
  grep -h 'removing the display' ~/.local/state/wbeam/logs/wbeamd-rust.log.* | cut -d' ' -f2-
fi
echo "[picture][PASS] $(. /etc/os-release && echo "$PRETTY_NAME"), $desktop"
