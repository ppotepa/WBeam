#!/usr/bin/env bash
# The command line tool and the installer, with stand-ins for adb, systemd and builds.
set -Eeuo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
trap 'echo "[host-shell][FAIL] line $LINENO" >&2' ERR
export XDG_CONFIG_HOME="$tmp/config" XDG_RUNTIME_DIR="$tmp/run" XDG_STATE_HOME="$tmp/state" XDG_DATA_HOME="$tmp/data"
runtime="$tmp/runtime"
mkdir -p "$runtime/host/scripts" "$runtime/host/rust/target/release" "$runtime/config" "$tmp/bin" "$tmp/run"
cp "$ROOT_DIR/wbeam" "$runtime/"
cp "$ROOT_DIR/host/scripts/"*.sh "$runtime/host/scripts/"
cp "$ROOT_DIR/config/wbeam.conf" "$runtime/config/"

# Requests carry the secret in a file, never on the command line.
cat > "$tmp/bin/curl" <<'MOCK'
#!/bin/sh
printf '%s\n' "$@" > "$WBEAM_TEST_CURL_LOG"
[ "${WBEAM_TEST_CURL_FAILURE:-0}" = 0 ] || exit 22
printf '{"ok":true,"build_revision":"0.1.3.abcde"}'
MOCK
chmod +x "$tmp/bin/curl"
export PATH="$tmp/bin:$PATH" WBEAM_TEST_CURL_LOG="$tmp/curl.log"
printf 'Authorization: Bearer 0123456789abcdef0123456789abcdef\n' > "$tmp/run/wbeam-api-header"
[[ "$(WBEAM_CONTROL_PORT=5511 "$runtime/wbeam" host probe --json)" == *'"ok":true'* ]]
grep -Fxq 'http://127.0.0.1:5511/v1/host-probe' "$tmp/curl.log"
grep -Fxq "@$tmp/run/wbeam-api-header" "$tmp/curl.log"
if grep -q 0123456789abcdef "$tmp/curl.log"; then false; fi
if WBEAM_TEST_CURL_FAILURE=1 "$runtime/wbeam" host probe 2> "$tmp/probe.err"; then false; fi
grep -Fq './waybeam host start' "$tmp/probe.err"
status=0; "$runtime/wbeam" host probe --unknown 2>/dev/null || status=$?
[[ "$status" -eq 2 ]]
# A package has no ./waybeam; the panel starts its service.
echo 'WBEAM_VERSION=0.1.3' > "$runtime/VERSION.txt"
if WBEAM_TEST_CURL_FAILURE=1 "$runtime/wbeam" status 2> "$tmp/status.err"; then false; fi
grep -Fq 'press Turn on' "$tmp/status.err"
rm "$runtime/VERSION.txt"

# Right after rustup, its programs are not on the path of the open terminal yet.
mkdir -p "$tmp/plain" "$tmp/rustup/.cargo/bin"
for program in bash sh cat dirname readlink sed head tee tr git id awk; do
  ln -s "$(command -v "$program")" "$tmp/plain/$program"
done
printf '#!/bin/sh\nexit 0\n' > "$tmp/plain/pkg-config"
printf '#!/bin/sh\necho "stand-in cargo $*"\n' > "$tmp/rustup/.cargo/bin/cargo"
chmod +x "$tmp/plain/pkg-config" "$tmp/rustup/.cargo/bin/cargo"
HOME="$tmp/rustup" PATH="$tmp/plain" "$runtime/wbeam" host build > "$tmp/host-build.log"
grep -Fq 'stand-in cargo build' "$tmp/host-build.log"
rm "$runtime/.wbeam_build_version"

