#!/usr/bin/env bash
# The pipeline of .github/workflows in containers on this computer:
#   local.sh [--tag v0.2.0-beta.1] [STAGE...]
# Stages, in this order: checks app package install repository trials draft. Without
# names all of them run. Needs podman and root. On Windows scripts/local-ci.ps1 starts it.
#
# It builds the commit HEAD; changes without a commit are left out.
#   WBEAM_CI_DIR     work and caches (default ~/.cache/waybeam-ci)
#   WBEAM_CI_OUT     where the packages and logs go (default WBEAM_CI_DIR/out)
#   WBEAM_CI_THREADS how many threads the compilers may use together (default: all but two)
#   WBEAM_ANDROID_KEYSTORE_PATH and the three others of docs/RELEASING.md sign the
#   app for a release. Without them a test key does, and the packages say so.
set -Eeuo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
LOCAL="$ROOT_DIR/scripts/ci/local"
# The compiler that a version is tried with. Raise it with a run of all stages.
RUST_VERSION="${WBEAM_RUST_VERSION:-1.99.0}"
STAGES=(checks app package install repository trials draft)

tag=""
wanted=()
while [[ $# -gt 0 ]]; do
  case "$1" in
    --tag) tag="${2:?a tag like v0.2.0-beta.1}"; shift 2 ;;
    *) [[ " ${STAGES[*]} " == *" $1 "* ]] || { echo "[ci] There is no stage '$1'" >&2; exit 2; }
       wanted+=("$1"); shift ;;
  esac
