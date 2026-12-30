#!/usr/bin/env bash
set -euo pipefail

SCRIPT_PATH="$(readlink -f "${BASH_SOURCE[0]}")"
ROOT_DIR="$(cd "$(dirname "$SCRIPT_PATH")/.." && pwd)"

# Debian leaves modprobe and modinfo out of the path of ordinary users.
PATH="$PATH:/usr/sbin:/sbin"
# shellcheck source=scripts/evdi-compat.sh
source "$ROOT_DIR/scripts/evdi-compat.sh"
# The ports come from where the panel and ./waybeam read them.
# shellcheck source=host/scripts/wbeam_config.sh
source "$ROOT_DIR/host/scripts/wbeam_config.sh"
wbeam_load_config "$ROOT_DIR"

BACKEND="${WBEAM_INSTALL_BACKEND:-auto}"
YES=0
DRY_RUN=0
SKIP_SYSTEM_DEPS=0
SKIP_BUILD=0
SKIP_SERVICE=0
SKIP_DEVICE=0
DEVICE_ONLY=0
ANDROID_SERIAL="${WBEAM_ANDROID_SERIAL:-}"
CONTROL_PORT="${WBEAM_CONTROL_PORT:-5001}"
STREAM_PORT="${WBEAM_STREAM_PORT:-5000}"
SERVICE_NAME="${WBEAM_DAEMON_SERVICE_NAME:-wbeam-daemon}"

DISTRO_ID="unknown"
DISTRO_VERSION="unknown"
ARCH="$(uname -m)"
SESSION_TYPE="${XDG_SESSION_TYPE:-unknown}"
WAYLAND_STATE="not found"
DISPLAY_STATE="added after a question by the desktop, or by the EVDI driver"
EVDI_STATE="unknown"
ENCODER_STATE="unknown"
DEVICE_STATE="pending"
REBOOT_REQUIRED=0
# Ports given as options, to be written into the user's settings.
PORT_SETTINGS=()
SELECTED_ANDROID_SERIAL=""

usage() {
  cat <<'USAGE'
Installs WayBeam from this source checkout: the packages it needs, the service,
the menu entry and the app on your device.

Usage:
  ./install-waybeam [options]
  ./waybeam device setup [options]     only the app on a device

Options:
  -y, --yes             do not ask before starting
  --dry-run             show what would happen and change nothing
  --backend evdi        also install the EVDI display driver, for desktops that
                        can't add a display themselves (see docs/DRIVER.md)
  --android-serial S    the device for the app, if several are connected
  --skip-system-deps    do not install packages
  --skip-build          do not build anything
  --skip-service        do not set up the service and the menu entry
  --skip-device         leave out the device
  --control-port P      port of the service (5001)
  --stream-port P       first port for pictures (5000)
                        Both go into ~/.config/wbeam/wbeam.conf.
  -h, --help            this text

GNOME 43 and newer adds the display itself. KDE Plasma 6 does it after a
question. Neither needs the driver.
USAGE
}

log() {
  echo "[install] $*"
}

warn() {
  echo "[install] WARN: $*" >&2
}

err() {
  echo "[install] ERROR: $*" >&2
}

is_interactive() {
  [[ -t 0 && -t 1 ]]
}

run_cmd() {
  if [[ "$DRY_RUN" -eq 1 ]]; then
    printf '[install] DRY-RUN:'
    printf ' %q' "$@"
    printf '\n'
    return 0
  fi
  printf '[install] RUN:'
  printf ' %q' "$@"
  printf '\n'
  "$@"
}

detect_os() {
  if [[ -f /etc/os-release ]]; then
    # shellcheck disable=SC1091
    . /etc/os-release
    DISTRO_ID="${ID:-unknown}"
    DISTRO_VERSION="${VERSION_ID:-unknown}"
  fi
}

# GNOME can add a display for WayBeam from version 4 of this interface (GNOME 43).
gnome_adds_displays() {
  local version
  version="$(busctl --user get-property org.gnome.Mutter.ScreenCast /org/gnome/Mutter/ScreenCast \
    org.gnome.Mutter.ScreenCast Version 2>/dev/null | awk '{print $2}')" || return 1
  [[ "$version" =~ ^[0-9]+$ ]] && (( version >= 4 ))
}