# Uninstall takes the panel's data too; its preview takes nothing and says so.
printf '#!/bin/sh\n' > "$tmp/bin/systemctl"
cp "$tmp/bin/systemctl" "$tmp/bin/sudo"
chmod +x "$tmp/bin/systemctl" "$tmp/bin/sudo"
kept=("$XDG_DATA_HOME/com.wbeam.desktop" "$tmp/cache/com.wbeam.desktop" "$XDG_STATE_HOME/wbeam")
mkdir -p "$tmp/home" "${kept[@]}"
HOME="$tmp/home" XDG_CACHE_HOME="$tmp/cache" "$runtime/wbeam" uninstall --dry-run > "$tmp/uninstall.log"
grep -Fq 'Nothing was changed' "$tmp/uninstall.log"
if grep -Fq 'are gone' "$tmp/uninstall.log"; then false; fi
for directory in "${kept[@]}"; do [[ -d "$directory" ]]; done
HOME="$tmp/home" XDG_CACHE_HOME="$tmp/cache" "$runtime/wbeam" uninstall > /dev/null
for directory in "${kept[@]}"; do [[ ! -e "$directory" ]]; done
rm "$tmp/bin/systemctl" "$tmp/bin/sudo"

# A port that another account listens on gets no request, and so no secret. The
# listener is real; a stand-in for `id` makes this user another one.
python3 -c 'import socket, time
s = socket.socket(); s.bind(("127.0.0.1", 0)); s.listen()
print(s.getsockname()[1], flush=True); time.sleep(30)' > "$tmp/port" &
listener=$!
for _ in $(seq 100); do [[ -s "$tmp/port" ]] && break; sleep 0.1; done
port="$(cat "$tmp/port")"
WBEAM_CONTROL_PORT="$port" "$runtime/wbeam" host probe > /dev/null
rm "$tmp/curl.log"
printf '#!/bin/sh\necho 4242\n' > "$tmp/bin/id"; chmod +x "$tmp/bin/id"
if WBEAM_CONTROL_PORT="$port" "$runtime/wbeam" host probe 2> "$tmp/probe.err"; then false; fi
[[ ! -e "$tmp/curl.log" ]]
grep -Fq 'another account' "$tmp/probe.err"
# The installer stops before it builds anything, and names the way out.
printf '#!/bin/sh\n' > "$tmp/bin/systemctl"; chmod +x "$tmp/bin/systemctl"
if HOME="$tmp/home" WBEAM_CONTROL_PORT="$port" bash "$ROOT_DIR/scripts/install-wizard.sh" \
  --yes --skip-system-deps --skip-build --skip-device > /dev/null 2> "$tmp/install.err"; then false; fi
grep -Fq -- '--control-port' "$tmp/install.err"
rm "$tmp/bin/id" "$tmp/bin/systemctl"
kill "$listener"

# The user's settings go before the defaults, but never decide the version.
mkdir -p "$XDG_CONFIG_HOME/wbeam"
printf 'WBEAM_CONTROL_PORT = "5600"\nWBEAM_VERSION_BASE=9.9.9\n' > "$XDG_CONFIG_HOME/wbeam/wbeam.conf"
printf '#!/bin/sh\nprintf "%%s " "$@"\n' > "$runtime/host/rust/target/release/wbeamd-server"
chmod +x "$runtime/host/rust/target/release/wbeamd-server"
[[ "$("$runtime/wbeam" host run)" == "--control-port 5600 --stream-port 5000 --root $runtime " ]]
[[ "$("$runtime/wbeam" version)" == "$(sed -n 's/^WBEAM_VERSION_BASE=//p' "$ROOT_DIR/config/wbeam.conf")."* ]]
rm "$XDG_CONFIG_HOME/wbeam/wbeam.conf"

# The installer's preview changes nothing. Only an explicit choice fixes the
# source of the picture; otherwise the service follows the desktop.
installer="$ROOT_DIR/scripts/install-wizard.sh"
bash "$installer" --dry-run --skip-system-deps --skip-build --skip-device > "$tmp/auto.log"
if grep -Fq WBEAM_CAPTURE_BACKEND "$tmp/auto.log"; then false; fi
# The installer builds everything, so that nothing is missing later: the menu
# entry has no terminal to build the panel in, and the panel can't build the app.
bash "$installer" --dry-run --skip-system-deps > "$tmp/build.log"
grep -Fq 'desktop.sh --build' "$tmp/build.log"
grep -Fq 'wbeam android build' "$tmp/build.log"
# Building it needs no desktop and opens nothing.
mkdir -p "$runtime/desktop/apps/desktop-tauri" "$tmp/tools"
cp "$ROOT_DIR/desktop.sh" "$runtime/"
touch "$runtime/desktop/apps/desktop-tauri/package-lock.json"
printf '#!/bin/sh\necho 22\n' > "$tmp/tools/node"
printf '#!/bin/sh\nexit 0\n' > "$tmp/tools/npm"
printf '#!/bin/sh\necho "cargo $*"\n' > "$tmp/tools/cargo"
chmod +x "$tmp/tools/"*
env -u DISPLAY -u WAYLAND_DISPLAY PATH="$tmp/tools:$PATH" bash "$runtime/desktop.sh" --build > "$tmp/panel.log"
grep -Fq 'cargo build --release' "$tmp/panel.log"
bash "$installer" --dry-run --backend evdi --skip-system-deps --skip-build --skip-device > "$tmp/evdi.log"
grep -Fq 'Environment=WBEAM_CAPTURE_BACKEND=evdi' "$tmp/evdi.log"
[[ ! -e "$XDG_DATA_HOME/applications" ]]
status=0; bash "$installer" --dry-run --backend x11 > /dev/null 2>&1 || status=$?
[[ "$status" -ne 0 ]]

