#!/usr/bin/env bash
# Builds a package: build_package.sh deb|rpm APP.apk
# Run it on the oldest system that the package is for: Debian 12, Fedora 43.
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

kind="${1:?deb or rpm}"
apk="${2:?the app package for the devices}"
[[ -s "$apk" ]] || { echo "[package] $apk is missing" >&2; exit 1; }

# '~' sorts before the end: 0.2.0~beta.1 is older than 0.2.0.
package_version="${WBEAM_VERSION/-/\~}"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
stage="$work/root"
target="${CARGO_TARGET_DIR:-$ROOT_DIR/host/rust/target}"
panel_target="${WBEAM_PANEL_TARGET_DIR:-${CARGO_TARGET_DIR:-$ROOT_DIR/desktop/apps/desktop-tauri/src-tauri/target}}"

build_programs() {
  cargo build --release --locked --manifest-path "$ROOT_DIR/host/rust/Cargo.toml" -p wbeamd-server -p wbeamd-streamer
  (
    cd "$ROOT_DIR/desktop/apps/desktop-tauri"
    npm ci
    npm run build
    # Without this feature the app looks for its page on the development server.
    CARGO_TARGET_DIR="$panel_target" cargo build --release --locked --features tauri/custom-protocol \
      --manifest-path src-tauri/Cargo.toml
  )
}

put() { install -D -m "$1" "$2" "$stage/$3"; }

# The same files for both kinds of packages. /usr/lib/waybeam is laid out like
# a source checkout, so that the scripts and the panel find their way in both.
stage_files() {
  local root=usr/lib/waybeam file
  put 0755 "$target/release/wbeamd-server" "$root/bin/wbeamd-server"
  put 0755 "$target/release/wbeamd-streamer" "$root/bin/wbeamd-streamer"
  put 0755 "$panel_target/release/wbeam-desktop-tauri" "$root/bin/wbeam-desktop-tauri"
  put 0755 "$ROOT_DIR/wbeam" "$root/wbeam"
  for file in host/scripts/run_wbeamd.sh host/scripts/wbeam_config.sh scripts/evdi-compat.sh \
    scripts/evdi-diagnose.sh scripts/fedora-setup.sh scripts/touch-setup.sh \
    scripts/virtual-deps-check.sh scripts/virtual-deps-install.sh; do
    put 0755 "$ROOT_DIR/$file" "$root/$file"
  done
  put 0644 "$ROOT_DIR/config/wbeam.conf" "$root/config/wbeam.conf"
  put 0644 "$apk" "$root/android/wbeam-android.apk"
  printf 'WBEAM_VERSION=%s\n' "$WBEAM_VERSION" > "$stage/$root/VERSION.txt"

  printf '#!/bin/sh\nexec /usr/lib/waybeam/wbeam "$@"\n' > "$work/waybeam"
  printf '#!/bin/sh\nWBEAM_ROOT=/usr/lib/waybeam exec /usr/lib/waybeam/bin/wbeam-desktop-tauri "$@"\n' > "$work/waybeam-desktop"
  put 0755 "$work/waybeam" usr/bin/waybeam
  put 0755 "$work/waybeam-desktop" usr/bin/waybeam-desktop
  put 0644 "$ROOT_DIR/config/70-wbeam-cable.rules" usr/lib/udev/rules.d/70-wbeam-cable.rules
  put 0644 "$ROOT_DIR/config/waybeam.desktop" usr/share/applications/waybeam.desktop
  put 0644 "$ROOT_DIR/config/waybeam-streamer.desktop" usr/share/applications/waybeam-streamer.desktop
  put 0644 "$ROOT_DIR/docs/assets/wbeam.svg" usr/share/icons/hicolor/scalable/apps/waybeam.svg
  put 0644 "$ROOT_DIR/README.md" usr/share/doc/waybeam/README.md
  put 0644 "$ROOT_DIR/docs/USER_GUIDE.md" usr/share/doc/waybeam/USER_GUIDE.md
  put 0644 "$ROOT_DIR/LICENSE" usr/share/doc/waybeam/copyright
  if [[ "${WBEAM_SKIP_BUILD:-0}" == 0 ]]; then
    python3 "$ROOT_DIR/scripts/ci/third_party.py" "$work/THIRD_PARTY.txt"
    put 0644 "$work/THIRD_PARTY.txt" usr/share/doc/waybeam/THIRD_PARTY.txt
  fi
}

SUMMARY="Use an Android device as an extra display"
DESCRIPTION="WayBeam shows an extra display of a Linux Wayland desktop on an Android
 tablet or phone, over USB or Wi-Fi, and passes on touch, pen and keyboard."

