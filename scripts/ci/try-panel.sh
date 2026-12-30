#!/usr/bin/env bash
# Works the real panel on a real desktop without a screen or a device: a
# stand-in plays adb and one device, another the little of systemd that the
# panel uses, and the service and the picture are real.
#   try-panel.sh ROOT [gnome|kde|sway]  as root in a container with that desktop,
#       pipewire, python3-gi, at-spi2-core, webkit2gtk4.1, pipewire-gstreamer
#       (for screenshots) and glibc-langpack-pl. For the Wi-Fi search and the QR
#       code also avahi, avahi-tools, android-tools and zbar; on Sway
#       xdg-desktop-portal-wlr (for Mirror) and grim. With podman add
#       --security-opt label=disable --security-opt unmask=/proc/* so that GTK
#       can run its image loaders in their sandbox.
#       KDE also needs a render device, as try-picture.sh says.
# ROOT is like try-picture.sh takes it, with the panel as bin/wbeam-desktop-tauri
# (build it as build_package.sh does, into WBEAM_PANEL_TARGET_DIR).
# WBEAM_PANEL_SHOTS names a directory for screenshots (GNOME and Sway).
# WBEAM_TEST_PORT_TAKEN=1 has another account's program on port 5001, and
# tries what the panel says and whether its advice works.
# WBEAM_TEST_PICTURES=DIR takes the pictures of docs/images into DIR instead of
# the trial (GNOME only; see doc_pictures.py for what else that needs).
set -Eeuo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root="$(realpath "${1:?the directory of WayBeam}")"
desktop="${2:-gnome}"
installed=/usr/lib/waybeam

if [[ "$(id -u)" == 0 ]]; then
  rm -rf /run/systemd/seats
  if [[ ! -S /run/dbus/system_bus_socket ]]; then mkdir -p /run/dbus && dbus-daemon --system --fork; fi
  if command -v avahi-daemon > /dev/null; then avahi-daemon --daemonize > /dev/null 2>&1 || true; fi
  # As a package lays it out, so that the panel finds itself the way it does for users.
  rm -rf $installed
  mkdir -p $installed
  cp -r "$root"/. $installed/
  # For the trial's stand-in for a package update.
  chmod a+w $installed/VERSION.txt
  printf '#!/bin/sh\nWBEAM_ROOT=%s exec %s/bin/wbeam-desktop-tauri "$@"\n' $installed $installed > /usr/bin/waybeam-desktop
  chmod 755 /usr/bin/waybeam-desktop
  id somebody > /dev/null 2>&1 || useradd -m somebody
  uid="$(id -u somebody)"
  install -d -m 700 -o somebody -g somebody "/run/user/$uid"
  shots="${WBEAM_PANEL_SHOTS:-/tmp/panel-shots}"
  install -d -m 777 "$shots"
  # Stands in for the service of another account that is signed in.
  if [[ -n "${WBEAM_TEST_PORT_TAKEN:-}" ]]; then
    python3 -m http.server 5001 --bind 127.0.0.1 > /dev/null 2>&1 &
  fi
  exec setpriv --reuid somebody --regid somebody --init-groups env HOME=/home/somebody USER=somebody \
    XDG_RUNTIME_DIR="/run/user/$uid" DBUS_SESSION_BUS_ADDRESS="unix:path=/run/user/$uid/bus" \
    WBEAM_PANEL_SHOTS="$shots" bash "$0" "$@"
fi

log="$XDG_RUNTIME_DIR/try"
mkdir -p "$log/bin" "$log/adb"
cp "$here/panel_adb.py" "$log/bin/adb"
cp "$here/panel_systemctl.py" "$log/bin/systemctl"
cp "$here/panel_systemctl.py" "$log/bin/journalctl"
chmod 755 "$log/bin/"*
trap 'for pid in $(cat "$XDG_RUNTIME_DIR"/systemctl/pid 2>/dev/null) $(jobs -p); do kill "$pid" 2>/dev/null || true; done; pkill -u "$(id -u)" -f wbeam-desktop-tauri || true' EXIT
until_true() { local i; for ((i = 0; i < 100; i++)); do "$@" && return 0; sleep 0.2; done; echo "[panel] waited in vain: $*" >&2; return 1; }