# Ports chosen at installation are the ones that ./waybeam and the panel use
# afterwards, and a later run of the installer keeps them.
printf '#!/bin/sh\n' > "$tmp/bin/systemctl"; chmod +x "$tmp/bin/systemctl"
setup=(--yes --skip-system-deps --skip-build --skip-device)
HOME="$tmp/home" bash "$installer" "${setup[@]}" --control-port 5601 --stream-port=5600 > /dev/null
"$runtime/wbeam" host probe > /dev/null
grep -Fxq 'http://127.0.0.1:5601/v1/host-probe' "$tmp/curl.log"
HOME="$tmp/home" bash "$installer" "${setup[@]}" > /dev/null
grep -Eq 'run_wbeamd.sh" 5601 5600$' "$tmp/home/.config/systemd/user/wbeam-daemon.service"
rm -r "$tmp/bin/systemctl" "$XDG_CONFIG_HOME/wbeam" "$XDG_DATA_HOME/applications" "$XDG_DATA_HOME/icons"

# Device lists: Wi-Fi serials can contain a space, and an empty list has no rows.
mkdir -p "$tmp/adb"
wifi='adb-TESTPAD1-aB3dE9 (2)._adb-tls-connect._tcp'
cat > "$tmp/adb/adb" <<'MOCK'
#!/bin/sh
case "$1:$3" in
  devices:*) echo "List of devices attached"; cat "$WBEAM_TEST_DEVICES"; echo ;;
  *:shell)
    cat >/dev/null # like the real one, takes whatever is on stdin
    case "$5:$2" in ro.serialno:X1) echo X1 ;; ro.serialno:*) echo SAME ;; esac ;;