detect_display_stack() {
  if [[ "$SESSION_TYPE" == x11 ]]; then
    WAYLAND_STATE="no, this is an X11 session: choose a Wayland session at login"
  elif [[ -n "${WAYLAND_DISPLAY:-}" ]] || compgen -G "${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/wayland-*" >/dev/null; then
    WAYLAND_STATE="yes"
  fi
  if gnome_adds_displays; then DISPLAY_STATE="added by GNOME, no driver needed"; fi
}

secure_boot_enabled() {
  command -v mokutil >/dev/null 2>&1 && mokutil --sb-state 2>/dev/null | grep -qi enabled
}

dkms_mok_not_enrolled() {
  local out
  [[ -f /var/lib/dkms/mok.pub ]] || return 1
  secure_boot_enabled || return 1
  out="$(mokutil --test-key /var/lib/dkms/mok.pub 2>&1 || true)"
  printf '%s\n' "$out" | grep -qi 'not enrolled'
}

evdi_pending_marker() {
  echo "$ROOT_DIR/.cache/evdi-mok-import-pending"
}

evdi_mok_pending_reboot() {
  local marker current_sha
  marker="$(evdi_pending_marker)"
  [[ -f /var/lib/dkms/mok.pub && -f "$marker" ]] || return 1
  command -v sha256sum >/dev/null 2>&1 || return 1
  current_sha="$(sha256sum /var/lib/dkms/mok.pub | awk '{print $1}')"
  grep -qx "sha256=${current_sha}" "$marker"
}

detect_evdi() {
  local issues=()
  if ! evdi_find_runtime_library >/dev/null; then
    issues+=("libevdi-missing")
  fi
  if ! command -v modinfo >/dev/null 2>&1 || ! modinfo evdi >/dev/null 2>&1; then
    issues+=("module-unavailable")
  elif ! grep -q '^evdi ' /proc/modules 2>/dev/null; then
    issues+=("module-not-loaded")
  fi
  if ! id -nG | tr ' ' '\n' | grep -qx video; then
    issues+=("user-not-in-video")
  fi
  if evdi_mok_pending_reboot; then
    issues+=("secureboot-mok-pending-reboot")
    REBOOT_REQUIRED=1
  elif dkms_mok_not_enrolled; then
    issues+=("secureboot-mok-not-enrolled")
  fi

  if [[ "${#issues[@]}" -eq 0 ]]; then
    EVDI_STATE="ok"
  else
    EVDI_STATE="${issues[*]}"
  fi
}

detect_encoder() {
  local element
  if ! command -v gst-inspect-1.0 >/dev/null 2>&1; then
    ENCODER_STATE="unknown, GStreamer is not installed yet"
    return 0
  fi
  for element in nvh264enc vah264enc vah264lpenc x264enc openh264enc; do
    if gst-inspect-1.0 "$element" >/dev/null 2>&1; then
      ENCODER_STATE="$element"
      return 0
    fi
  done
  ENCODER_STATE="none yet"
}

print_probe() {
  log "This computer:"
  echo "  system:        ${DISTRO_ID} ${DISTRO_VERSION}, ${ARCH}"
  echo "  Wayland:       ${WAYLAND_STATE}"
  echo "  extra display: ${DISPLAY_STATE}"
  echo "  video encoder: ${ENCODER_STATE}"
  if [[ "$BACKEND" == evdi ]]; then echo "  EVDI driver:   ${EVDI_STATE}"; fi
}

normalize_backend() {
  case "$1" in
    evdi) echo evdi ;;
    # The service finds out itself what the desktop offers.
    auto|''|gnome|wayland|portal|wayland_portal) echo auto ;;
    *)
      err "unknown backend: $1 (only 'evdi' and 'auto' exist)"
      return 2
      ;;
  esac
}

