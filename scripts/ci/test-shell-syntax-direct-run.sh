#!/usr/bin/env bash
# check-shell-syntax.sh must flag every way a script is started directly without
# its executable bit in git. Each case runs the real checker in a temporary git
# repository that holds one non-executable script and one caller.
set -Eeuo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# run_case NAME EXPECTED CALLER_FILE CALLER_LINE: EXPECTED is pass or fail.
run_case() {
  local name="$1" expected="$2" caller="$3" line="$4" repo="$tmp/$1" status=0
  mkdir -p "$repo/scripts/ci"
  cp "$ROOT_DIR/scripts/ci/check-shell-syntax.sh" "$repo/scripts/ci/"
  printf '#!/usr/bin/env bash\necho tool\n' > "$repo/tool.sh"
  printf '#!/usr/bin/env bash\n%s\n' "$line" > "$repo/$caller"
  git -C "$repo" init -q .
  git -C "$repo" add -A
  bash "$repo/scripts/ci/check-shell-syntax.sh" > "$repo/out.log" 2>&1 || status=$?
  if [[ "$expected" == pass ]]; then
    if [[ "$status" -ne 0 ]]; then
      echo "[shell-syntax][FAIL] $name: expected no finding" >&2
      cat "$repo/out.log" >&2
      exit 1
    fi
  elif [[ "$status" -eq 0 ]] || ! grep -Fq 'tool.sh is run directly but is not executable' "$repo/out.log"; then
    echo "[shell-syntax][FAIL] $name: a direct start without the executable bit was not flagged" >&2
    cat "$repo/out.log" >&2
    exit 1
  fi
}

run_case plain-direct fail caller.sh './tool.sh'
run_case sudo-direct fail caller.sh 'sudo ./tool.sh'
run_case yaml-run fail caller.yml '    run: ./tool.sh'
run_case after-semicolon fail caller.sh 'true; ./tool.sh'
run_case mention-only pass caller.sh 'echo "see ./tool.sh for details"'

# Once git records the executable bit for the same caller, the checker passes.
git -C "$tmp/sudo-direct" update-index --chmod=+x tool.sh
if ! bash "$tmp/sudo-direct/scripts/ci/check-shell-syntax.sh" > "$tmp/sudo-direct/fixed.log" 2>&1; then
  echo "[shell-syntax][FAIL] sudo-direct: still flagged after the executable bit was set" >&2
  cat "$tmp/sudo-direct/fixed.log" >&2
  exit 1
fi
echo '[shell-syntax][PASS] direct starts with sudo, in YAML and after a semicolon need the executable bit in git'
