#!/usr/bin/env bash
# Builds the signed app. The key comes from the environment, see docs/ANDROID_RELEASE_SIGNING.md.
source "$(dirname "${BASH_SOURCE[0]}")/common.sh"

for variable in WBEAM_ANDROID_KEYSTORE_PATH WBEAM_ANDROID_STORE_PASSWORD WBEAM_ANDROID_KEY_ALIAS WBEAM_ANDROID_KEY_PASSWORD; do
  [[ -n "${!variable:-}" ]] || { echo "[apk] $variable is not set" >&2; exit 1; }
done
code="$(wbeam_version_code "$WBEAM_VERSION")"
(cd "$ROOT_DIR/android" &&
  bash ./gradlew --no-daemon -PWBEAM_BUILD_REV="$WBEAM_VERSION" -PWBEAM_VERSION_CODE="$code" :app:assembleRelease)

apk="$ROOT_DIR/android/app/build/outputs/apk/release/app-release.apk"
report="$("${ANDROID_HOME:-$ANDROID_SDK_ROOT}/build-tools/35.0.0/apksigner" verify --print-certs "$apk")"
if [[ "$report" == *'CN=Android Debug'* ]]; then
  echo "[apk] signed with a debug key, refused" >&2
  exit 1
fi
cp "$apk" "$DIST_DIR/waybeam-$WBEAM_VERSION.apk"
echo "[apk] $DIST_DIR/waybeam-$WBEAM_VERSION.apk"