export PATH="$log/bin:$PATH" WBEAM_FAKE_ADB="$log/adb"
monitor=1280x1024
if [[ -n "${WBEAM_TEST_PICTURES:-}" ]]; then
  export WBEAM_FAKE_MODEL="My tablet"
  # Room for the longest dialog at two pixels per point.
  monitor=1920x3600
fi
# As a desktop session has it; a test of another language sets its own.
export LANG=C.UTF-8
unset LC_ALL LC_CTYPE LANGUAGE
export XDG_SESSION_TYPE=wayland WAYLAND_DISPLAY=wayland-0 GDK_BACKEND=wayland
# No graphics card in a container.
export LIBGL_ALWAYS_SOFTWARE=1 WEBKIT_DISABLE_COMPOSITING_MODE=1
dbus-daemon --session --address="$DBUS_SESSION_BUS_ADDRESS" --fork
pipewire > "$log/pipewire.log" 2>&1 &
until_true test -S "$XDG_RUNTIME_DIR/pipewire-0"
wireplumber > "$log/wireplumber.log" 2>&1 &
if [[ "$desktop" == gnome ]]; then
  export XDG_CURRENT_DESKTOP=GNOME
  # Nothing of the desktop's own may cover the window in a picture.
  if [[ -n "${WBEAM_TEST_PICTURES:-}" ]]; then gsettings set org.gnome.desktop.notifications show-banners false; fi
  gnome-shell --headless --wayland --no-x11 --virtual-monitor $monitor > "$log/shell.log" 2>&1 &
  until_true grep -qs "GNOME Shell started" "$log/shell.log"
elif [[ "$desktop" == sway ]]; then
  export XDG_CURRENT_DESKTOP=sway
  echo 'output HEADLESS-1 mode 1280x1024' > "$log/sway.conf"
  # A copy loses the capability that a container may not grant.
  cp "$(command -v sway)" "$log/sway"
  env -u WAYLAND_DISPLAY WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman \
    "$log/sway" -c "$log/sway.conf" > "$log/shell.log" 2>&1 &
  until_true eval 'compgen -G "$XDG_RUNTIME_DIR/sway-ipc.*.sock" > /dev/null'
  until_true eval 'compgen -G "$XDG_RUNTIME_DIR/wayland-?" > /dev/null'
  SWAYSOCK="$(compgen -G "$XDG_RUNTIME_DIR/sway-ipc.*.sock")"
  WAYLAND_DISPLAY="$(basename "$(compgen -G "$XDG_RUNTIME_DIR/wayland-?")")"
  export SWAYSOCK WAYLAND_DISPLAY
  # Stands in for the click that answers the portal's question of which screen.
  mkdir -p ~/.config/xdg-desktop-portal-wlr
  printf '[screencast]\nchooser_type=none\n' > ~/.config/xdg-desktop-portal-wlr/config
  # As Sway's own configuration does, for what the bus starts, like the portal.
  dbus-update-activation-environment --all
else
  export XDG_CURRENT_DESKTOP=KDE QT_QPA_PLATFORM=wayland
  kwin_wayland --virtual --width 1280 --height 1024 --no-lockscreen > "$log/shell.log" 2>&1 &
  until_true test -S "$XDG_RUNTIME_DIR/wayland-0"
fi
gdbus call --session --dest org.a11y.Bus --object-path /org/a11y/bus \
  --method org.freedesktop.DBus.Properties.Set org.a11y.Status IsEnabled '<true>' > /dev/null
# Services started by systemd get the session's variables, without the panel's.
env > "$log/session.env"

if [[ -n "${WBEAM_TEST_PICTURES:-}" ]]; then
  python3 -u "$here/doc_pictures.py"
else
  python3 -u "$here/try_panel.py" "$desktop"
fi
