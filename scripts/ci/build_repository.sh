#!/usr/bin/env bash
# Makes a package source for apt and dnf, so that WayBeam updates with the system:
#   build_repository.sh OUTPUT STABLE_DIRECTORY [BETA_DIRECTORY]
# Each directory holds the packages of one release. Signs with the only secret key in the keyring.
set -Eeuo pipefail
output="${1:?where the files go}"
stable="${2:?a directory with packages}"
beta="${3:-}"
address="${WBEAM_REPOSITORY_URL:-https://ppotepa.github.io/WBeam}"
key="$(gpg --batch --list-secret-keys --with-colons | awk -F: '$1 == "fpr" { print $10; exit }')"
[[ -n "$key" ]] || { echo "[repository] there is no secret key" >&2; exit 1; }
mkdir -p "$output"
output="$(realpath "$output")"
# In a file, so that rpm's command line cannot cut a password with spaces apart.
passphrase="$(mktemp)"
trap 'rm -f "$passphrase"' EXIT
printf '%s\n' "${WBEAM_REPOSITORY_PASSPHRASE:-}" > "$passphrase"
unlock=(--batch --pinentry-mode loopback --passphrase-file "$passphrase")
sign() { gpg --yes "${unlock[@]}" --local-user "$key" "$@"; }

add_deb() {
  local suite="$1" from="$2"
  mkdir -p "$output/deb/pool/$suite" "$output/deb/dists/$suite/main/binary-amd64"
  cp "$from"/*.deb "$output/deb/pool/$suite/"
  (
    cd "$output/deb"
    dpkg-scanpackages --multiversion "pool/$suite" > "dists/$suite/main/binary-amd64/Packages"
    gzip -9kf "dists/$suite/main/binary-amd64/Packages"
    apt-ftparchive -o "APT::FTPArchive::Release::Origin=WayBeam" -o "APT::FTPArchive::Release::Label=WayBeam" \
      -o "APT::FTPArchive::Release::Suite=$suite" -o "APT::FTPArchive::Release::Codename=$suite" \
      -o "APT::FTPArchive::Release::Architectures=amd64" -o "APT::FTPArchive::Release::Components=main" \
      release "dists/$suite" > "$output/Release.new"
    mv "$output/Release.new" "dists/$suite/Release"
    sign --clearsign -o "dists/$suite/InRelease" "dists/$suite/Release"
  )
  cat > "$output/waybeam-$suite.sources" <<SOURCES
Types: deb
URIs: $address/deb
Suites: $suite
Components: main
Architectures: amd64
Signed-By: /etc/apt/keyrings/waybeam.asc
SOURCES
}

add_rpm() {
  local suite="$1" from="$2" place="$output/rpm/$1"
  mkdir -p "$place"
  cp "$from"/*.rpm "$place/"
  # Debian's rpm looks for gpg2, which not every system has.
  rpmsign --define "__gpg $(command -v gpg)" --define "_gpg_name $key" \
    --define "_gpg_sign_cmd_extra_args ${unlock[*]}" --addsign "$place"/*.rpm > /dev/null
  createrepo_c -q "$place"
  sign --armor --detach-sign "$place/repodata/repomd.xml"
  cat > "$output/waybeam-$suite.repo" <<REPO
[waybeam-$suite]
name=WayBeam ($suite)
baseurl=$address/rpm/$suite
enabled=1
gpgcheck=1
repo_gpgcheck=1
gpgkey=$address/waybeam.asc
REPO
}

gpg --batch --armor --export "$key" > "$output/waybeam.asc"
for suite in stable beta; do
  from="${!suite}"
  [[ -n "$from" ]] || continue
  if compgen -G "$from/*.deb" > /dev/null; then add_deb "$suite" "$from"; fi
  if compgen -G "$from/*.rpm" > /dev/null; then add_rpm "$suite" "$from"; fi
done
cat > "$output/index.html" <<HTML
<!DOCTYPE html>
<html lang="en"><meta charset="utf-8"><title>WayBeam packages</title>
<p>Packages of WayBeam for apt and dnf. How to use them: <a href="https://github.com/ppotepa/WBeam#install">Install</a>.</p></html>
HTML
echo "[repository] $(find "$output" -type f | wc -l) files, key $key"
