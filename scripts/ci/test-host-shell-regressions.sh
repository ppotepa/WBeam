#!/usr/bin/env bash
# Exercise real CLI/installer control flow with isolated build/network fixtures.
set -Eeuo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
runtime="$tmp/runtime"
mkdir -p "$runtime/host/rust/target/release" "$runtime/host/scripts" "$runtime/scripts" \
  "$runtime/config" "$tmp/bin" "$tmp/config" "$tmp/lib"
cp "$ROOT_DIR/wbeam" "$runtime/wbeam"
cp "$ROOT_DIR/scripts/evdi-compat.sh" "$ROOT_DIR/scripts/android-lan-bind-policy.sh" "$runtime/scripts/"
cp "$ROOT_DIR/host/scripts/wbeam_config.sh" "$runtime/host/scripts/"
cp "$ROOT_DIR/config/wbeam.conf" "$runtime/config/"
if [[ -f "$ROOT_DIR/config/branding.sh" ]]; then cp "$ROOT_DIR/config/branding.sh" "$runtime/config/"; fi
export XDG_CONFIG_HOME="$tmp/config"
export WBEAM_TEST_CURL_LOG="$tmp/curl.log"
export WBEAM_TEST_CARGO_LOG="$tmp/cargo.log"
cat > "$tmp/bin/curl" <<'MOCK'
#!/bin/sh
printf '%s\n' "$@" >> "$WBEAM_TEST_CURL_LOG"
if [ "${WBEAM_TEST_CURL_FAILURE:-0}" = 1 ]; then exit 7; fi
printf '{"ok":true,"capture_mode":"wayland_portal","available_backends":["wayland_portal"]}\n'
MOCK
cat > "$tmp/bin/cargo" <<'MOCK'
#!/bin/sh
printf '%s\n' "$*" >> "$WBEAM_TEST_CARGO_LOG"
MOCK
cat > "$tmp/bin/pkg-config" <<'MOCK'
#!/bin/sh
exit 0
MOCK
cat > "$runtime/host/rust/target/release/wbeamd-server" <<'MOCK'
#!/bin/sh
printf '%s\n' "$@" > "$WBEAM_TEST_DAEMON_ARGS"
MOCK
cat > "$tmp/bin/adb" <<'MOCK'
#!/bin/sh
exit 0
MOCK
cat > "$tmp/bin/pkill" <<'MOCK'
#!/bin/sh
echo 'unsafe process-name kill' >&2
exit 93
MOCK
cat > "$tmp/bin/systemctl" <<'MOCK'
#!/bin/sh
printf 'inactive\n'
exit 3
MOCK
chmod +x "$tmp/bin/"* "$runtime/host/rust/target/release/wbeamd-server"
export PATH="$tmp/bin:$PATH"

# Probe returns daemon JSON, honors the configured endpoint and has a bounded
# request. It does not require the missing Python helper or start a daemon.
result="$(WBEAM_CONTROL_PORT=5511 "$runtime/wbeam" host probe --json)"
jq -e '.ok == true and .capture_mode == "wayland_portal"' <<<"$result" >/dev/null
grep -Fxq 'http://127.0.0.1:5511/v1/host-probe' "$WBEAM_TEST_CURL_LOG"
grep -Fxq -- '--max-time' "$WBEAM_TEST_CURL_LOG"
: > "$WBEAM_TEST_CURL_LOG"
WBEAM_CONTROL_BIND_ADDR=::1 "$runtime/wbeam" host probe > /dev/null
grep -Fxq 'http://[::1]:5001/v1/host-probe' "$WBEAM_TEST_CURL_LOG"
status=0
WBEAM_TEST_CURL_FAILURE=1 "$runtime/wbeam" host probe > "$tmp/probe.stdout" 2> "$tmp/probe.stderr" || status=$?
[[ "$status" -eq 1 && ! -s "$tmp/probe.stdout" ]]
grep -Fq 'Cannot read host capabilities' "$tmp/probe.stderr"
grep -Fq 'systemctl --user start wbeam-daemon.service' "$tmp/probe.stderr"
status=0
"$runtime/wbeam" host probe --unknown > /dev/null 2>&1 || status=$?
[[ "$status" -eq 2 ]]

# Explicit LAN control must reach the daemon CLI, not just its log line.
export WBEAM_TEST_DAEMON_ARGS="$tmp/daemon.args"
WBEAM_CONTROL_BIND_ADDR=192.0.2.10 WBEAM_ALLOW_UNAUTHENTICATED_LAN_CONTROL=1 \
  "$runtime/wbeam" host run > "$tmp/host-run.log"