esac
MOCK
chmod +x "$tmp/adb/adb"
export WBEAM_TEST_DEVICES="$tmp/devices"
shell_function() { awk -v start="$2() {" '$0 == start { on = 1 } on { print } on && $0 == "}" { exit }' "$ROOT_DIR/$1"; }
(
  PATH="$tmp/adb:$PATH"
  require_cmd() { :; }
  sleep() { :; }
  eval "$(shell_function wbeam android_connected_serials)"
  eval "$(shell_function wbeam android_deploy_all)"
  eval "$(shell_function wbeam fail)"
  eval "$(shell_function scripts/install-wizard.sh adb_rows)"
  eval "$(shell_function scripts/install-wizard.sh one_connection_per_device)"
  eval "$(shell_function scripts/install-wizard.sh select_adb_device)"

  : > "$WBEAM_TEST_DEVICES"
  [[ "$(android_connected_serials | wc -l)" -eq 0 ]]
  printf '%s\tdevice\nR58M\tunauthorized\nX1\tdevice\n' "$wifi" > "$WBEAM_TEST_DEVICES"
  [[ "$(android_connected_serials)" == "$wifi"$'\n'X1 ]]
  [[ "$(WBEAM_ANDROID_SERIALS="$wifi,X1" android_connected_serials)" == "$wifi"$'\n'X1 ]]
  [[ "$(WBEAM_ANDROID_SERIALS='A1 B2;C3' android_connected_serials)" == $'A1\nB2\nC3' ]]

  # shellcheck disable=SC2034 # Read by the function under test.
  INSTALLED_MODE=1
  android_install() { echo "$ANDROID_SERIAL"; }
  android_launch() { [[ "$ANDROID_SERIAL" != "${NOT_THIS:-}" ]]; }
  [[ "$(android_deploy_all < /dev/null)" == "$wifi"$'\n'X1 ]]
  # One device that fails does not keep the app from the others.
  if deployed="$(NOT_THIS="$wifi" android_deploy_all 2>/dev/null)"; then exit 1; fi
  [[ "$deployed" == "$wifi"$'\n'X1 ]]

  ANDROID_SERIAL="$wifi" SELECTED_ANDROID_SERIAL=""
  select_adb_device
  [[ "$SELECTED_ANDROID_SERIAL" == "$wifi" ]]

  # One device over a cable and over Wi-Fi is not a choice.
  is_interactive() { return 1; }
  err() { :; }
  printf 'X1\tdevice\n' >> "$WBEAM_TEST_DEVICES"
  ANDROID_SERIAL=""
  if select_adb_device; then exit 1; fi
  printf '%s\tdevice\nUSB2\tdevice\n' "$wifi" > "$WBEAM_TEST_DEVICES"
  SELECTED_ANDROID_SERIAL=""
  select_adb_device
  [[ "$SELECTED_ANDROID_SERIAL" == "$wifi" ]]
  [[ "$(printf 'emulator-5554\nemulator-5556\n' | one_connection_per_device | wc -l)" -eq 2 ]]
)
# Debian's EVDI install also loads the module now and at every start; the
# portal backend runs none of it. The wizard is sourced from a copy whose
# last line (main) is dropped, so its ROOT_DIR finds evdi-compat.sh there.
[[ "$(tail -n 1 "$ROOT_DIR/scripts/install-wizard.sh")" == 'main "$@"' ]]
wizard_tree="$tmp/wizard-tree"
mkdir -p "$wizard_tree/scripts" "$wizard_tree/host/scripts" "$tmp/evdi-bin"
cp "$ROOT_DIR/host/scripts/wbeam_config.sh" "$wizard_tree/host/scripts/"
cp "$ROOT_DIR/scripts/evdi-compat.sh" "$wizard_tree/scripts/"
sed '$d' "$ROOT_DIR/scripts/install-wizard.sh" > "$wizard_tree/scripts/install-wizard.sh"
cat > "$tmp/evdi-bin/sudo" <<'MOCK'
#!/bin/sh
printf 'sudo %s\n' "$*" >> "$WBEAM_TEST_EVDI_LOG"
[ "$1" != "${WBEAM_TEST_FAIL:-}" ] || exit 1
MOCK
for command in apt-get modprobe udevadm; do
  cat > "$tmp/evdi-bin/$command" <<'MOCK'
