#!/usr/bin/env bash
# EVDI helpers shared by the CLI, the desktop Host setup and the installers.
# All but the last three only read. No DKMS builds, kernel patching or reboot here.

# The streamer opens the library when it needs it, in this order.
evdi_find_runtime_library() {
  local directory name found
  for name in libevdi.so.1 libevdi.so.0 libevdi.so; do
    for directory in /usr/lib64 /usr/lib \
      /usr/lib/x86_64-linux-gnu /usr/lib/aarch64-linux-gnu \
      /usr/libexec/displaylink /usr/local/lib64 /usr/local/lib; do
      if [[ -f "$directory/$name" ]]; then
        printf '%s\n' "$directory/$name"
        return 0
      fi
    done
  done
  found="$(ldconfig -p 2>/dev/null | awk '$1 ~ /^libevdi\.so/ {print $NF; exit}' || true)"
  [[ -n "$found" && -f "$found" ]] && printf '%s\n' "$found"
}

# Use sysfs ancestry, not the DRM card number, to identify EVDI devices.
# Explicit path arguments also allow fixtures without touching the host kernel.
evdi_find_drm_devices() {
  local platform_root="${1:-/sys/bus/platform/devices}" dri_root="${2:-/dev/dri}"
  local device card name found=0
  for device in "$platform_root"/evdi*; do
    [[ -d "$device/drm" ]] || continue
    for card in "$device"/drm/card[0-9]*; do
      name="${card##*/}"
      [[ "$name" =~ ^card[0-9]+$ && -c "$dri_root/$name" ]] || continue
      printf '%s\n' "$dri_root/$name"
      found=1
    done
  done
  [[ "$found" -eq 1 ]]
}

evdi_device_accessible() {
  [[ -r "$1" && -w "$1" ]]
}

evdi_drm_runtime_issues() {
  local card found=0 accessible=0
  while IFS= read -r card; do
    [[ -n "$card" ]] || continue
    found=1
    if evdi_device_accessible "$card"; then accessible=1; fi
  done < <(evdi_find_drm_devices || true)
  if [[ "$found" -eq 0 ]]; then
    printf 'evdi-drm-device\n'
  elif [[ "$accessible" -eq 0 ]]; then
    printf 'evdi-drm-access\n'
  fi
}

evdi_find_build_log() {
  local kernel="$1" file
  # Prefer a DKMS log built for exactly the running kernel.
  for file in /var/lib/dkms/evdi/*/"$kernel"/*/log/make.log; do
    [[ -f "$file" && -r "$file" ]] || continue
    printf '%s\n' "$file"
    return 0
  done
  return 1
}

evdi_build_failure_reason() {
  local log_file="$1"
  [[ -f "$log_file" && -r "$log_file" ]] || {
    printf 'dkms-log-not-readable\n'
    return 0
  }
  if grep -Eqi '(Werror=sign-compare|comparison of integer expressions of different signedness)' "$log_file"; then
    printf 'dkms-kernel-api-sign-compare\n'
  elif grep -Eqi '(kernel-devel|linux-headers|No such file or directory|kernel headers)' "$log_file"; then
    printf 'dkms-kernel-headers-mismatch\n'
  elif grep -Eqi '(error:|fatal error:|make.*Error)' "$log_file"; then
    printf 'dkms-build-failed-other\n'
  else
    printf 'dkms-failure-unclassified\n'
  fi
}

evdi_write_file() {
  local path="$1" contents="$2" temporary
  if [[ "$DRY_RUN" -eq 1 ]]; then
    printf '[evdi-setup] DRY-RUN: write %s\n%s\n' "$path" "$contents"
    return 0
  fi
  mkdir -p "$(dirname "$path")" || return 1
  temporary="$(mktemp "${path}.XXXXXX")" || return 1
  if ! printf '%s\n' "$contents" > "$temporary" || ! chmod 0644 "$temporary"; then
    rm -f "$temporary"
    return 1
  fi
  mv -f "$temporary" "$path"
}

# What makes EVDI load at every start and lets the user open its devices.
evdi_write_configuration() {
  local config_root="${1:-/etc}" old_rule old_line filtered
  old_rule="$config_root/udev/rules.d/50-evdi.rules"
  old_line='KERNEL=="card[0-9]*", SUBSYSTEM=="drm", ATTRS{vendor}=="0x1d0f", MODE="0666"'
  # Remove only the unsafe line emitted by earlier versions. Preserve unrelated
  # administrator rules and keep a backup of the legacy file when migrating it.
  if [[ -f "$old_rule" ]] && grep -Fqx "$old_line" "$old_rule"; then
    if [[ "$DRY_RUN" -eq 1 ]]; then
      printf '[evdi-setup] DRY-RUN: remove legacy world-writable rule from %s\n' "$old_rule"
    else
      if [[ ! -e "$old_rule.wbeam-backup" ]]; then
        cp -p "$old_rule" "$old_rule.wbeam-backup" || return 1
      fi
      filtered="$(awk -v unsafe="$old_line" '$0 != unsafe' "$old_rule")" || return 1
      evdi_write_file "$old_rule" "$filtered" || return 1
    fi
  fi
  evdi_write_file "$config_root/modprobe.d/wbeam-evdi.conf" \
    $'# Managed by WayBeam EVDI setup\noptions evdi initial_device_count=4' || return 1
  evdi_write_file "$config_root/modules-load.d/wbeam-evdi.conf" \
    $'# Managed by WayBeam EVDI setup\nevdi' || return 1
  evdi_write_file "$config_root/udev/rules.d/70-wbeam-evdi.rules" \
    $'# Managed by WayBeam EVDI setup; match EVDI ancestry, never a physical GPU\nSUBSYSTEM=="drm", KERNEL=="card[0-9]*", KERNELS=="evdi*", GROUP="video", MODE="0660", TAG+="uaccess"' || return 1
}

# The packages load EVDI at most for a plugged-in DisplayLink dock. The caller
# has a with_sudo that runs its arguments as root.
load_evdi_at_every_start() {
  with_sudo bash -c 'source "$1" && DRY_RUN=0 evdi_write_configuration "$2"' \
    bash "$(realpath "${BASH_SOURCE[0]}")" "${1:-/etc}" &&
    with_sudo udevadm control --reload-rules
}