print_plan() {
  echo
  log "This will happen:"
  if [[ "$DEVICE_ONLY" -eq 0 ]]; then
    if [[ "$SKIP_SYSTEM_DEPS" -eq 0 ]]; then
      case "$DISTRO_ID" in
        fedora|debian|ubuntu) echo "  - packages from ${DISTRO_ID}, with sudo" ;;
        *) echo "  - packages: not known for '$DISTRO_ID', the installer will stop" ;;
      esac
      if [[ "$DISTRO_ID" == fedora ]]; then
        echo "  - the Android SDK from Google into ~/Android/Sdk, accepting its licences"
      fi
      echo "  - a udev rule for a cable without USB debugging, with sudo"
      if [[ "$BACKEND" == evdi ]]; then
        echo "  - the EVDI display driver, a kernel module; it can need a restart and a Secure Boot key"
      fi
    fi
    if [[ "$SKIP_BUILD" -eq 0 ]]; then echo "  - build the service and the panel"; fi
    if [[ "$SKIP_SERVICE" -eq 0 ]]; then
      echo "  - start the service ${SERVICE_NAME} now and at every login, and add a menu entry"
    fi
  fi
  if [[ "$SKIP_DEVICE" -eq 0 ]]; then echo "  - build the app and install it on your device, if one is connected"; fi
}

confirm_plan() {
  if [[ "$YES" -eq 1 || "$DRY_RUN" -eq 1 ]]; then
    return 0
  fi
  if ! is_interactive; then
    err "there is no terminal to ask; use --yes or --dry-run"
    return 1
  fi
  echo
  printf "Continue? [y/N] "
  local answer
  IFS= read -r answer
  if [[ "$answer" =~ ^([Yy]|[Yy]es)$ ]]; then
    return 0
  fi
  err "stopped, nothing was changed"
  return 1
}

with_sudo() {
  if [[ "${EUID:-$(id -u)}" -eq 0 ]]; then
    run_cmd "$@"
  else
    run_cmd sudo "$@"
  fi
}

# The EVDI package does not load its module, so load it now and at every start.
# Failures only warn: the rest of the install does not depend on the module.
enable_evdi_module() {
  if ! load_evdi_at_every_start; then
    warn "EVDI may not load after a restart. Check /etc/modules-load.d/wbeam-evdi.conf, then run: sudo udevadm control --reload-rules"
  fi
  if ! with_sudo modprobe evdi initial_device_count=4; then
    warn "EVDI did not load now. Check Secure Boot (MOK) and the dkms build, then run: sudo modprobe evdi initial_device_count=4"
  fi
}

install_system_deps() {
  [[ "$SKIP_SYSTEM_DEPS" -eq 0 ]] || return 0
  [[ "$DEVICE_ONLY" -eq 0 ]] || return 0

  case "$DISTRO_ID" in
    fedora)
      local args=(--yes)
      [[ "$DRY_RUN" -eq 1 ]] && args+=(--dry-run)
      [[ "$BACKEND" == "evdi" ]] && args+=(--with-evdi)
      run_cmd "$ROOT_DIR/scripts/fedora-setup.sh" "${args[@]}"
      ;;
    debian|ubuntu)
      local apt_cmd=(apt-get)
      local evdi_library=libevdi1
      if [[ "$DISTRO_ID" == "debian" && "$DISTRO_VERSION" == 12* ]]; then
        evdi_library=libevdi0
      fi
      if [[ "${EUID:-$(id -u)}" -ne 0 ]]; then
        apt_cmd=(sudo apt-get)
      fi
      run_cmd "${apt_cmd[@]}" update
      run_cmd "${apt_cmd[@]}" install -y --no-install-recommends \
        build-essential pkg-config libssl-dev libdbus-1-dev \
        libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev \
        gstreamer1.0-plugins-base gstreamer1.0-plugins-bad gstreamer1.0-plugins-ugly \
        gstreamer1.0-pipewire pipewire-bin pkexec
      if [[ "$BACKEND" == "evdi" ]]; then
        run_cmd "${apt_cmd[@]}" install -y --no-install-recommends \
          dkms "linux-headers-$(uname -r)" evdi-dkms "$evdi_library"
        enable_evdi_module
      fi
      ;;
    *)
      err "the packages for '$DISTRO_ID' are not known here. Install Rust, Node.js, the development files of GStreamer, D-Bus, WebKitGTK 4.1 and adb, then run this again with --skip-system-deps"
      return 1
      ;;
  esac
}

