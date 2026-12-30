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

if [[ "$(id -u)" == 0 ]]; then
  # GNOME asks for a system bus, and takes this directory as a sign of systemd-logind.
  rm -rf /run/systemd/seats
  if [[ ! -S /run/dbus/system_bus_socket ]]; then mkdir -p /run/dbus && dbus-daemon --system --fork; fi
  if [[ "$desktop" == kde && ! -e /usr/share/applications/waybeam-streamer.desktop ]]; then
    sed "s#^Exec=.*#Exec=$root/bin/wbeamd-streamer#" "$here/../../config/waybeam-streamer.desktop" \
      > /usr/share/applications/waybeam-streamer.desktop
  fi
  id tester >/dev/null 2>&1 || useradd -m tester
  keep=()
  if [[ -n "$link" ]]; then
    # Full packets of a real network, and only what leaves the stream's port is slowed.
    ip link set dev lo mtu 1500 gso_max_size 1500 gso_max_segs 1
    tc qdisc add dev lo root handle 1: prio bands 4 priomap 1 2 2 2 1 2 0 0 1 1 1 1 1 1 1 1
    tc filter add dev lo parent 1: protocol ip u32 match ip sport "${WBEAM_TEST_RELAY:-5000}" 0xffff flowid 1:4
    keep=(--inh-caps +net_admin --ambient-caps +net_admin)
  fi
  exec setpriv --reuid tester --regid tester --init-groups "${keep[@]}" env HOME=/home/tester bash "$0" "$@"
fi
if [[ "${WBEAM_TEST_BUS:-0}" == 0 ]]; then
  rm -rf /tmp/picture; mkdir -m 700 /tmp/picture
  XDG_RUNTIME_DIR=/tmp/picture WBEAM_TEST_BUS=1 exec dbus-run-session -- bash "$0" "$@"
fi

log=/tmp/picture
trap 'kill $(jobs -p) 2>/dev/null || true' EXIT
until_true() { local i; for ((i = 0; i < 100; i++)); do "$@" && return 0; sleep 0.2; done; echo "[picture] waited in vain: $*" >&2; return 1; }

export XDG_SESSION_TYPE=wayland WAYLAND_DISPLAY=wayland-0 GDK_BACKEND=wayland
pipewire > $log/pipewire.log 2>&1 &
# Started before PipeWire listens, WirePlumber gives up, and no picture ever comes.
until_true test -S "$XDG_RUNTIME_DIR/pipewire-0"
wireplumber > $log/wireplumber.log 2>&1 &
if [[ "$desktop" == gnome ]]; then
  export XDG_CURRENT_DESKTOP=GNOME
  gnome-shell --headless --wayland --no-x11 --virtual-monitor 1280x720 > $log/shell.log 2>&1 &
  until_true grep -q 'GNOME Shell started' $log/shell.log
  displays() {
    gdbus call --session --dest org.gnome.Mutter.DisplayConfig --object-path /org/gnome/Mutter/DisplayConfig \
      --method org.gnome.Mutter.DisplayConfig.GetCurrentState | grep -o "'is-current'" | wc -l
  }
elif [[ "$desktop" == sway ]]; then
  export XDG_CURRENT_DESKTOP=sway
  echo 'output HEADLESS-1 mode 1280x720' > $log/sway.conf
  # A copy loses the capability that a container may not grant.
  cp "$(command -v sway)" $log/sway
  env -u WAYLAND_DISPLAY WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman \
    $log/sway -c $log/sway.conf > $log/shell.log 2>&1 &
  until_true eval 'compgen -G "$XDG_RUNTIME_DIR/sway-ipc.*.sock" > /dev/null'
  until_true eval 'compgen -G "$XDG_RUNTIME_DIR/wayland-?" > /dev/null'
  SWAYSOCK="$(compgen -G "$XDG_RUNTIME_DIR/sway-ipc.*.sock")"
  WAYLAND_DISPLAY="$(basename "$(compgen -G "$XDG_RUNTIME_DIR/wayland-?")")"
  export SWAYSOCK WAYLAND_DISPLAY
  displays() { swaymsg -t get_outputs -r | python3 -c 'import json, sys; print(len(json.load(sys.stdin)))'; }
else
  export XDG_CURRENT_DESKTOP=KDE QT_QPA_PLATFORM=wayland
  LIBGL_ALWAYS_SOFTWARE=1 kwin_wayland --virtual --width 1280 --height 720 --no-lockscreen > $log/shell.log 2>&1 &
  until_true test -S "$XDG_RUNTIME_DIR/wayland-0"
  displays() { kscreen-doctor -o 2> /dev/null | grep -c Output: || true; }
fi
until_true eval '[[ "$(displays)" == 1 ]]'

WBEAM_ROOT="$root" "$root/host/scripts/run_wbeamd.sh" 5001 5000 > $log/service.log 2>&1 &
until_true curl -fsS http://127.0.0.1:5001/v1/health > $log/health.json 2> /dev/null
ask() { curl -sS --fail-with-body --noproxy '*' -H @"$XDG_RUNTIME_DIR/wbeam-api-header" "$@"; }

key=00112233445566778899aabbccddeeff
main_screen=0
if [[ "$desktop" == kde ]]; then
  # The user wants it as the main screen, and had it left of the other one.
  main_screen=1
  mkdir -p ~/.local/state/wbeam && echo -1600,0 > ~/.local/state/wbeam/kde-display-1
fi
(umask 077; printf '%s\n' display_id=1 key=$key touch=1 main_screen=$main_screen clipboard=1 audio=1 > "$XDG_RUNTIME_DIR/wbeam-session-5000")

# The speakers that the user listens to, and a streamer of before that left the
# sound on its own sink.
default_sink() { pw-metadata 0 default.configured.audio.sink | sed -n 's/.*"name": *"\([^"]*\)".*/\1/p'; }
choose_sink() { pw-metadata 0 default.configured.audio.sink "{ \"name\": \"$1\" }" Spa:String:JSON > /dev/null; }
pw-cli create-node adapter '{ factory.name=support.null-audio-sink node.name=speakers node.description=Speakers media.class=Audio/Sink object.linger=true }' > /dev/null
until_true pw-metadata 0 > /dev/null
choose_sink wbeam-sink-9
mkdir -p ~/.local/state/wbeam && printf '{ "name": "speakers" }' > ~/.local/state/wbeam/default-sink
for sound in silence:0 tone:0.5; do
  gst-launch-1.0 -q audiotestsrc num-buffers=100 samplesperbuffer=960 volume="${sound#*:}" \
    ! audio/x-raw,rate=48000,channels=2,format=S16LE ! wavenc ! filesink location="$log/${sound%:*}.wav"
done
# What was copied before the start stays on the computer.
if [[ "$desktop" == gnome ]]; then python3 "$here/seat_keyboard.py" & sleep 1; fi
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