grep -Fxq -- '--control-bind-address' "$WBEAM_TEST_DAEMON_ARGS"
grep -Fxq -- '192.0.2.10' "$WBEAM_TEST_DAEMON_ARGS"
grep -Fxq -- '--allow-unauthenticated-lan-control' "$WBEAM_TEST_DAEMON_ARGS"
: > "$WBEAM_TEST_CURL_LOG"
WBEAM_CONTROL_BIND_ADDR=192.0.2.10 "$runtime/wbeam" host status > /dev/null
grep -Fxq 'http://192.0.2.10:5001/status' "$WBEAM_TEST_CURL_LOG"
# A custom development directory selects EVDI; a runtime-only directory cannot
# silently produce a different capture binary for an explicit request.
touch "$tmp/lib/libevdi.so"
WBEAM_EVDI_LIB_DIR="$tmp/lib" "$runtime/wbeam" host build > "$tmp/build.log"
grep -Fq 'build --release -p wbeamd-streamer --no-default-features --features evdi' "$WBEAM_TEST_CARGO_LOG"
rm "$tmp/lib/libevdi.so"
touch "$tmp/lib/libevdi.so.1"
: > "$WBEAM_TEST_CARGO_LOG"
status=0
WBEAM_EVDI_LIB_DIR="$tmp/lib" "$runtime/wbeam" host build > "$tmp/runtime-only.log" 2>&1 || status=$?
[[ "$status" -ne 0 && ! -s "$WBEAM_TEST_CARGO_LOG" ]]
grep -Fq 'WBEAM_EVDI_LIB_DIR must contain libevdi.so' "$tmp/runtime-only.log"
touch "$tmp/lib/libevdi.so"
WBEAM_EVDI_LIB_DIR="$tmp/lib" WBEAM_HOST_STREAMER_EVDI=0 "$runtime/wbeam" host build > "$tmp/portal-build.log"
grep -Fxq 'build --release -p wbeamd-streamer --no-default-features' "$WBEAM_TEST_CARGO_LOG"
! grep -Fq -- '--features evdi' "$WBEAM_TEST_CARGO_LOG"

# The trusted LAN fallback needs independently opted-in API and stream binds.
# A remote address alone, or a single listener opt-in, is never sufficient.
source "$ROOT_DIR/scripts/android-lan-bind-policy.sh"
status=0
waybeam_require_trusted_lan_binds 192.0.2.10 2>"$tmp/lan-error.log" || status=$?
[[ "$status" -ne 0 ]]
grep -Fq 'WBEAM_CONTROL_BIND_ADDR' "$tmp/lan-error.log"
status=0
WBEAM_CONTROL_BIND_ADDR=192.0.2.10 WBEAM_ALLOW_UNAUTHENTICATED_LAN_CONTROL=1 \
WBEAM_STREAM_BIND_ADDR=127.0.0.1 WBEAM_ALLOW_UNAUTHENTICATED_LAN_STREAM=1 \
  waybeam_require_trusted_lan_binds 192.0.2.10 2>"$tmp/lan-stream-error.log" || status=$?
[[ "$status" -ne 0 ]]
grep -Fq 'WBEAM_STREAM_BIND_ADDR' "$tmp/lan-stream-error.log"
WBEAM_CONTROL_BIND_ADDR=0.0.0.0 WBEAM_ALLOW_UNAUTHENTICATED_LAN_CONTROL=1 \
WBEAM_STREAM_BIND_ADDR=192.0.2.10 WBEAM_ALLOW_UNAUTHENTICATED_LAN_STREAM=1 \
  waybeam_require_trusted_lan_binds 192.0.2.10

# Installer previews are non-mutating and show exact service overrides.
installer="$ROOT_DIR/scripts/install-wizard.sh"
bash "$installer" --dry-run --backend wayland --skip-system-deps --skip-build --skip-device > "$tmp/portal-unit.log"
grep -Fq 'Environment=WBEAM_CAPTURE_BACKEND=wayland_portal' "$tmp/portal-unit.log"
bash "$installer" --dry-run --backend evdi --skip-system-deps --skip-build --skip-device > "$tmp/evdi-unit.log"
grep -Fq 'Environment=WBEAM_CAPTURE_BACKEND=evdi' "$tmp/evdi-unit.log"
WBEAM_STREAM_BIND_ADDR=192.0.2.10 WBEAM_ALLOW_UNAUTHENTICATED_LAN_STREAM=1 \
WBEAM_CONTROL_BIND_ADDR=192.0.2.10 WBEAM_ALLOW_UNAUTHENTICATED_LAN_CONTROL=1 \
  bash "$installer" --dry-run --backend wayland --skip-system-deps --skip-build --skip-device > "$tmp/bind-unit.log"
grep -Fq 'Environment="WBEAM_STREAM_BIND_ADDR=192.0.2.10"' "$tmp/bind-unit.log"
grep -Fq 'Environment="WBEAM_ALLOW_UNAUTHENTICATED_LAN_STREAM=1"' "$tmp/bind-unit.log"
grep -Fq 'Environment="WBEAM_CONTROL_BIND_ADDR=192.0.2.10"' "$tmp/bind-unit.log"
grep -Fq 'Environment="WBEAM_ALLOW_UNAUTHENTICATED_LAN_CONTROL=1"' "$tmp/bind-unit.log"
status=0
WBEAM_STREAM_BIND_ADDR=$'127.0.0.1\n[Unit]' \
  bash "$installer" --dry-run --backend wayland --skip-system-deps --skip-build --skip-device > "$tmp/invalid-unit.log" 2>&1 || status=$?