# Without USB debugging the app is reached over the cable itself, which needs a
# udev rule. It works without this for everything else.
allow_cable_without_debugging() {
  [[ "$SKIP_SYSTEM_DEPS" -eq 0 && "$DEVICE_ONLY" -eq 0 ]] || return 0
  local rule=/etc/udev/rules.d/70-wbeam-cable.rules
  if ! with_sudo install -D -m 0644 "$ROOT_DIR/config/70-wbeam-cable.rules" "$rule" ||
    ! with_sudo udevadm control --reload-rules; then
    warn "A cable without USB debugging will not work until $rule is there."
  fi
}

build_host() {
  [[ "$SKIP_BUILD" -eq 0 ]] || return 0
  [[ "$DEVICE_ONLY" -eq 0 ]] || return 0
  run_cmd "$ROOT_DIR/wbeam" host build
  # Built here: the menu entry would otherwise build it for minutes without a window.
  run_cmd "$ROOT_DIR/desktop.sh" --build
}

service_environment() {
  local key="$1" value="${!1:-}"
  [[ -n "$value" ]] || return 0
  if [[ "$value" == *$'\n'* || "$value" == *$'\r'* ]]; then
    err "$key must not contain a newline"
    return 1
  fi
  value="${value//\\/\\\\}"
  value="${value//\"/\\\"}"
  value="${value//%/%%}"
  printf 'Environment="%s=%s"\n' "$key" "$value"
}

# systemd reads % specifiers in every unit value. Inside a quoted ExecStart word
# it also reads backslashes and double quotes. It does not substitute variables
# in the program word itself, so a $ there stays single (arguments differ: see
# install_systemd_user.sh, where --root is escaped for $ as well).
systemd_percent() {
  printf '%s' "$1" | sed -e 's/%/%%/g'
}

systemd_program_quoted() {
  printf '%s' "$1" | sed -e 's/\\/\\\\/g' -e 's/"/\\"/g' -e 's/%/%%/g'
}

service_unit_content() {
  local WBEAM_ROOT="$ROOT_DIR" daemon="$ROOT_DIR/host/scripts/run_wbeamd.sh"
  cat <<EOF
[Unit]
Description=WayBeam screen streaming service
After=graphical-session.target
ConditionPathExists=$(systemd_percent "$daemon")

[Service]
Type=simple
ExecStart="$(systemd_program_quoted "$daemon")" $CONTROL_PORT $STREAM_PORT
Restart=on-failure
RestartSec=3
Environment=RUST_LOG=info
EOF
  service_environment WBEAM_ROOT || return 1
  echo "Environment=WBEAM_LOCK_FILE=%t/wbeamd-service-${CONTROL_PORT}.lock"
  # Only an explicit choice: otherwise the service follows the desktop.
  if [[ "$BACKEND" == evdi ]]; then echo "Environment=WBEAM_CAPTURE_BACKEND=evdi"; fi
  service_environment WBEAM_RUST_STREAMER_BIN || return 1
  echo
  cat <<'EOF'
[Install]
WantedBy=default.target
EOF
}

install_service() {
  [[ "$SKIP_SERVICE" -eq 0 ]] || return 0
  [[ "$DEVICE_ONLY" -eq 0 ]] || return 0

  if ! command -v systemctl >/dev/null 2>&1; then
    warn "systemctl missing; service install skipped"
    return 0
  fi

  local unit_dir="$HOME/.config/systemd/user"
  local unit_path="$unit_dir/${SERVICE_NAME}.service"

  if [[ "$DRY_RUN" -eq 1 ]]; then
    log "DRY-RUN: would write $unit_path"
    service_unit_content | sed 's/^/[install]   /'
    log "DRY-RUN: systemctl --user daemon-reload"
    log "DRY-RUN: systemctl --user enable and restart ${SERVICE_NAME}.service"
    return 0
  fi

  mkdir -p "$unit_dir"
  local temporary_unit
  temporary_unit="$(mktemp "$unit_dir/.${SERVICE_NAME}.XXXXXX")"
  if ! service_unit_content > "$temporary_unit"; then
    rm -f "$temporary_unit"
    return 1
  fi
  chmod 0644 "$temporary_unit"
  mv -f "$temporary_unit" "$unit_path"
  run_cmd systemctl --user daemon-reload
  run_cmd systemctl --user enable "${SERVICE_NAME}.service"
  # It may run already, from before an update.
  run_cmd systemctl --user restart "${SERVICE_NAME}.service"
}

