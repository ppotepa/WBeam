#!/usr/bin/env bash
# bash -n accepts one script; check each tracked/new shell entrypoint separately.
set -Eeuo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$ROOT_DIR"
manifest="$(mktemp)"
trap 'rm -f "$manifest"' EXIT
git ls-files --cached --others --exclude-standard -z -- '*.sh' \
  wbeam waybeam install-wbeam install-waybeam devtool wbgui \
  redeploy-local start-remote runas-remote > "$manifest"
failed=0
count=0
while IFS= read -r -d '' script; do
  [[ -f "$script" ]] || continue
  bash -n "$script" || failed=1
  count=$((count + 1))
done < "$manifest"
(( count > 0 )) || { echo '[syntax] no shell entrypoints found' >&2; exit 1; }
(( failed == 0 )) || exit 1

# A script that another one runs directly needs its executable bit in git. It is
# easily lost in a commit from Windows, and then only a fresh clone fails.
git rev-parse --git-dir >/dev/null 2>&1 || exit 0 # An unpacked archive has no git modes.
start='(^[[:space:]]*|exec |sudo |&& |\|\| |; |if |! |then |run_cmd |- |run: )'
while IFS= read -r script; do
  mode="$(git ls-files -s -- "$script" | cut -d ' ' -f 1)"
  [[ -z "$mode" || "$mode" == 100755 ]] && continue
  [[ "$(head -c 2 "$script")" == '#!' ]] || continue # Some other file, as an argument.
  echo "[syntax] $script is run directly but is not executable: git update-index --chmod=+x $script" >&2
  failed=1
done < <(git grep -hoE "$start\"?(\\\$\\{?ROOT_DIR\\}?|\\.)/[A-Za-z0-9_./-]+" -- '*.sh' '*.yml' \
  wbeam waybeam install-wbeam install-waybeam devtool redeploy-local |
  sed -E 's/^.*(ROOT_DIR\}?|[ "]\.|^\.)\///' | sort -u)
(( failed == 0 )) || exit 1
printf '[syntax] %d shell entrypoints parsed successfully\n' "$count"