#!/bin/sh
printf '%s %s\n' "${0##*/}" "$*" >> "$WBEAM_TEST_EVDI_LOG"
[ "${0##*/}" != "${WBEAM_TEST_FAIL:-}" ] || exit 1
MOCK
done
chmod +x "$tmp/evdi-bin/"*
evdi_log="$tmp/evdi-steps.log"
(
  export PATH="$tmp/evdi-bin:$PATH" WBEAM_TEST_EVDI_LOG="$evdi_log"
  source "$wizard_tree/scripts/install-wizard.sh"
  # As root, the real with_sudo would run the configuration step itself and write
  # /etc. Always go through the fake sudo, which records and never runs anything.
  with_sudo() { run_cmd sudo "$@"; }
  DISTRO_ID=debian DISTRO_VERSION=13 SKIP_SYSTEM_DEPS=0 DEVICE_ONLY=0
  BACKEND=evdi DRY_RUN=0
  install_system_deps > "$tmp/evdi-install.out" 2>&1
  grep -Fq 'evdi-dkms' "$evdi_log"
  for package in gstreamer1.0-plugins-base gstreamer1.0-plugins-bad gstreamer1.0-pipewire pkexec; do
    grep -Eq "apt-get install .* $package( |\$)" "$evdi_log"
  done
  grep -Fq 'modprobe evdi initial_device_count=4' "$evdi_log"
  grep -Fq 'udevadm control --reload-rules' "$evdi_log"
  grep -Fq 'evdi_write_configuration' "$evdi_log"

  : > "$evdi_log"
  BACKEND=auto install_system_deps > "$tmp/portal-install.out" 2>&1
  [[ -s "$evdi_log" ]] && ! grep -Eq 'modprobe|udevadm|evdi' "$evdi_log"

  : > "$evdi_log"
  BACKEND=evdi DRY_RUN=1 install_system_deps > "$tmp/evdi-dry-run.out" 2>&1
  [[ ! -s "$evdi_log" ]]
  grep -Fq 'DRY-RUN: sudo modprobe evdi initial_device_count=4' "$tmp/evdi-dry-run.out"

  # A failed modprobe or reload warns with the next step and never stops the install.
  BACKEND=evdi DRY_RUN=0
  : > "$evdi_log"
  WBEAM_TEST_FAIL=modprobe install_system_deps > "$tmp/evdi-modprobe-fail.out" 2>&1
  grep -Fq 'WARN' "$tmp/evdi-modprobe-fail.out"
  grep -Fq 'sudo modprobe evdi initial_device_count=4' "$tmp/evdi-modprobe-fail.out"
  : > "$evdi_log"
  WBEAM_TEST_FAIL=udevadm install_system_deps > "$tmp/evdi-udev-fail.out" 2>&1
  grep -Fq 'WARN' "$tmp/evdi-udev-fail.out"
  grep -Fq 'modprobe evdi initial_device_count=4' "$evdi_log"
)
# The wizard's own user unit names the daemon program in a quoted ExecStart, a
# ConditionPathExists and a quoted WBEAM_ROOT. A checkout whose path has a space
# and a percent sign must reach systemd unchanged, with % doubled. A dollar sign
# stays single in the program word: systemd does not substitute variables there.
(
  tree="$tmp/wb root 100%\$x/tree"
  mkdir -p "$tree/scripts" "$tree/host/scripts" "$tree/config" "$tree/docs/assets"
  cp "$ROOT_DIR/config/waybeam.desktop" "$tree/config/"
  touch "$tree/docs/assets/wbeam.svg"
  cp "$ROOT_DIR/scripts/evdi-compat.sh" "$tree/scripts/"
  cp "$ROOT_DIR/host/scripts/wbeam_config.sh" "$tree/host/scripts/"
  sed '$d' "$ROOT_DIR/scripts/install-wizard.sh" > "$tree/scripts/install-wizard.sh"
  source "$tree/scripts/install-wizard.sh"
  CONTROL_PORT=5001 STREAM_PORT=5000 BACKEND=auto
  service_unit_content > "$tmp/wizard-unit.out"
  grep -Fxq "ConditionPathExists=$tmp/wb root 100%%\$x/tree/host/scripts/run_wbeamd.sh" "$tmp/wizard-unit.out"
  grep -Fxq "ExecStart=\"$tmp/wb root 100%%\$x/tree/host/scripts/run_wbeamd.sh\" 5001 5000" "$tmp/wizard-unit.out"
  grep -Fxq "Environment=\"WBEAM_ROOT=$tmp/wb root 100%%\$x/tree\"" "$tmp/wizard-unit.out"
  awk '/^\[Service\]/{exit} /^ConditionPathExists=/{found=1} END{exit !found}' "$tmp/wizard-unit.out"
  # systemd must parse the same unit: a stub at the daemon path makes verify
  # check the syntax instead of reporting a missing program.
  if command -v systemd-analyze >/dev/null 2>&1; then
    printf '#!/bin/sh\nexit 0\n' > "$tree/host/scripts/run_wbeamd.sh"
    chmod +x "$tree/host/scripts/run_wbeamd.sh"
    mkdir -p "$tmp/wizard-verify"
    cp "$tmp/wizard-unit.out" "$tmp/wizard-verify/wbeam-wizard-test.service"
    systemd-analyze verify "$tmp/wizard-verify/wbeam-wizard-test.service" > "$tmp/wizard-verify.out" 2>&1
  fi
)
# The menu entry starts the panel, also from a path with a space, a quote and a
# dollar sign. (GLib itself can't start programs with a percent sign in the path.)
(
  tree="$tmp/wb \"root\" \$x/tree"
  mkdir -p "$tree/scripts" "$tree/host/scripts" "$tree/config" "$tree/docs/assets"
  cp "$ROOT_DIR/scripts/evdi-compat.sh" "$tree/scripts/"
  cp "$ROOT_DIR/host/scripts/wbeam_config.sh" "$tree/host/scripts/"
  cp "$ROOT_DIR/config/waybeam.desktop" "$tree/config/"
  touch "$tree/docs/assets/wbeam.svg"
  sed '$d' "$ROOT_DIR/scripts/install-wizard.sh" > "$tree/scripts/install-wizard.sh"
  printf '#!/bin/sh\necho started > "$WBEAM_TEST_STARTED"\n' > "$tree/desktop.sh"
  chmod +x "$tree/desktop.sh"
  source "$tree/scripts/install-wizard.sh"
  install_menu_entry
  entry="$XDG_DATA_HOME/applications/waybeam.desktop"
  if command -v desktop-file-validate >/dev/null 2>&1; then desktop-file-validate "$entry"; fi
  if python3 -c 'import gi; gi.require_version("Gio", "2.0")' 2>/dev/null; then
    export WBEAM_TEST_STARTED="$tmp/started"
    python3 -c 'import sys; from gi.repository import Gio; Gio.DesktopAppInfo.new_from_filename(sys.argv[1]).launch([], None)' "$entry"
    for _ in 1 2 3 4 5 6 7 8 9 10; do [[ -s "$tmp/started" ]] && break; sleep 0.2; done
    [[ -s "$tmp/started" ]]
  fi
)
# The first Android build has only the command-line tools. sdkmanager stops reading
# the answers early, which must not end the build. Its own failure must.
sdk="$tmp/sdk"; manager="$sdk/cmdline-tools/latest/bin/sdkmanager"
mkdir -p "$(dirname "$manager")" "$runtime/android" "$sdk/platform-tools"
cat > "$manager" <<'MOCK'
#!/bin/sh
read -r answer
[ "${WBEAM_TEST_SDK_FAILURE:-0}" = 0 ] || exit 4
touch "${1#--sdk_root=}/platform-tools/adb"
MOCK
printf '#!/bin/sh\necho gradle >> "$WBEAM_TEST_GRADLE_LOG"\n' > "$runtime/android/gradlew"
chmod +x "$manager"
export WBEAM_TEST_GRADLE_LOG="$tmp/gradle.log"
android_build() { ANDROID_HOME="$sdk" WBEAM_ANDROID_JAVA_HOME="$tmp" "$runtime/wbeam" android build > "$tmp/android.log" 2>&1; }
android_build || { echo '[host-shell-regressions][FAIL] the first Android build stops after the SDK packages' >&2; tail -5 "$tmp/android.log" >&2; exit 1; }
[[ -s "$WBEAM_TEST_GRADLE_LOG" ]]
rm "$WBEAM_TEST_GRADLE_LOG"
if WBEAM_TEST_SDK_FAILURE=1 android_build; then echo '[host-shell-regressions][FAIL] a failed SDK download is ignored' >&2; exit 1; fi
[[ ! -e "$WBEAM_TEST_GRADLE_LOG" ]]

# Java from PATH, as on Debian and Ubuntu: 17 to 21 are accepted, others are not.
(
  source <(awk '/^android_select_java_home\(\)/,/^}/' "$ROOT_DIR/wbeam" | sed 's#/usr/lib/jvm/#/nonexistent/#')
  unset WBEAM_ANDROID_JAVA_HOME
  java() { printf 'openjdk version "%s" 2026-11-17\nOpenJDK Runtime Environment\n' "$version_text" >&2; }
  for version_text in 17.0.21.1 21.0.5 21; do
    result="$(android_select_java_home 2>&1)" || true
    [[ -z "$result" ]] || { echo "[host-shell-regressions][FAIL] Java $version_text is refused: $result" >&2; exit 1; }
  done
  for version_text in 1.8.0_402 11.0.25 25.0.1; do
    result="$(android_select_java_home 2>&1)" || true
    [[ "$result" == *'unsupported Java'* ]] || { echo "[host-shell-regressions][FAIL] Java $version_text is accepted" >&2; exit 1; }
  done
)

echo '[host-shell][PASS]'
