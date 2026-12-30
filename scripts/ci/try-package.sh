#!/usr/bin/env bash
# Installs, checks and removes a package, as root in a clean container: try-package.sh PACKAGE [OLDER PACKAGE]
set -Eeuo pipefail
trap 'echo "[try][FAIL] line $LINENO" >&2' ERR
package="$(realpath "$1")"
older="${2:+$(realpath "$2")}"

install_package() {
  case "$1" in
    *.deb) apt-get install -y --no-install-recommends "$1" ;;
    *.rpm) dnf -y install "$1" ;;
  esac
}

case "$package" in
  *.deb) apt-get update -qq ;;
  *.rpm) dnf -y install util-linux procps-ng > /dev/null 2>&1 ;;
esac
left() { find /usr /etc /opt -name '*waybeam*' -o -name '*wbeam*' | sort; }
before="$(left)"
was=""
if [[ -n "$older" ]]; then
  install_package "$older" > /dev/null
  was="$(waybeam version)"
fi
install_package "$package" > /tmp/install.log 2>&1 || { tail -30 /tmp/install.log; false; }

version="$(waybeam version)"
if [[ "$version" == "$was" ]]; then echo "[try] the update left version $was"; false; fi
echo "[try] installed $version${was:+ over $was}"
root=/usr/lib/waybeam
for program in "$root"/bin/*; do
  if ldd "$program" | grep 'not found'; then false; fi
done
"$root/bin/wbeamd-streamer" --help > /dev/null
# The parts that are only loaded at run time. Debian keeps the program that looks for them in a package of its own.
[[ "$package" != *.deb ]] || apt-get install -y --no-install-recommends gstreamer1.0-tools > /dev/null 2>&1
for element in pipewiresrc videoconvert appsink h264parse; do gst-inspect-1.0 "$element" > /dev/null; done
gst-inspect-1.0 x264enc > /dev/null 2>&1 || gst-inspect-1.0 openh264enc > /dev/null

# The service answers for its user and for nobody else.
useradd -m tester
install -d -o tester -m 700 /tmp/run-tester
su tester -c "XDG_RUNTIME_DIR=/tmp/run-tester $root/host/scripts/run_wbeamd.sh 5001 5000" > /tmp/service.log 2>&1 &
for _ in $(seq 50); do curl -fsS http://127.0.0.1:5001/v1/health > /dev/null 2>&1 && break; sleep 0.2; done
curl -fsS http://127.0.0.1:5001/v1/health | grep "$version" >/dev/null || { cat /tmp/service.log; false; }
[[ "$(curl -s -o /dev/null -w '%{http_code}' http://127.0.0.1:5001/v1/status)" == 401 ]]
su tester -c 'XDG_RUNTIME_DIR=/tmp/run-tester waybeam host probe' | grep available_backends >/dev/null
pkill -u tester
wait || true

case "$package" in
  *.deb) apt-get purge -y waybeam > /dev/null 2>&1 ;;
  *.rpm) dnf -y remove waybeam > /dev/null 2>&1 ;;
esac
after="$(left)"
[[ "$before" == "$after" ]] || { diff <(echo "$before") <(echo "$after"); false; }
echo "[try][PASS] $(. /etc/os-release && echo "$PRETTY_NAME")"
