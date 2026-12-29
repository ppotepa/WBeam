#!/usr/bin/env bash
set -Eeuo pipefail

source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/common.sh"
source "$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/runtime-assets.sh"
source "${ROOT_DIR}/scripts/evdi-compat.sh"
source "${ROOT_DIR}/config/branding.sh"

# RPM supports ~ for pre-release ordering (0.1.3~rc.1 < 0.1.3).
RPM_VERSION="${WBEAM_VERSION/-rc./~rc.}"
RPM_VERSION="${RPM_VERSION/-beta./~beta.}"
RPM_VERSION="${RPM_VERSION/-alpha./~alpha.}"
RPM_RELEASE="1"
TOPDIR="$(mktemp -d)"
trap 'rm -rf "${TOPDIR}"' EXIT

# The release contract requires EVDI; do not silently ship a Portal-only
# streamer when Fedora's linkable libevdi.so is absent.
if ! evdi_library="$(evdi_find_linkable_library)"; then
  echo "[build_rpm] Missing EVDI linker library (libevdi.so). Configure the Fedora build runner to provide a compatible DisplayLink/EVDI development library or WBEAM_EVDI_LIB_DIR." >&2
  echo "[build_rpm] Do not disable --features evdi to bypass this release gate." >&2
  exit 1
fi
echo "[build_rpm] EVDI linker library: ${evdi_library}"
echo "[build_rpm] Building Rust binaries..."
cargo build --release -p wbeamd-server --manifest-path "${RUST_MANIFEST}"
cargo build --release -p wbeamd-streamer --no-default-features --features evdi --manifest-path "${RUST_MANIFEST}"
# The linker input alone says nothing about the produced binary's runtime ABI.
# Validate the exact streamer just built, including all unresolved shared libs.
streamer_bin="${ROOT_DIR}/host/rust/target/release/wbeamd-streamer"
runtime_issues="$(WBEAM_RUST_STREAMER_BIN="$streamer_bin" evdi_streamer_runtime_issues "$ROOT_DIR")"
if [[ -n "$runtime_issues" ]]; then
  echo "[build_rpm] EVDI runtime/linker validation failed for $streamer_bin:" >&2
  printf '%s\n' "$runtime_issues" >&2
  exit 1
fi
echo "[build_rpm] Streamer EVDI dependencies and SONAME: verified"
echo "[build_rpm] Building desktop Tauri app..."
(
  cd "${ROOT_DIR}/desktop/apps/desktop-tauri"
  npm ci
  npm run build
  # Without this feature the app looks for its page on the development server.
  cargo build --release --features tauri/custom-protocol --manifest-path src-tauri/Cargo.toml
)
write_version_manifest

mkdir -p "${TOPDIR}/"{BUILD,BUILDROOT,RPMS,SOURCES,SPECS,SRPMS}

SRCROOT="${TOPDIR}/wbeam-${RPM_VERSION}"
mkdir -p "${SRCROOT}"
stage_wbeam_runtime_assets "${SRCROOT}/share/wbeam"
assert_wbeam_runtime_assets "${SRCROOT}/share/wbeam"
cat > "${SRCROOT}/wbeam" <<'EOF'
#!/usr/bin/env bash
export WBEAM_ROOT="${WBEAM_ROOT:-/usr/share/wbeam}"
exec "${WBEAM_ROOT}/wbeam" "$@"
EOF
chmod 0755 "${SRCROOT}/wbeam"
install -m 0755 "${ROOT_DIR}/host/rust/target/release/wbeamd-server" "${SRCROOT}/wbeamd-server"
install -m 0755 "${ROOT_DIR}/host/rust/target/release/wbeamd-streamer" "${SRCROOT}/wbeamd-streamer"
install -m 0755 "${ROOT_DIR}/desktop/apps/desktop-tauri/src-tauri/target/release/wbeam-desktop-tauri" "${SRCROOT}/wbeam-desktop-tauri"
cat > "${SRCROOT}/wbeam-desktop" <<'EOF'
#!/usr/bin/env bash
export WBEAM_ROOT="${WBEAM_ROOT:-/usr/share/wbeam}"
exec /usr/local/bin/wbeam-desktop-tauri "$@"
EOF
chmod 0755 "${SRCROOT}/wbeam-desktop"
install -m 0644 "${ROOT_DIR}/desktop/apps/desktop-tauri/src-tauri/icons/icon.png" "${SRCROOT}/share/wbeam/desktop-icon.png"
install -m 0644 "${ROOT_DIR}/config/waybeam.desktop" "${SRCROOT}/share/wbeam/wbeam.desktop"
install -m 0644 "${ROOT_DIR}/README.md" "${SRCROOT}/README.md"
tar -C "${TOPDIR}" -czf "${TOPDIR}/SOURCES/wbeam-${RPM_VERSION}.tar.gz" "wbeam-${RPM_VERSION}"

