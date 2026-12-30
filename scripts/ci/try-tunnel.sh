#!/usr/bin/env bash
# The computer's end of the cable tunnel (Rust) against the app's end (Tunnel.java),
# over TCP on this computer: no device needed. Arguments go to Gradle, as --offline.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
target="${CARGO_TARGET_DIR:-$root/host/rust/target}"
cargo build --release --locked --manifest-path "$root/host/rust/Cargo.toml" \
  -p wbeamd-usb --example tunnel_host

test=com.wbeam.usb.TunnelInteropTest
report="$root/android/app/build/test-results/testDebugUnitTest/TEST-$test.xml"
rm -f "$report"
status=0
(cd "$root/android" && WBEAM_TUNNEL_HOST="$target/release/examples/tunnel_host" \
  ./gradlew "$@" :app:testDebugUnitTest --rerun --tests "$test") || status=$?
if [[ -f "$report" ]]; then
  # What was measured, and how many cases ran.
  sed -n '/<system-out>/,/<\/system-out>/p' "$report" | sed '1s/.*CDATA\[//; /]]>/d'
  grep -o 'tests="[0-9]*" skipped="[0-9]*" failures="[0-9]*" errors="[0-9]*"' "$report"
fi
exit "$status"