install_menu_entry() {
  [[ "$SKIP_SERVICE" -eq 0 && "$DEVICE_ONLY" -eq 0 ]] || return 0
  local data="${XDG_DATA_HOME:-$HOME/.local/share}" command="$ROOT_DIR/desktop.sh"
  local entry="$data/applications/waybeam.desktop" icon="$data/icons/hicolor/scalable/apps/waybeam.svg"
  if [[ "$DRY_RUN" -eq 1 ]]; then
    log "DRY-RUN: would write $entry"
    return 0
  fi
  mkdir -p "$(dirname "$entry")" "$(dirname "$icon")"
  cp "$ROOT_DIR/docs/assets/wbeam.svg" "$icon"
  # Two rounds of quoting: the quoted word in Exec, then the value of the key.
  command="$(printf '%s' "$command" | sed -e 's/[\\"`$]/\\&/g' -e 's/\\/\\\\/g' -e 's/%/%%/g')"
  {
    grep -v '^Exec=' "$ROOT_DIR/config/waybeam.desktop"
    printf 'Exec="%s"\n' "$command"
  } > "$entry"
}

validate_install() {
  [[ "$DEVICE_ONLY" -eq 0 && "$SKIP_SERVICE" -eq 0 && "$DRY_RUN" -eq 0 ]] || return 0
  command -v curl >/dev/null 2>&1 || return 0
  # The service has only just been started.
  if curl -fsS --noproxy '*' --max-time 2 --retry 5 --retry-delay 1 --retry-connrefused \
    "http://127.0.0.1:${CONTROL_PORT}/v1/health" >/dev/null 2>&1; then
    log "the service is running"
  else
    warn "the service does not answer yet. Its messages: ./waybeam logs"
  fi
}

adb_rows() {
  # Tab-separated: a serial can contain spaces.
  adb devices | awk -F'\t' -v OFS='\t' 'NF >= 2 { print $1, $2 }'
}

# A device can be connected twice, over a cable and over Wi-Fi.
one_connection_per_device() {
  local serial id seen=$'\n'
  while IFS= read -r serial; do
    [[ -n "$serial" ]] || continue
    id=""
    # Emulators all have the same serial number.
    [[ "$serial" == emulator-* ]] ||
      id="$(timeout 5 adb -s "$serial" shell getprop ro.serialno </dev/null 2>/dev/null | tr -d '\r' || true)"
    [[ -n "$id" ]] || id="$serial"
    [[ "$seen" == *$'\n'"$id"$'\n'* ]] && continue
    seen+="$id"$'\n'
    printf '%s\n' "$serial"
  done
}

select_adb_device() {
  local attempt=0
  local rows devices unauthorized offline serial status selected choice
  while true; do
    attempt=$((attempt + 1))
    adb start-server >/dev/null 2>&1 || true
    rows="$(adb_rows || true)"
    devices="$(printf '%s\n' "$rows" | awk -F'\t' '$2 == "device" { print $1 }')"
    [[ -n "$ANDROID_SERIAL" ]] || devices="$(one_connection_per_device <<< "$devices")"
    unauthorized="$(printf '%s\n' "$rows" | awk -F'\t' '$2 == "unauthorized" { print $1 }')"
    offline="$(printf '%s\n' "$rows" | awk -F'\t' '$2 == "offline" { print $1 }')"

    if [[ -n "$ANDROID_SERIAL" ]]; then
      status="$(printf '%s\n' "$rows" | awk -F'\t' -v s="$ANDROID_SERIAL" '$1 == s { print $2; exit }')"
      if [[ "$status" == "device" ]]; then
        SELECTED_ANDROID_SERIAL="$ANDROID_SERIAL"
        return 0
      fi
      warn "serial $ANDROID_SERIAL is ${status:-not-detected}"
    elif [[ "$(printf '%s\n' "$devices" | sed '/^$/d' | wc -l | tr -d ' ')" -eq 1 ]]; then
      SELECTED_ANDROID_SERIAL="$(printf '%s\n' "$devices" | sed '/^$/d' | head -n 1)"
      return 0
    elif [[ -n "$devices" ]]; then
      if ! is_interactive; then
        err "multiple adb devices detected; rerun with --android-serial"
        return 2
      fi
      echo
      echo "Connected devices:"
      local i=0
      while IFS= read -r serial; do
        [[ -n "$serial" ]] || continue
        i=$((i + 1))
        echo "  $i) $serial"
      done <<< "$devices"
      printf "Choose device [1]: "
      IFS= read -r choice
      choice="${choice:-1}"
      if [[ ! "$choice" =~ ^[0-9]+$ ]]; then
        selected=""
      else
        selected="$(printf '%s\n' "$devices" | sed '/^$/d' | sed -n "${choice}p")"
      fi
      if [[ -n "$selected" ]]; then
        SELECTED_ANDROID_SERIAL="$selected"
        return 0
      fi
    fi

    echo
    warn "No device is ready."
    if [[ -n "$unauthorized" ]]; then
      warn "unauthorized: $(echo "$unauthorized" | tr '\n' ' ')"
      echo "  Unlock it and allow debugging for this computer."
    fi
    if [[ -n "$offline" ]]; then
      warn "offline: $(echo "$offline" | tr '\n' ' ')"
      echo "  Unplug it and connect it again."
    fi
    if [[ -z "$rows" ]]; then
      echo "  Connect it over USB and switch on USB debugging in its developer options."
      echo "  On Xiaomi devices, also switch on \"Install via USB\" there."
    fi

    if ! is_interactive; then
      return 2
    fi
    printf "Press Enter to look again, or type 'skip' to do this later: "
    IFS= read -r choice
    if [[ "$choice" == "skip" ]]; then
      return 2
    fi

    if (( attempt % 3 == 0 )); then
      adb kill-server >/dev/null 2>&1 || true
      adb start-server >/dev/null 2>&1 || true
    fi
  done
}

device_onboarding() {
  [[ "$SKIP_DEVICE" -eq 0 ]] || {
    DEVICE_STATE="skipped"
    return 0
  }

  # Also without a device now: the panel installs this package later.
  if [[ "$SKIP_BUILD" -eq 0 ]]; then run_cmd "$ROOT_DIR/wbeam" android build; fi

  if ! command -v adb >/dev/null 2>&1; then
    warn "adb is missing, so the app was not installed. Install adb, then run: ./waybeam device setup"
    DEVICE_STATE="adb-missing"
    return 0
  fi

  echo
  log "Now your device: connect it over USB, switch on USB debugging in its developer options and allow this computer."

  if [[ "$DRY_RUN" -eq 1 ]]; then
    log "DRY-RUN: would wait for the device, then run ./waybeam android deploy"
    DEVICE_STATE="dry-run"
    return 0
  fi

  local serial
  if ! select_adb_device; then
    DEVICE_STATE="pending"
    warn "the app is not on a device yet. Later run: ./waybeam device setup"
    return 0
  fi

  serial="$SELECTED_ANDROID_SERIAL"
  run_cmd env WBEAM_ANDROID_SERIAL="$serial" "$ROOT_DIR/wbeam" android deploy
  DEVICE_STATE="ok:$serial"
}

parse_args() {
  while [[ $# -gt 0 ]]; do
    case "$1" in
      --backend)
        BACKEND="${2:-}"
        shift 2
        ;;
      --backend=*)
        BACKEND="${1#*=}"
        shift
        ;;
      -y|--yes)
        YES=1
        shift
        ;;
      --dry-run)
        DRY_RUN=1
        shift
        ;;
      --skip-system-deps)
        SKIP_SYSTEM_DEPS=1
        shift
        ;;
      --skip-build)
        SKIP_BUILD=1
        shift
        ;;
      --skip-service)
        SKIP_SERVICE=1
        shift
        ;;
      --skip-device)
        SKIP_DEVICE=1
        shift
        ;;
      --device-only)
        DEVICE_ONLY=1
        SKIP_SYSTEM_DEPS=1
        SKIP_BUILD=1
        SKIP_SERVICE=1
        shift
        ;;
      --android-serial)
        ANDROID_SERIAL="${2:-}"
        shift 2
        ;;
      --android-serial=*)
        ANDROID_SERIAL="${1#*=}"
        shift
        ;;
      --control-port)
        CONTROL_PORT="${2:-}"
        PORT_SETTINGS+=("WBEAM_CONTROL_PORT=${2:-}")
        shift 2
        ;;
      --control-port=*)
        CONTROL_PORT="${1#*=}"
        PORT_SETTINGS+=("WBEAM_CONTROL_PORT=${1#*=}")
        shift
        ;;
      --stream-port)
        STREAM_PORT="${2:-}"
        PORT_SETTINGS+=("WBEAM_STREAM_PORT=${2:-}")
        shift 2
        ;;
      --stream-port=*)
        STREAM_PORT="${1#*=}"
        PORT_SETTINGS+=("WBEAM_STREAM_PORT=${1#*=}")
        shift
        ;;
      -h|--help)
        usage
        exit 0
        ;;
      *)
        err "unknown arg: $1"
        usage >&2
        exit 2
        ;;
    esac
  done
}

# Before anything is built: the service could not start, and the other one would
# answer in its place.
check_control_port() {
  [[ "$DEVICE_ONLY" -eq 0 && "$SKIP_SERVICE" -eq 0 ]] || return 0
  port_of_another_account "$CONTROL_PORT" || return 0
  err "port $CONTROL_PORT belongs to another account on this computer. Run this again with other ports, for example: ./install-waybeam --control-port 5101 --stream-port 5100"
  [[ "$DRY_RUN" -eq 1 ]]
}

# The panel and ./waybeam have to use the same ports as the service.
keep_ports() {
  [[ "${#PORT_SETTINGS[@]}" -gt 0 && "$DRY_RUN" -eq 0 ]] || return 0
  local file="${XDG_CONFIG_HOME:-$HOME/.config}/wbeam/wbeam.conf" setting
  mkdir -p "$(dirname "$file")"
  touch "$file"
  for setting in "${PORT_SETTINGS[@]}"; do
    sed -i "/^[[:space:]]*${setting%%=*}[[:space:]]*=/d" "$file"
    printf '%s\n' "$setting" >> "$file"
  done
}

main() {
  parse_args "$@"
  export WBEAM_CONTROL_PORT="$CONTROL_PORT" WBEAM_STREAM_PORT="$STREAM_PORT"
  BACKEND="$(normalize_backend "$BACKEND")"
  cd "$ROOT_DIR"
  detect_os
  detect_display_stack
  detect_evdi
  detect_encoder
  print_probe
  check_control_port
  print_plan
  confirm_plan
  keep_ports

  install_system_deps
  allow_cable_without_debugging
  build_host
  install_service
  install_menu_entry
  validate_install
  device_onboarding

  if [[ "$REBOOT_REQUIRED" -eq 1 ]]; then
    warn "restart the computer before you use the EVDI driver."
  fi
  if [[ "$DEVICE_ONLY" -eq 1 && "$DEVICE_STATE" != ok:* && "$DEVICE_STATE" != dry-run ]]; then
    err "no device was set up"
    return 1
  fi
  if [[ "$DRY_RUN" -eq 1 ]]; then
    log "This was only a preview."
    return 0
  fi
  log "Done. Open WayBeam from the applications menu, or run ./desktop.sh"
}

main "$@"