cat > "${TOPDIR}/SPECS/wbeam.spec" <<EOF
%global debug_package %{nil}
%global __debug_install_post %{nil}
Name:           wbeam
Version:        ${RPM_VERSION}
Release:        ${RPM_RELEASE}%{?dist}
Summary:        ${WBEAM_PRODUCT_NAME} host tools and daemon binaries
License:        MIT
URL:            https://github.com/ppotepa/WBeam
Source0:        %{name}-%{version}.tar.gz
BuildArch:      %{_arch}
Requires:       gtk3
Requires:       webkit2gtk4.1
Requires:       libsoup3
Requires:       libayatana-appindicator-gtk3
Requires:       android-tools
Requires:       curl
Requires:       binutils
Requires:       gstreamer1-plugins-base
Requires:       gstreamer1-plugin-openh264
Requires:       gstreamer1-plugins-bad-free
Requires:       pipewire-gstreamer
Requires:       polkit

%description
${WBEAM_PRODUCT_NAME} host runtime package built by GitLab CI.

%prep
%setup -q

%build
:

%install
mkdir -p %{buildroot}/usr/local/bin
mkdir -p %{buildroot}/usr/share/doc/wbeam
mkdir -p %{buildroot}/usr/share/applications
mkdir -p %{buildroot}/usr/share/icons/hicolor/256x256/apps
install -m 0755 wbeam %{buildroot}/usr/local/bin/wbeam
ln -s wbeam %{buildroot}/usr/local/bin/waybeam
install -m 0755 wbeamd-server %{buildroot}/usr/local/bin/wbeamd-server
install -m 0755 wbeamd-streamer %{buildroot}/usr/local/bin/wbeamd-streamer
install -m 0755 wbeam-desktop-tauri %{buildroot}/usr/local/bin/wbeam-desktop-tauri
install -m 0755 wbeam-desktop %{buildroot}/usr/local/bin/wbeam-desktop
ln -s wbeam-desktop %{buildroot}/usr/local/bin/waybeam-desktop
mkdir -p %{buildroot}/usr/share/wbeam
cp -a share/wbeam/. %{buildroot}/usr/share/wbeam/
install -m 0644 share/wbeam/desktop-icon.png %{buildroot}/usr/share/icons/hicolor/256x256/apps/wbeam.png
install -m 0644 share/wbeam/wbeam.desktop %{buildroot}/usr/share/applications/wbeam.desktop
install -m 0644 README.md %{buildroot}/usr/share/doc/wbeam/README.md

%files
/usr/local/bin/wbeam
/usr/local/bin/waybeam
/usr/local/bin/wbeamd-server
/usr/local/bin/wbeamd-streamer
/usr/local/bin/wbeam-desktop-tauri
/usr/local/bin/wbeam-desktop
/usr/local/bin/waybeam-desktop
%dir /usr/share/wbeam
%dir /usr/share/wbeam/host
%dir /usr/share/wbeam/host/rust
%dir /usr/share/wbeam/host/rust/scripts
%dir /usr/share/wbeam/host/rust/systemd
%dir /usr/share/doc/wbeam
/usr/share/wbeam/wbeam
/usr/share/wbeam/waybeam
/usr/share/wbeam/desktop-icon.png
/usr/share/wbeam/wbeam.desktop
/usr/share/wbeam/config
/usr/share/wbeam/scripts
/usr/share/wbeam/android
/usr/share/wbeam/VERSION.txt
/usr/share/wbeam/host/scripts
/usr/share/wbeam/host/rust/scripts/install_systemd_user.sh
/usr/share/wbeam/host/rust/systemd/wbeamd-rust.service.template
/usr/share/applications/wbeam.desktop
/usr/share/icons/hicolor/256x256/apps/wbeam.png
/usr/share/doc/wbeam/README.md

%changelog
* Tue Mar 10 2026 WBeam CI <ci@example.local> - ${RPM_VERSION}-${RPM_RELEASE}
- Automated build from GitLab CI
EOF

rpmbuild -bb --define "_topdir ${TOPDIR}" "${TOPDIR}/SPECS/wbeam.spec"
find "${TOPDIR}/RPMS" -type f -name '*.rpm' -print -exec cp -v {} "${DIST_DIR}/" \;
