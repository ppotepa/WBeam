#!/usr/bin/env bash
# Builds a package from stand-ins for the programs and looks into it.
set -Eeuo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
trap 'echo "[packages][FAIL] line $LINENO" >&2' ERR

mkdir -p "$tmp/target/release" "$tmp/out"
for program in wbeamd-server wbeamd-streamer wbeam-desktop-tauri; do
  cp "$(readlink -f "$(command -v ls)")" "$tmp/target/release/$program"
done
echo app > "$tmp/app.apk"
base="$(sed -n 's/^WBEAM_VERSION_BASE=//p' "$ROOT_DIR/config/wbeam.conf")"

look() {
  local root="$tmp/out/usr/lib/waybeam" program
  for program in wbeamd-server wbeamd-streamer wbeam-desktop-tauri; do [[ -x "$root/bin/$program" ]]; done
  [[ "$("$root/wbeam" version)" == "$base-rc.1" ]]
  # Every file that the installed scripts name is there.
  while IFS= read -r file; do
    [[ -e "$root/$file" ]] || { echo "[packages] $file is missing" >&2; false; }
  done < <(grep -hoE '(ROOT_DIR|SCRIPT_DIR/\.\.)\}?/(host|scripts|config|android)/[A-Za-z0-9_./-]+\.(sh|conf|apk)' \
    "$root/wbeam" "$root"/host/scripts/*.sh "$root"/scripts/*.sh |
    sed -E 's/^[^/]*(\/\.\.)?\///' | grep -vE 'install-wizard|build/outputs' | sort -u)
  # Users of packages do not have a source checkout.
  "$root/wbeam" host build 2>/dev/null && false
  grep -q '^Exec=waybeam-desktop$' "$tmp/out/usr/share/applications/waybeam.desktop"
  # Without it a device without USB debugging cannot be used.
  grep -q 'TAG+="uaccess"' "$tmp/out/usr/lib/udev/rules.d/70-wbeam-cable.rules"
  # KDE compares this with the real path of the program.
  [[ -x "$tmp/out$(sed -n 's/^Exec=//p' "$tmp/out/usr/share/applications/waybeam-streamer.desktop")" ]]
}

build() {
  WBEAM_SKIP_BUILD=1 WBEAM_TAG="v$base-rc.1" WBEAM_DIST_DIR="$tmp/dist" CARGO_TARGET_DIR="$tmp/target" \
    WBEAM_PANEL_TARGET_DIR="$tmp/target" bash "$ROOT_DIR/scripts/ci/build_package.sh" "$1" "$tmp/app.apk" > "$tmp/build.log" 2>&1 ||
    { tail -20 "$tmp/build.log" >&2; false; }
}

# The removal script, run with a stand-in that shows one program of this test
# as one of the package's: a removal ends it, an update leaves it.
removal() { # script, argument on an update, argument on a removal
  local program
  sleep 30 & program=$!
  printf '#!/bin/sh\nif [ "$1" = /proc/%s/exe ]; then echo /usr/lib/waybeam/bin/wbeamd-server; fi\n' "$program" > "$tmp/bin/readlink"
  chmod +x "$tmp/bin/readlink"
  PATH="$tmp/bin:$PATH" sh "$1" "$2" > "$tmp/removal.log"
  kill -0 "$program"
  PATH="$tmp/bin:$PATH" sh "$1" "$3" > "$tmp/removal.log"
  if wait "$program"; then false; fi
  # Whole in dnf's report, which cuts at 80 columns.
  grep -q '~/.cache' "$tmp/removal.log"
  [[ "$(wc -L < "$tmp/removal.log")" -le 76 ]]
}
mkdir -p "$tmp/bin"

done=""
if command -v dpkg-shlibdeps >/dev/null 2>&1; then
  build deb
  package="$(ls "$tmp"/dist/waybeam_"$base"-rc.1_*.deb)"
  [[ "$(dpkg-deb -f "$package" Version)" == "$base~rc.1" ]]
  depends="$(dpkg-deb -f "$package" Depends)"
  [[ "$depends" == *libc6* && "$depends" == *gstreamer1.0-pipewire* && "$depends" != *evdi* ]]
  if dpkg-deb -c "$package" | awk '$2 != "root/root"' | grep .; then false; fi
  dpkg-deb -x "$package" "$tmp/out"
  look
  dpkg-deb -e "$package" "$tmp/control"
  removal "$tmp/control/prerm" upgrade remove
  done+=" deb"
fi
if command -v rpmbuild >/dev/null 2>&1; then
  build rpm
  package="$(ls "$tmp"/dist/waybeam-"$base"-rc.1.*.rpm)"
  [[ "$(rpm -qp --qf '%{VERSION}' "$package")" == "$base~rc.1" ]]
  if rpm -qp --requires "$package" | grep -i evdi; then false; fi
  # Not grep -q: it stops reading, and pipefail then takes rpm's end for a fault.
  rpm -qp --requires "$package" | grep '^pipewire-gstreamer' >/dev/null
  # Every directory that only this package makes goes away with it.
  rpm -qpl "$package" | grep -x /usr/lib/waybeam/host/scripts >/dev/null
  rm -rf "$tmp/out"; mkdir "$tmp/out"
  (cd "$tmp/out" && rpm2cpio "$package" | cpio -idm 2>/dev/null)
  look
  rpm -qp --qf '%{PREUN}' "$package" > "$tmp/preun"
  removal "$tmp/preun" 1 0
  done+=" rpm"
fi
[[ -n "$done" ]] || { echo "[packages] neither dpkg-dev nor rpm-build here, nothing tested"; exit 0; }
echo "[packages][PASS]$done"
