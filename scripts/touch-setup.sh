#!/usr/bin/env bash
# Lets the user who is logged in at this computer create virtual input devices,
# which WayBeam needs to pass on touches from a device.
set -Eeuo pipefail

usage() {
  cat <<'HELP'
Usage: wbeam deps touch install|remove [--dry-run]

Install lets WayBeam create a virtual touch screen (/dev/uinput).
The permission belongs to your user account, not only to WayBeam: every program
that you run can then imitate a keyboard, a mouse or a touch screen, also in
windows that ask for a password. Steam sets the same permission.

Remove takes the permission back.
HELP
}

RULE_FILE=udev/rules.d/70-wbeam-touch.rules
MODULE_FILE=modules-load.d/wbeam-touch.conf

say() { printf '[touch-setup] %s\n' "$*"; }

# The outcome, which a preview does not have.
report() { [[ "$DRY_RUN" -eq 1 ]] || say "$@"; }

run() {
  if [[ "$DRY_RUN" -eq 1 ]]; then
    say "DRY-RUN: $*"
  else
    "$@"
  fi
}

write_file() {
  local path="$1" contents="$2" temporary
  if [[ "$DRY_RUN" -eq 1 ]]; then
    say "DRY-RUN: write $path"
    printf '%s\n' "$contents"
    return 0
  fi
  mkdir -p "$(dirname "$path")"
  temporary="$(mktemp "$path.XXXXXX")"
  printf '%s\n' "$contents" > "$temporary"
  chmod 0644 "$temporary"
  mv -f "$temporary" "$path"
}

apply_rules() {
  run udevadm control --reload-rules
  run udevadm trigger --action=change /sys/class/misc/uinput
  run udevadm settle --timeout=10
}

install_touch() {
  local config_root="$1"
  # The number matters: 73-seat-late.rules acts on the tag.
  write_file "$config_root/$RULE_FILE" \
    $'# Managed by WayBeam: the user at this computer may create input devices\nSUBSYSTEM=="misc", KERNEL=="uinput", TAG+="uaccess", OPTIONS+="static_node=uinput"'
  write_file "$config_root/$MODULE_FILE" $'# Managed by WayBeam\nuinput'
  run modprobe uinput
  apply_rules
  report 'Touch is allowed. "wbeam deps touch remove" takes the permission back.'
}

remove_touch() {
  local config_root="$1"
  run rm -f "$config_root/$RULE_FILE" "$config_root/$MODULE_FILE"
  apply_rules
  if command -v setfacl >/dev/null 2>&1; then
    run setfacl -b /dev/uinput
    report 'The permission is removed.'
  else
    report 'The permission ends when you restart the computer.'
  fi
}

touch_setup_main() {
  local action="${1:-}" DRY_RUN=0 config_root="${WBEAM_TOUCH_CONFIG_ROOT:-/etc}"
  case "$action" in
    install|remove) shift ;;
    --help|-h) usage; return 0 ;;
    *) usage >&2; return 2 ;;
  esac
  while (($#)); do
    case "$1" in
      --dry-run) DRY_RUN=1; shift ;;
      *) say "unknown option: $1" >&2; return 2 ;;
    esac
  done
  if [[ "$DRY_RUN" -eq 0 && "$(id -u)" -ne 0 ]]; then
    say 'ERROR: this needs administrator rights, run it with sudo' >&2
    return 1
  fi
  "${action}_touch" "$config_root"
  if [[ "$DRY_RUN" -eq 1 ]]; then say 'DRY-RUN completed, nothing was changed.'; fi
}

if [[ "${BASH_SOURCE[0]}" == "$0" ]]; then
  touch_setup_main "$@"
fi
