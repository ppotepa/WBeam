#!/usr/bin/env bash
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=scripts/evdi-compat.sh
source "$SCRIPT_DIR/evdi-compat.sh"

# Debian leaves modprobe out of the path of ordinary users.
PATH="$PATH:/usr/sbin:/sbin"

DRY_RUN=0
YES=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --dry-run) DRY_RUN=1; shift ;;
    --yes|-y) YES=1; shift ;;
    *) echo "[virtual-deps] unknown arg: $1" >&2; exit 2 ;;
  esac
done

command_exists() {
  command -v "$1" >/dev/null 2>&1
}

install_evdi_arch() {
  if pacman -Si evdi-dkms >/dev/null 2>&1; then
    with_sudo pacman -S --noconfirm evdi-dkms
    return 0
  fi
  if command_exists yay; then
    run_cmd yay -S --noconfirm evdi-dkms
    return 0
  fi
  if command_exists paru; then
    run_cmd paru -S --noconfirm evdi-dkms
    return 0
  fi
  echo "[virtual-deps] ERROR: package 'evdi-dkms' is not available in enabled pacman repos." >&2
  echo "[virtual-deps] Install an AUR helper (yay/paru) or enable a repo providing evdi-dkms." >&2
  return 1
}

detect_os() {
  local u
  u="$(uname -s 2>/dev/null | tr '[:upper:]' '[:lower:]')"
  case "$u" in
    linux*) echo "linux" ;;
    msys*|mingw*|cygwin*) echo "windows" ;;
    *) echo "unknown" ;;
  esac
}

detect_linux_manager() {
  if command_exists apt-get; then
    echo "deb"
    return 0
  fi
  if command_exists dnf; then
    echo "rpm-dnf"
    return 0
  fi
  if command_exists yum; then
    echo "rpm-yum"
    return 0
  fi
  if command_exists zypper; then
    echo "rpm-zypper"
    return 0
  fi
  if command_exists pacman; then
    echo "arch"
    return 0
  fi
  echo "unknown"
}

run_cmd() {
  if [[ "$DRY_RUN" -eq 1 ]]; then
    echo "[virtual-deps] DRY-RUN: $*"
    return 0
  fi
  echo "[virtual-deps] RUN: $*"
  "$@"
}

with_sudo() {
  if [[ "${EUID:-$(id -u)}" -eq 0 ]]; then
    run_cmd "$@"
  else
    run_cmd sudo "$@"
  fi
}

fedora_release() {
  local release="${WBEAM_OS_RELEASE_FILE:-/etc/os-release}" id=""
  if [[ -r "$release" ]]; then
    id="$(. "$release" && printf '%s' "${ID:-}")"
  fi
  [[ "$id" == "fedora" ]]
}

# Fedora's own setup has one more source: the DisplayLink RPM from GitHub.
fedora_evdi_only_setup() {
  local args=(--evdi-only --yes)
  fedora_release || return 1
  if [[ "$DRY_RUN" -eq 1 ]]; then
    args+=(--dry-run)
  fi
  bash "$SCRIPT_DIR/fedora-setup.sh" "${args[@]}"
}

platform="$(detect_os)"
if [[ "$platform" == "windows" ]]; then
  echo "[virtual-deps] platform=windows"
  echo "[virtual-deps] installer path not implemented yet (driver strategy pending)"
  exit 2
fi
if [[ "$platform" != "linux" ]]; then
  echo "[virtual-deps] unsupported platform: $platform"
  exit 2
fi

manager="$(detect_linux_manager)"
if [[ "$manager" == "unknown" ]]; then
  echo "[virtual-deps] unsupported Linux package manager"
  exit 2
fi

# Previewing commands must never demand input, acquire privileges or mutate
# the host. In particular, --dry-run is useful in unattended diagnostics.
if [[ "$YES" -ne 1 && "$DRY_RUN" -ne 1 ]]; then
  echo "[virtual-deps] This will install dependencies for virtual desktop mode."
  echo "[virtual-deps] Continue? [y/N]"
  read -r answer
  if [[ ! "$answer" =~ ^[Yy]$ ]]; then
    echo "[virtual-deps] aborted by user"
    exit 1
  fi
fi

case "$manager" in
  deb)
    with_sudo apt-get update
    with_sudo apt-get install -y dkms "linux-headers-$(uname -r)" evdi-dkms
    ;;
  rpm-dnf)
    with_sudo dnf install -y dkms "kernel-devel-$(uname -r)" akmod-evdi \
      || with_sudo dnf install -y dkms "kernel-devel-$(uname -r)" evdi-dkms \
      || fedora_evdi_only_setup
    ;;
  rpm-yum)
    with_sudo yum install -y dkms kernel-devel evdi-dkms
    ;;
  rpm-zypper)
    with_sudo zypper install -y dkms kernel-default-devel evdi-dkms
    ;;
  arch)
    with_sudo pacman -S --noconfirm dkms
    echo "[virtual-deps] Install headers matching $(uname -r) before building the EVDI DKMS module."
    install_evdi_arch
    ;;
esac

if [[ "$DRY_RUN" -eq 1 ]]; then
  echo "[virtual-deps] DRY-RUN completed. No packages were installed, no module was loaded."
  exit 0
fi

if ! command_exists modprobe; then
  echo "[virtual-deps] ERROR: modprobe not found; EVDI is not ready." >&2
  exit 1
fi
load_evdi_at_every_start ||
  echo "[virtual-deps] WARN: EVDI will not load by itself after a restart." >&2
if ! with_sudo modprobe evdi initial_device_count=4 && ! with_sudo modprobe evdi; then
  echo "[virtual-deps] ERROR: EVDI module failed to load. Check Secure Boot, DKMS and kernel headers." >&2
  exit 1
fi
if command_exists lsmod && ! lsmod | grep '^evdi ' >/dev/null; then
  echo "[virtual-deps] ERROR: EVDI is not loaded. A reboot or MOK enrollment may be required." >&2
  exit 1
fi

# A loaded module alone is insufficient: the already-packaged streamer also
# needs its matching runtime libevdi.so.0/.1. The checker retains diagnostic
# JSON and returns nonzero if the installation is still incomplete.
if ! bash "$SCRIPT_DIR/virtual-deps-check.sh" --json --backend evdi; then
  echo "[virtual-deps] EVDI installed/loaded, but runtime prerequisites are incomplete." >&2
  exit 1
fi

echo "[virtual-deps] EVDI installation and module load completed"