[[ "$status" -ne 0 ]]
grep -Fq 'must not contain a newline' "$tmp/invalid-unit.log"
status=0
bash "$installer" --dry-run --backend x11 --skip-device > "$tmp/x11.log" 2>&1 || status=$?
[[ "$status" -eq 2 ]]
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
  eval "$(shell_function devtool adb_connected_serials)"
  eval "$(shell_function redeploy-local adb_connected_serials_retry)"
  eval "$(shell_function scripts/install-wizard.sh adb_rows)"
  eval "$(shell_function scripts/install-wizard.sh one_connection_per_device)"
  eval "$(shell_function scripts/install-wizard.sh select_adb_device)"

  : > "$WBEAM_TEST_DEVICES"
  for list in android_connected_serials adb_connected_serials adb_connected_serials_retry; do
    [[ "$($list | wc -l)" -eq 0 ]]
  done
  printf '%s\tdevice\nR58M\tunauthorized\nX1\tdevice\n' "$wifi" > "$WBEAM_TEST_DEVICES"
  for list in android_connected_serials adb_connected_serials adb_connected_serials_retry; do
    [[ "$($list)" == "$wifi"$'\n'X1 ]]
  done
  [[ "$(WBEAM_ANDROID_SERIALS="$wifi,X1" android_connected_serials)" == "$wifi"$'\n'X1 ]]
  [[ "$(WBEAM_ANDROID_SERIALS='A1 B2;C3' android_connected_serials)" == $'A1\nB2\nC3' ]]

  # shellcheck disable=SC2034 # Read by the function under test.
  INSTALLED_MODE=1
  android_deploy() { adb -s "$ANDROID_SERIAL" shell true; echo "$ANDROID_SERIAL"; }
  [[ "$(android_deploy_all < /dev/null)" == "$wifi"$'\n'X1 ]]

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
mkdir -p "$wizard_tree/scripts" "$tmp/evdi-bin"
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
  BACKEND=wayland install_system_deps > "$tmp/portal-install.out" 2>&1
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
# Diagnostics of an installed package: the package directory is read-only for
# its user, so they go to the user's state directory; a checkout keeps .logs.
(
  export HOME="$tmp/diag-home" XDG_STATE_HOME="$tmp/diag-state" CONTROL_PORT=5001
  mkdir -p "$tmp/read-only-package" "$tmp/checkout"
  chmod 555 "$tmp/read-only-package"
  eval "$(shell_function wbeam print_control_unreachable_diagnostics)"
  # Root writes into a 555 directory anyway, so the package half runs only when
  # the directory is really unwritable for this user (CI runs as root).
  if [[ ! -w "$tmp/read-only-package" ]]; then
    ROOT_DIR="$tmp/read-only-package"
    print_control_unreachable_diagnostics > "$tmp/diag-package.out" 2>&1
    grep -Fq "Diagnostics saved to: $tmp/diag-state/wbeam/logs/wbeam-daemon-status.log" "$tmp/diag-package.out"
    grep -Fq 'control API unreachable on 127.0.0.1:5001' "$tmp/diag-state/wbeam/logs/wbeam-daemon-status.log"
    [[ ! -e "$tmp/read-only-package/.logs" ]]
  fi
  chmod 755 "$tmp/read-only-package"
  ROOT_DIR="$tmp/checkout"
  print_control_unreachable_diagnostics > "$tmp/diag-checkout.out" 2>&1
  grep -Fq "Diagnostics saved to: $tmp/checkout/.logs/wbeam-daemon-status.log" "$tmp/diag-checkout.out"
)
# The wizard's own user unit names the daemon program in a quoted ExecStart, a
# ConditionPathExists and a quoted WBEAM_ROOT. A checkout whose path has a space
# and a percent sign must reach systemd unchanged, with % doubled. A dollar sign
# stays single in the program word: systemd does not substitute variables there.
(
  tree="$tmp/wb root 100%\$x/tree"
  mkdir -p "$tree/scripts" "$tree/host/scripts"
  cp "$ROOT_DIR/scripts/evdi-compat.sh" "$tree/scripts/"
  sed '$d' "$ROOT_DIR/scripts/install-wizard.sh" > "$tree/scripts/install-wizard.sh"
  source "$tree/scripts/install-wizard.sh"
  CONTROL_PORT=5001 STREAM_PORT=5000 BACKEND=wayland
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
# The first Android build has only the command-line tools. sdkmanager stops reading
# the answers early, which must not end the build. Its own failure must.
sdk="$tmp/sdk"; manager="$sdk/cmdline-tools/latest/bin/sdkmanager"
mkdir -p "$(dirname "$manager")" "$runtime/android"
cat > "$manager" <<'MOCK'
#!/bin/sh
read -r answer
[ "${WBEAM_TEST_SDK_FAILURE:-0}" = 0 ] || exit 4
mkdir -p "${1#--sdk_root=}/platform-tools"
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

echo '[host-shell][PASS] live probe, explicit EVDI builds, backend pinning, safe opt-in propagation and retained X11 gate, device lists, Debian EVDI load, diagnostics location'