done
[[ ${#wanted[@]} -gt 0 ]] || wanted=("${STAGES[@]}")
[[ "$(id -u)" == 0 ]] || { echo "[ci] Run this as root: the package trials need it" >&2; exit 2; }
command -v podman > /dev/null || { echo "[ci] podman is missing" >&2; exit 2; }

base="${WBEAM_CI_DIR:-$HOME/.cache/waybeam-ci}"
mkdir -p "$base/cache"
base="$(realpath "$base")"
out="${WBEAM_CI_OUT:-$base/out}"
mkdir -p "$out/logs" "$out/dist"
out="$(realpath "$out")"
commit="$(git -C "$ROOT_DIR" rev-parse HEAD)"
work="$base/work"
logs="$out/logs"
dist="$out/dist"
# One run at a time: the caches and the work directory are shared.
exec 9> "$base/lock"
flock -n 9 || { echo "[ci] Another run is going on in $base" >&2; exit 1; }

# Runs named jobs side by side, each with a log of its own:
#   job NAME COMMAND...   and then   finish
pids=() names=() began=()
job() {
  local name="$1"; shift
  ("$@") > "$logs/$name.log" 2>&1 9>&- &
  pids+=($!) names+=("$name") began+=("$SECONDS")
}
finish() {
  local failed=0 waiting=${#pids[@]} index pid status
  while ((waiting > 0)); do
    status=0
    wait -n -p pid "${pids[@]}" || status=$?
    for index in "${!pids[@]}"; do [[ "${pids[index]}" != "$pid" ]] || break; done
    if ((status == 0)); then
      echo "[ci] ok    ${names[index]} ($((SECONDS - began[index])) s)"
    else
      failed=1
      echo "[ci] FAIL  ${names[index]} ($((SECONDS - began[index])) s), the end of $logs/${names[index]}.log:" >&2
      tail -n 40 "$logs/${names[index]}.log" >&2
    fi
    unset "pids[index]"
    waiting=$((waiting - 1))
  done
  pids=() names=() began=()
  ((failed == 0)) || { echo "[ci] stopped" >&2; exit 1; }
}

runs() { [[ " ${wanted[*]} " == *" $1 "* ]]; }

image() { # NAME: built again only when its file or the compiler changed
  podman build -q --build-arg "RUST_VERSION=$RUST_VERSION" -t "waybeam-ci/$1" -f "$LOCAL/$1.Containerfile" "$LOCAL"
}

# An empty directory in the work directory.
fresh() { # NAME [OWNER]
  rm -rf "${work:?}/${1:?}"
  install -d -o "${2:-0}" -g "${2:-0}" "$work/$1"
}
# A fresh copy of the commit for each job, as GitHub makes it.
copy() { # NAME [OWNER]
  fresh "$1"
  git clone -q --depth 1 "file://$ROOT_DIR" "$work/$1"
  [[ "$(git -C "$work/$1" rev-parse HEAD)" == "$commit" ]]
  chown -R "${2:-0}:${2:-0}" "$work/$1"
}
cache() { install -d -o "${2:-0}" -g "${2:-0}" "$base/cache/$1"; } # NAME [OWNER]
# What a job made takes the place of what an earlier run left.
deliver() { # KIND FROM
  rm -f "${dist:?}"/*."${1:?}"
  cp "$2"/*."$1" "$dist/"
}

contain() { podman run --rm --init --pull=never --security-opt label=disable "$@"; }

check() { # PART [podman options...]
  local part="$1"; shift
  copy "$part" 1000
  cache "target-$part" 1000
  contain -v "$work/$part:/src" -v "$base/cache/cargo-ci:/cache/cargo" -v "$base/cache/npm-ci:/cache/npm" \
    -v "$base/cache/${gradle:-gradle}:/cache/gradle" -v "$base/cache/target-$part:/cache/target" \
    -e CARGO_HOME=/cache/cargo -e npm_config_cache=/cache/npm -e GRADLE_USER_HOME=/cache/gradle \
    -e CARGO_TARGET_DIR=/cache/target -e CARGO_BUILD_JOBS="$jobs" -e CARGO_INCREMENTAL=0 -e CARGO_PROFILE_TEST_DEBUG=0 \
    "$@" waybeam-ci/checks bash -euo pipefail -c "${command:-scripts/check.sh $part}"
}
# The program contains the page, so it has to be there.
check_native() {
  command='(cd desktop/apps/desktop-tauri && npm ci && npm run build) && scripts/check.sh native' check native
}
# Two Gradles in two containers cannot agree on one directory.
check_tunnel() {
  gradle=gradle-tunnel command='bash scripts/ci/try-tunnel.sh --no-daemon' check tunnel
}

sign_app() {
  local keys="$base/test-key" variable
  if [[ -n "${WBEAM_ANDROID_KEYSTORE_PATH:-}" ]]; then
    for variable in WBEAM_ANDROID_STORE_PASSWORD WBEAM_ANDROID_KEY_ALIAS WBEAM_ANDROID_KEY_PASSWORD; do
      [[ -n "${!variable:-}" ]] || { echo "[ci] $variable is not set" >&2; return 1; }
    done
    fresh keys 1000
    install -m 0400 -o 1000 "$WBEAM_ANDROID_KEYSTORE_PATH" "$work/keys/release.keystore"
    keys="$work/keys"
    export WBEAM_ANDROID_KEYSTORE_PATH=/keys/release.keystore
  else
    install -d -o 1000 "$keys"
    [[ -s "$keys/test.keystore" ]] || contain -v "$keys:/keys" waybeam-ci/checks \
      keytool -genkeypair -keystore /keys/test.keystore -storepass waybeam-test -alias test -keyalg RSA -keysize 2048 \
      -validity 10000 -dname 'CN=WayBeam local test'
    export WBEAM_ANDROID_KEYSTORE_PATH=/keys/test.keystore WBEAM_ANDROID_STORE_PASSWORD=waybeam-test \
      WBEAM_ANDROID_KEY_ALIAS=test WBEAM_ANDROID_KEY_PASSWORD=waybeam-test
  fi
  fresh out-app 1000
  command='bash scripts/ci/build_apk_release.sh' check app-release -v "$keys:/keys:ro" -v "$work/out-app:/out" \
    -e WBEAM_TAG="$tag" -e WBEAM_DIST_DIR=/out \
    -e WBEAM_ANDROID_KEYSTORE_PATH -e WBEAM_ANDROID_STORE_PASSWORD -e WBEAM_ANDROID_KEY_ALIAS -e WBEAM_ANDROID_KEY_PASSWORD
  fresh keys
  deliver apk "$work/out-app"
}

build_package() { # deb|rpm
  copy "package-$1"
  cache "target-package-$1"
  fresh "out-$1"
  contain -v "$work/package-$1:/src" -v "$dist:/app:ro" -v "$work/out-$1:/out" \
    -v "$base/cache/cargo-package:/cache/cargo" -v "$base/cache/npm-package:/cache/npm" -v "$base/cache/target-package-$1:/cache/target" \
    -e CARGO_HOME=/cache/cargo -e npm_config_cache=/cache/npm -e CARGO_TARGET_DIR=/cache/target -e CARGO_BUILD_JOBS="$jobs" \
    -e WBEAM_TAG="$tag" -e WBEAM_DIST_DIR=/out "waybeam-ci/$1" bash -c "bash scripts/ci/build_package.sh $1 /app/*.apk"
  deliver "$1" "$work/out-$1"
}

# A clean system. Only what it downloads from the distribution is kept for the next run,
# never something of WayBeam, so that no trial can install the packages of an earlier one.
clean_system() { # NAME [podman options...] IMAGE COMMAND...
  local name="$1"; shift
  cache "packages-$name"
  find "${base:?}/cache/packages-$name" -maxdepth 1 -name 'waybeam*' -exec rm -rf {} +
  contain -v "$base/cache/packages-$name:/var/cache/packages" \
    -v "$work/keep-apt.conf:/etc/apt/apt.conf.d/docker-clean:ro" -v "$work/keep-dnf.conf:/etc/dnf/libdnf5.conf.d/90-keep.conf:ro" "$@"
}
try_package() { # deb|rpm IMAGE
  clean_system "install-$(basename "${2/:/-}")" -v "$work/tools:/src:ro" -v "$dist:/packages:ro" "$2" bash -c "bash /src/scripts/ci/try-package.sh /packages/*.$1"
}

# The package source, signed with a key that ends with its container, and an
# installation from it as apt and dnf do it for users.
try_repository() {
  fresh site 1000
  fresh packages
  cp "$dist"/*.deb "$dist"/*.rpm "$work/packages/"
  contain -v "$work/tools:/src:ro" -v "$work/packages:/packages:ro" -v "$work/site:/site" \
    -e WBEAM_REPOSITORY_URL=file:///site waybeam-ci/checks bash -euo pipefail -c '
      gpg --batch --passphrase "" --quick-gen-key "WayBeam local test" rsa3072 sign never
      bash scripts/ci/build_repository.sh /site /packages /packages'
  clean_system source-deb -v "$work/site:/site:ro" docker.io/library/debian:12 bash -euo pipefail -c '
      apt-get update -qq && apt-get install -y -qq --no-install-recommends ca-certificates > /dev/null
      mkdir -p /etc/apt/keyrings && cp /site/waybeam.asc /etc/apt/keyrings/
      cp /site/waybeam-beta.sources /etc/apt/sources.list.d/
      apt-get update && apt-get install -y --no-install-recommends waybeam && waybeam version'
  clean_system source-rpm -v "$work/site:/site:ro" registry.fedoraproject.org/fedora:43 bash -euo pipefail -c '
      cp /site/waybeam-beta.repo /etc/yum.repos.d/ && dnf -y install waybeam && waybeam version'
}

# The RPM on a desktop without a screen, with stand-ins for the device.
trial() { # SCRIPT DESKTOP
  local shots="$out/pictures-$2" options=(--security-opt 'unmask=/proc/*')
  mkdir -p "$shots"
  [[ ! -e /dev/dri ]] || options+=(--device /dev/dri)
  contain "${options[@]}" -v "$work/tools:/src:ro" -v "$dist:/packages:ro" -v "$shots:/pictures" \
    -e WBEAM_PANEL_SHOTS=/pictures waybeam-ci/desktop bash -euo pipefail -c "
      mkdir /waybeam && cd /waybeam && rpm2cpio /packages/*.rpm | cpio -idm --quiet
      exec bash /src/scripts/ci/$1 /waybeam/usr/lib/waybeam $2"
}

draft() {
  local version="${tag#v}"
  [[ -n "$tag" ]] || version="$(sed -n 's/^WBEAM_VERSION_BASE=//p' "$ROOT_DIR/config/wbeam.conf")"
  section() { awk -v version="$1" '/^## /{on = ($2 == version); next} on' "$ROOT_DIR/CHANGELOG.md"; }
  section "$version" > "$out/notes.md"
  [[ -s "$out/notes.md" ]] || section "${version%%-*}" > "$out/notes.md"
  [[ -s "$out/notes.md" ]] || { echo "[ci] CHANGELOG.md says nothing about $version" >&2; return 1; }
  (cd "$dist" && sha256sum -- *.apk *.deb *.rpm > SHA256SUMS && cat SHA256SUMS)
}

began_all=$SECONDS
echo "[ci] commit $commit${tag:+, $tag}, Rust $RUST_VERSION, stages: ${wanted[*]}"
threads="${WBEAM_CI_THREADS:-$(($(nproc) - 2))}"
share() { jobs=$((threads > $1 ? threads / $1 : 1)); } # HOW MANY compile side by side

needed=(checks)
if runs package; then needed+=(deb rpm); fi
if runs trials; then needed+=(desktop); fi
for name in "${needed[@]}"; do job "image-$name" image "$name"; done
for name in docker.io/library/{debian:12,debian:13,ubuntu:24.04} registry.fedoraproject.org/fedora:43; do
  podman image exists "$name" || job "image-$(basename "${name/:/-}")" podman pull -q "$name"
done
finish

rm -rf "${work:?}"; mkdir -p "$work"
copy tools
printf 'Dir::Cache::archives "/var/cache/packages";\nAPT::Keep-Downloaded-Packages "true";\n' > "$work/keep-apt.conf"
# Chance often names a mirror that needs ten minutes for what others send in one.
printf '[main]\nfastestmirror=1\nminrate=300k\ntimeout=15\nkeepcache=1\nsystem_cachedir=/var/cache/packages\ncachedir=/var/cache/packages\n' > "$work/keep-dnf.conf"
for name in cargo-ci npm-ci gradle gradle-tunnel; do cache "$name" 1000; done
for name in cargo-package npm-package; do cache "$name"; done

if runs checks; then
  share 3
  for part in scripts panel host app; do job "check-$part" check "$part"; done
  job check-native check_native
  job check-tunnel check_tunnel
  finish
fi
if runs app; then share 1; job app sign_app; finish; fi
if runs package; then
  share 2
  job package-deb build_package deb
  job package-rpm build_package rpm
  finish
fi
if runs install; then
  for name in debian:12 debian:13 ubuntu:24.04; do job "install-${name/:/-}" try_package deb "docker.io/library/$name"; done
  job install-fedora-43 try_package rpm registry.fedoraproject.org/fedora:43
fi
if runs repository; then job repository try_repository; fi
if runs install || runs repository; then finish; fi
if runs trials; then
  for name in gnome sway; do
    job "picture-$name" trial try-picture.sh "$name"
    job "panel-$name" trial try-panel.sh "$name"
  done
  if compgen -G '/dev/dri/renderD*' > /dev/null; then
    job picture-kde trial try-picture.sh kde
    job panel-kde trial try-panel.sh kde
  else
    echo "[ci] LEFT OUT picture-kde and panel-kde: there is no render device, see try-picture.sh"
  fi
  echo "[ci] LEFT OUT try-usb.sh: it needs a kernel with dummy_hcd and usb_f_fs"
  finish
fi
if runs draft; then job draft draft; finish; fi

if runs app && [[ -z "${WBEAM_ANDROID_KEYSTORE_PATH:-}" ]]; then
  echo "The app in these packages has a test key. Do not publish them, see docs/RELEASING.md." > "$out/TEST-KEY.txt"
  echo "[ci] The app has a test key: these packages are not for a release"
elif runs app; then
  rm -f "${out:?}/TEST-KEY.txt"
fi
echo "[ci] all passed in $((SECONDS - began_all)) s: ${wanted[*]}"
