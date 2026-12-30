# A real desktop without a screen, with PipeWire and the service of WayBeam, for
# the trials that source this: set "here", "root" and "desktop" first.

# True as soon as the command is, within twenty seconds.
until_true() { local i; for ((i = 0; i < 100; i++)); do "$@" && return 0; sleep 0.2; done; echo "[picture] waited in vain: $*" >&2; return 1; }

# Root only makes what the desktop needs; the trial runs again as a user, with
# the capabilities named in WBEAM_TEST_CAPS.
as_tester() {
  [[ "$(id -u)" == 0 ]] || return 0
  # GNOME asks for a system bus, and takes this directory as a sign of systemd-logind.
  rm -rf /run/systemd/seats
  # A container has no RealtimeKit, and after PipeWire was restarted every one of
  # its programs would wait 25 seconds for it before it ends.
  rm -f /usr/lib*/pipewire-0.3/libpipewire-module-rt.so /usr/lib/*/pipewire-0.3/libpipewire-module-rt.so
  if [[ ! -S /run/dbus/system_bus_socket ]]; then mkdir -p /run/dbus && dbus-daemon --system --fork; fi
  if [[ "$desktop" == kde && ! -e /usr/share/applications/waybeam-streamer.desktop ]]; then
    sed "s#^Exec=.*#Exec=$root/bin/wbeamd-streamer#" "$here/../../config/waybeam-streamer.desktop" \
      > /usr/share/applications/waybeam-streamer.desktop
  fi
  id tester >/dev/null 2>&1 || useradd -m tester
  local keep=()
  [[ -z "${WBEAM_TEST_CAPS:-}" ]] || keep=(--inh-caps "$WBEAM_TEST_CAPS" --ambient-caps "$WBEAM_TEST_CAPS")
  exec setpriv --reuid tester --regid tester --init-groups "${keep[@]}" env HOME=/home/tester bash "$0" "$@"
}

# With a session bus of its own and an empty runtime directory, /tmp/picture.
with_session_bus() {
  [[ "${WBEAM_TEST_BUS:-0}" == 0 ]] || return 0
  rm -rf /tmp/picture; mkdir -m 700 /tmp/picture
  XDG_RUNTIME_DIR=/tmp/picture WBEAM_TEST_BUS=1 exec dbus-run-session -- bash "$0" "$@"
}

start_desktop() {
  log="$XDG_RUNTIME_DIR"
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
}

start_service() {
  WBEAM_ROOT="$root" "$root/host/scripts/run_wbeamd.sh" 5001 5000 > $log/service.log 2>&1 &
  until_true curl -fsS http://127.0.0.1:5001/v1/health > $log/health.json 2> /dev/null
}
ask() { curl -sS --fail-with-body --noproxy '*' -H @"$XDG_RUNTIME_DIR/wbeam-api-header" "$@"; }

key=00112233445566778899aabbccddeeff
# What the panel writes before a start: write_session PORT DISPLAY_ID
write_session() {
  (umask 077; printf '%s\n' "display_id=$2" key=$key touch=1 "main_screen=${main_screen:-0}" clipboard=1 audio=1 > "$XDG_RUNTIME_DIR/wbeam-session-$1")
}

# The configured default sink, and a pair of speakers that the user listens to.
default_sink() { pw-metadata 0 default.configured.audio.sink | sed -n 's/.*"name": *"\([^"]*\)".*/\1/p'; }
choose_sink() { pw-metadata 0 default.configured.audio.sink "{ \"name\": \"$1\" }" Spa:String:JSON > /dev/null; }
add_speakers() {
  pw-cli create-node adapter '{ factory.name=support.null-audio-sink node.name=speakers node.description=Speakers media.class=Audio/Sink object.linger=true }' > /dev/null
  until_true pw-metadata 0 > /dev/null
}

# Without a keyboard no window of a GNOME without a screen gets the focus that
# wl-copy and wl-paste need.
add_keyboard() {
  if [[ "$desktop" == gnome ]]; then python3 "$here/seat_keyboard.py" & sleep 1; fi
}
