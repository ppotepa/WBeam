#!/usr/bin/env bash
# Fedora setup with a fake dnf and a fake os-release. Nothing is installed.
set -Eeuo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/bin"
printf 'ID=fedora\nVERSION_ID=43\n' > "$tmp/os-release"
cat > "$tmp/bin/dnf" <<'MOCK'
#!/bin/sh
printf 'dnf %s\n' "$*" >> "$WBEAM_TEST_DNF_LOG"
MOCK
cat > "$tmp/bin/groups" <<'MOCK'
#!/bin/sh
printf '%s : users wheel\n' "$1"
MOCK
chmod +x "$tmp/bin/"*
export PATH="$tmp/bin:$PATH" WBEAM_OS_RELEASE_FILE="$tmp/os-release" WBEAM_TEST_DNF_LOG="$tmp/dnf.log"

# The base list is what the Fedora runtime needs: the GStreamer plugins that
# the RPM requires, PipeWire's GStreamer source and polkit for pkexec. A minimal
# Fedora has no `which`, without which sdkmanager finds no Java.
bash "$ROOT_DIR/scripts/fedora-setup.sh" --dry-run --yes --no-android-sdk > "$tmp/base.out"
for package in gstreamer1-plugins-base gstreamer1-plugins-bad-free pipewire-gstreamer polkit which; do
  # As root there is no sudo in front of dnf, so both forms are accepted.
  grep -Eq "DRY-RUN: (sudo )?dnf install -y .* $package( |\$)" "$tmp/base.out"
done
echo '[fedora-setup][PASS] base dry run lists the runtime GStreamer, PipeWire and polkit packages'

# --evdi-only is the EVDI part alone: no base packages, group or Android SDK.
# Under pkexec the video group goes to the user named by PKEXEC_UID.
nobody_uid="$(getent passwd nobody | cut -d: -f3)"
bash "$ROOT_DIR/scripts/fedora-setup.sh" --help | grep -F -- '--evdi-only' >/dev/null
env -u SUDO_USER PKEXEC_UID="$nobody_uid" \
  bash "$ROOT_DIR/scripts/fedora-setup.sh" --dry-run --yes --evdi-only > "$tmp/evdi-only.out"
grep -Eq 'DRY-RUN: (sudo )?dnf install -y akmod-evdi' "$tmp/evdi-only.out"
! grep -Fq 'dnf install -y git' "$tmp/evdi-only.out"
! grep -Fq 'gstreamer1-devel' "$tmp/evdi-only.out"
! grep -Fq 'c-development' "$tmp/evdi-only.out"
! grep -Fq 'Android SDK root' "$tmp/evdi-only.out"
! grep -Fq 'EVDI package install skipped' "$tmp/evdi-only.out"
grep -Fq 'usermod -a -G video nobody' "$tmp/evdi-only.out"
env -u PKEXEC_UID SUDO_USER=alice \
  bash "$ROOT_DIR/scripts/fedora-setup.sh" --dry-run --yes --evdi-only > "$tmp/sudo-user.out"
grep -Fq 'usermod -a -G video alice' "$tmp/sudo-user.out"
echo '[fedora-setup][PASS] --evdi-only skips the base packages and takes the user from PKEXEC_UID'

# virtual-deps: with dnf refusing both EVDI packages, Fedora gets the third try,
# --evdi-only --yes; other distributions do not. apt-get is hidden from PATH so
# that dnf is the manager, and the recorder stands in for the real setup.
hostbin="$tmp/hostbin"
vbin="$tmp/vbin"
mkdir -p "$hostbin" "$vbin" "$tmp/tree/scripts"
for dir in /usr/local/bin /usr/bin /bin /usr/sbin /sbin; do
  [[ -d "$dir" ]] || continue
  for tool in "$dir"/*; do
    name="${tool##*/}"
    case "$name" in apt-get|yum|zypper|pacman) continue ;; esac
    [[ -e "$hostbin/$name" ]] || ln -s "$tool" "$hostbin/$name"
  done
done
cat > "$vbin/dnf" <<'MOCK'
#!/bin/sh
printf 'dnf %s\n' "$*" >> "$WBEAM_TEST_DNF_LOG"
case " $* " in *" akmod-evdi "*|*" evdi-dkms "*) exit 1 ;; esac
MOCK
cat > "$vbin/sudo" <<'MOCK'
#!/bin/sh
printf 'sudo %s\n' "$*" >> "$WBEAM_TEST_DNF_LOG"
[ "$1" = dnf ] || exit 0
shift
exec dnf "$@"
MOCK
cat > "$tmp/tree/scripts/fedora-setup.sh" <<'MOCK'
#!/bin/sh
printf '%s\n' "$*" >> "$WBEAM_TEST_EVDI_ONLY_LOG"
exit 1
MOCK
cp "$ROOT_DIR/scripts/virtual-deps-install.sh" "$ROOT_DIR/scripts/evdi-compat.sh" "$tmp/tree/scripts/"
printf 'ID=debian\nVERSION_ID=12\n' > "$tmp/debian-release"
chmod +x "$vbin/"* "$tmp/tree/scripts/fedora-setup.sh"
(
  export PATH="$vbin:$hostbin" WBEAM_TEST_DNF_LOG="$tmp/vd-dnf.log" WBEAM_TEST_EVDI_ONLY_LOG="$tmp/evdi-only-args.log"
  status=0
  WBEAM_OS_RELEASE_FILE="$tmp/os-release" bash "$tmp/tree/scripts/virtual-deps-install.sh" --yes > "$tmp/vd-fedora.out" 2>&1 || status=$?
  [[ "$status" -ne 0 ]]
  grep -Fq 'dnf install -y dkms' "$WBEAM_TEST_DNF_LOG"
  grep -Fxq -- '--evdi-only --yes' "$WBEAM_TEST_EVDI_ONLY_LOG"

  : > "$WBEAM_TEST_EVDI_ONLY_LOG"
  status=0
  WBEAM_OS_RELEASE_FILE="$tmp/debian-release" bash "$tmp/tree/scripts/virtual-deps-install.sh" --yes > "$tmp/vd-debian.out" 2>&1 || status=$?
  [[ "$status" -ne 0 && ! -s "$WBEAM_TEST_EVDI_ONLY_LOG" ]]
)
echo '[fedora-setup][PASS] --evdi-only pkexec user, base-free dry run, and the Fedora-only third EVDI try'
