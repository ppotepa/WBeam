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
# A stand-in adb: it knows no device until the pass with a scale, at the end.
mkdir -p "$log/bin" "$log/adb"
cp "$here/panel_adb.py" "$log/bin/adb"
chmod 755 "$log/bin/adb"
export PATH="$log/bin:$PATH" WBEAM_FAKE_ADB="$log/adb"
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
# A device with a size of text of its own: the new display takes it over, beside a
# main screen of another scale, and touches, the pen, the mouse and the pointer in
# the picture still hit.
ours() { python3 "$here/screens.py" ours; }
# GNOME offers only some scales: the largest of them that is not above the wanted one.
at_scale() { python3 -c 'import sys; is_, wanted = map(float, sys.argv[1:]); sys.exit(not 0.9 * wanted <= is_ <= wanted + 0.01)' "$(ours)" "$1"; }
start_scaled() {
  start_stream
  rm -f $log/picture.h264
  python3 "$here/picture_client.py" 5000 $key 12 --touch 0.25 0.75 --pen 0.8 0.2 --click 0.6 0.3 \
    --save $log/picture.h264 > $log/scaled.json &
  client=$!
  until_true eval '[[ "$(displays)" == 2 ]]'
  until_true at_scale "$1" || { echo "[picture] the scale is $(ours), wanted $1" >&2; false; }
}
stop_scaled() {
  ask -X POST "http://127.0.0.1:5001/v1/stop?$session" > /dev/null
  until_true eval '[[ "$(displays)" == 1 ]]'
}
main_scale=1.5
[[ "$desktop" != gnome ]] || main_scale=1.25
python3 "$here/screens.py" main $main_scale > /dev/null
printf 'TESTPAD1\tdevice\n' > $log/adb/devices
for scale in ${WBEAM_TEST_SCALES:-1.75}; do
  # Android's density for that scale, on a screen as large as the picture.
  echo "1600x1000 $(python3 -c "print(round(160 * $scale))")" > $log/adb/screen
  start_scaled $scale
  python3 -W ignore "$here/touch_window.py" 11 > $log/window.txt 2> $log/window.log &
  window=$!
  wait $client
  wait $window
  # To watch that a size of text does not make the start slower.
  echo "[picture] first picture after $(python3 -c 'import json, sys; print(json.load(open(sys.argv[1]))["first_ms"])' $log/scaled.json) ms"
  # The last picture, as the device sees it.
  gst-launch-1.0 -q filesrc location=$log/picture.h264 ! h264parse ! decodebin ! videoconvert \
    ! video/x-raw,format=RGB ! multifilesink location=$log/picture.rgb
  [[ -z "${WBEAM_TEST_PICTURES:-}" ]] || cp $log/picture.rgb "$WBEAM_TEST_PICTURES/scale-$scale.rgb"
  echo "[picture] scale $(ours) beside $(python3 "$here/screens.py" main): $(tr '\n' ';' < $log/window.txt)"
  python3 - $desktop "$(ours)" $log/window.txt $log/picture.rgb <<'PY'
import sys
desktop, scale = sys.argv[1], float(sys.argv[2])
lines = [line.split() for line in open(sys.argv[3])]
window = [int(side) for side in [line for line in lines if line[0] == "window"][-1][1:]]
assert abs(window[0] * scale - 1600) < 4 and abs(window[1] * scale - 1000) < 4, f"a window of {window}"
def hit(name, x, y):
    return any(line[0] == name and abs(float(line[1]) - x) < 0.004 and abs(float(line[2]) - y) < 0.004
               for line in lines if len(line) == 3)
# Sway has no touch screen. A pen without a tablet of its own is the mouse.
assert hit("button-1" if desktop == "sway" else "touch-begin", 0.25, 0.75), "the touch missed"
assert hit("button-1", 0.8, 0.2), "the pen missed"
assert hit("button-1", 0.6, 0.3), "the mouse missed"
# The pointer: what is not background around it starts at its tip.
picture = open(sys.argv[4], "rb").read()[-1600 * 1000 * 3:]
def colour(x, y):
    return picture[(y * 1600 + x) * 3:(y * 1600 + x) * 3 + 3]
left, top = 960, 300
ground = colour(left - 60, top - 30)
drawn = [(x, y) for x in range(left - 40, left + 60) for y in range(top - 30, top + 60)
         if sum(abs(a - b) for a, b in zip(colour(x, y), ground)) > 90]
assert drawn, "no pointer in the picture"
tip = min(x for x, _ in drawn), min(y for _, y in drawn)
print(f"[picture] the pointer is drawn from {tip} on, moved to {(left, top)}")
assert abs(tip[0] - left) <= 4 * scale + 2 and abs(tip[1] - top) <= 4 * scale + 2, "the pointer is elsewhere"
PY
  stop_scaled
done
if [[ "$desktop" != sway ]]; then
  # What the user sets since then wins, also at the next start.
  start_scaled $scale
  python3 "$here/screens.py" ours 1.25 > /dev/null
  sleep 3
  kill $client
  stop_scaled
  # With the device turned; then with a picture of four fifths, which keeps the
  # user's proportion to the device's size of text.
  for next in 1600x1000:1.25 1000x1600:1.25 1280x800:1; do
    WBEAM_TEST_SIZE=${next%:*} start_scaled ${next#*:}
    echo "[picture] the user's 1.25 at a picture of ${next%:*}: $(ours)"
    kill $client
    stop_scaled
  done
fi
grep -h 'wbeam-display' ~/.local/state/wbeam/logs/wbeamd-rust.log.* | cut -d' ' -f2- || true
echo "[picture][PASS] $(. /etc/os-release && echo "$PRETTY_NAME"), $desktop"
