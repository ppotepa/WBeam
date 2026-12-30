# Make a release

GitHub builds, signs and tries out all packages when a tag arrives. A person then tests the draft and publishes it.

## Once: the signing key

Android accepts an update only when it is signed with the same key. **A lost key means that every user has to remove
the app first**, so keep a copy of the file and its passwords outside this computer.

```bash
keytool -genkeypair -v -keystore waybeam-release.keystore -alias waybeam -keyalg RSA -keysize 4096 -validity 10000
base64 -w0 waybeam-release.keystore     # the value of the first secret
```

In the repository's settings on GitHub create the environment `release` with these secrets:
`ANDROID_KEYSTORE_BASE64`, `ANDROID_STORE_PASSWORD`, `ANDROID_KEY_ALIAS`, `ANDROID_KEY_PASSWORD`.

### The key of the package source

A second key signs the package source for `apt` and `dnf`, which GitHub Pages serves:

```bash
gpg --batch --passphrase 'A PASSPHRASE' --quick-gen-key 'WayBeam packages' rsa4096 sign never
gpg --armor --export-secret-keys 'WayBeam packages'     # the secret REPOSITORY_GPG_KEY
```

Add `REPOSITORY_GPG_KEY` and `REPOSITORY_GPG_PASSPHRASE` to the environment `release`, and choose **GitHub Actions**
under **Settings > Pages > Source**.

## Each release

1. Set `WBEAM_VERSION_BASE` in [`config/wbeam.conf`](../config/wbeam.conf) and write what is new into
   [`CHANGELOG.md`](../CHANGELOG.md), below a heading with the exact version, for example `## 0.2.0-beta.1`.
2. Wait until **Checks** is green for that commit.
3. Tag it: `git tag v0.2.0-beta.1 && git push origin v0.2.0-beta.1`. Stages are `alpha`, `beta` and `rc`; a version
   without a stage is final. A tag that does not fit the version in the file is refused.
4. The workflow **Release** builds the app, a DEB on Debian 12, an RPM on Fedora 43, installs, starts and removes both
   in clean systems and makes a draft release with checksums.
5. Try the draft on a real computer with a real device: install the package over the previous version, press
   **Update app**, extend, mirror, touch, unplug and connect again, stop.
6. Publish the draft. The workflow **Package source** then offers the packages to `apt` and `dnf`: final versions as
   `stable`, the newest version of any stage as `beta`.

To see that the packages build without making a release, start the workflow **Release** by hand.

## The same on your own computer

```bash
export WBEAM_TAG=v0.2.0-beta.1
bash scripts/ci/build_apk_release.sh                   # needs WBEAM_ANDROID_KEYSTORE_PATH and the other three
bash scripts/ci/build_package.sh deb dist/*.apk        # or rpm
podman run --rm -v "$PWD:/w:ro,z" debian:12 bash /w/scripts/ci/try-package.sh /w/dist/waybeam_*.deb
```