# Library packages are found in the programs; these are only loaded at run time.
DEB_DEPENDS="adb, curl, gstreamer1.0-plugins-base, gstreamer1.0-plugins-bad, gstreamer1.0-plugins-ugly, gstreamer1.0-pipewire, pipewire-bin"
DEB_RECOMMENDS="pkexec, libmtp-runtime"
DEB_SUGGESTS="libevdi1 | libevdi0, evdi-dkms"
RPM_REQUIRES=(android-tools curl gstreamer1-plugins-base gstreamer1-plugins-bad-free gstreamer1-plugin-openh264 pipewire-gstreamer pipewire-utils)

# The removal script of both kinds; $1 is true on a removal and not on an update.
# The panel and the service of every user would otherwise go on without their files.
end_programs() {
  cat <<SCRIPT
if $1; then
  for exe in /proc/[0-9]*/exe; do
    case "\$(readlink "\$exe")" in
      /usr/lib/waybeam/*) pid=\${exe%/exe}; kill "\${pid#/proc/}" 2>/dev/null || true ;;
    esac
  done
  echo "Each user's own files stay: ~/.config/wbeam, ~/.local/state/wbeam, ~/.local/share/com.wbeam.desktop, ~/.cache/com.wbeam.desktop and wbeam-daemon.service in ~/.config/systemd/user."
fi
SCRIPT
}

build_deb() {
  local arch libraries
  arch="$(dpkg --print-architecture)"
  # dpkg-shlibdeps wants a source package around it.
  mkdir -p "$work/debian"
  printf 'Source: waybeam\n\nPackage: waybeam\nArchitecture: any\n' > "$work/debian/control"
  libraries="$(cd "$work" && dpkg-shlibdeps -O "$stage"/usr/lib/waybeam/bin/* | sed -n 's/^shlibs:Depends=//p')"
  [[ -n "$libraries" ]] || { echo "[package] no libraries found, that can't be right" >&2; exit 1; }
  mkdir -p "$stage/DEBIAN"
  cat > "$stage/DEBIAN/control" <<CONTROL
Package: waybeam
Version: $package_version
Section: utils
Priority: optional
Architecture: $arch
Maintainer: WayBeam <https://github.com/ppotepa/WBeam/issues>
Homepage: https://github.com/ppotepa/WBeam
Installed-Size: $(du -sk "$stage/usr" | cut -f1)
Depends: $libraries, $DEB_DEPENDS
Recommends: $DEB_RECOMMENDS
Suggests: $DEB_SUGGESTS
Description: $SUMMARY
 $DESCRIPTION
CONTROL
  { echo '#!/bin/sh'; end_programs '[ "$1" = remove ]'; } > "$stage/DEBIAN/prerm"
  chmod 0755 "$stage/DEBIAN/prerm"
  # GitHub replaces '~' in the names of files.
  dpkg-deb --build --root-owner-group "$stage" "$DIST_DIR/waybeam_${WBEAM_VERSION}_${arch}.deb"
}

build_rpm() {
  local name
  mkdir -p "$work/rpm"
  {
    cat <<SPEC
%global debug_package %{nil}
%global _build_id_links none
Name:           waybeam
Version:        $package_version
Release:        1
Summary:        $SUMMARY
License:        MIT
URL:            https://github.com/ppotepa/WBeam
SPEC
    printf 'Requires: %s\n' "${RPM_REQUIRES[@]}"
    cat <<SPEC
Recommends:     polkit
Recommends:     libmtp

%description
$(sed 's/^ //' <<< "$DESCRIPTION")

%preun
$(end_programs '[ "$1" = 0 ]' | sed 's/%/%%/g')

%install
mkdir -p %{buildroot}
cp -a "$stage/." %{buildroot}/

%files
/usr/bin/waybeam
/usr/bin/waybeam-desktop
/usr/lib/waybeam
/usr/lib/udev/rules.d/70-wbeam-cable.rules
/usr/share/applications/waybeam.desktop
/usr/share/applications/waybeam-streamer.desktop
/usr/share/icons/hicolor/scalable/apps/waybeam.svg
%doc /usr/share/doc/waybeam
SPEC
  } > "$work/waybeam.spec"
  rpmbuild -bb --define "_topdir $work/rpm" "$work/waybeam.spec"
  name="$(find "$work/rpm/RPMS" -name '*.rpm')"
  cp "$name" "$DIST_DIR/waybeam-${WBEAM_VERSION}.$(uname -m).rpm"
}

[[ "${WBEAM_SKIP_BUILD:-0}" == 1 ]] || build_programs
stage_files
case "$kind" in
  deb) build_deb ;;
  rpm) build_rpm ;;
  *) echo "[package] deb or rpm, not $kind" >&2; exit 2 ;;
esac
ls -l "$DIST_DIR"
