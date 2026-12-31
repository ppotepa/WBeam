# Make a release

A version tag on GitHub starts the Linux and Android release workflow. It builds and signs the packages
and creates a draft for manual testing. Publishing the draft also updates the package source for `apt` and `dnf`.

The [Windows preview](WINDOWS.md) has a separate [manual workflow](../.github/workflows/windows-egui.yml).
It builds x64 and x86 ZIP and MSI files for verification. A branch push publishes source code only.
See [Windows packaging](../scripts/windows/PACKAGING.md) for the contents and signing requirements.

## Once: keys and settings

You need the [GitHub command line](https://cli.github.com), signed in as the owner, in a checkout of the repository.

### 1. The key of the app

Android accepts an update only when it is signed with the same key. **A lost key means that every user has to remove
the app first.** Make it once, and type a strong password when asked:

```bash
keytool -genkeypair -keystore waybeam-release.keystore -alias waybeam -keyalg RSA -keysize 4096 -validity 10000
```

### 2. The key of the package source

A second key signs what `apt` and `dnf` download. Type a password when asked:

```bash
gpg --quick-gen-key 'WayBeam packages' rsa4096 sign never
```

### 3. Keep a copy of both

```bash
gpg --armor --export-secret-keys 'WayBeam packages' > waybeam-packages.key
tar czf - waybeam-release.keystore waybeam-packages.key | gpg --symmetric -o waybeam-keys.tar.gz.gpg
rm waybeam-packages.key
```

Put `waybeam-keys.tar.gz.gpg` somewhere outside this computer, and write down the passwords apart from it.
`gpg -d waybeam-keys.tar.gz.gpg | tar xzf -` brings the files back. Never add any of these files to the repository.

### 4. Tell GitHub

The secrets live in an environment called `release`:

```bash
repo=ppotepa/WBeam
gh api -X PUT repos/$repo/environments/release
base64 -w0 waybeam-release.keystore | gh secret set ANDROID_KEYSTORE_BASE64 --env release
gh secret set ANDROID_KEY_ALIAS --env release --body waybeam
gh secret set ANDROID_STORE_PASSWORD --env release      # asks for the password of the keystore
gh secret set ANDROID_KEY_PASSWORD --env release        # the same password again
gpg --armor --export-secret-keys 'WayBeam packages' | gh secret set REPOSITORY_GPG_KEY --env release
gh secret set REPOSITORY_GPG_PASSPHRASE --env release   # the password of that key
```

Then turn on GitHub Pages, and allow it to publish from version tags. Without the second command the package source
fails at its last step, because GitHub Pages takes files only from the main branch at first.

```bash
gh api -X POST repos/$repo/pages -f build_type=workflow
gh api -X POST repos/$repo/environments/github-pages/deployment-branch-policies -f name='v*' -f type=tag
```

The same is in the browser under **Settings > Pages > Source: GitHub Actions**, and under
**Settings > Environments > github-pages > Deployment branches and tags**. If you limit the `release` environment in
the same way, allow both the main branch and the tags `v*`.

## Each release

1. Set the version and write what is new:

   ```bash
   scripts/ci/set-version.sh 0.2.0
   ```

   In [`CHANGELOG.md`](../CHANGELOG.md), the heading is `## 0.2.0`. Test versions such as `0.2.0-beta.1` use the same
   notes unless they have a heading of their own.
2. Commit, push, and wait until **Checks** is green.
3. Tag and push. Test versions end in `-alpha.N`, `-beta.N` or `-rc.N` (N up to 29, for rc up to 38); a version
   without such an end is final. The tag must fit the version from step 1.

   ```bash
   git tag v0.2.0-beta.1
   git push origin v0.2.0-beta.1
   ```

4. The workflow **Release** builds the app, a DEB on Debian 12 and an RPM on Fedora 43, installs, starts and removes
   them in clean systems, and makes a draft release with checksums.
5. Try the draft on a real computer with a real device: install the package over the previous version, open the panel,
   press **Extend desktop**, then **Mirror a screen**, touch, unplug and connect again, stop.
6. Publish the draft. The workflow **Package source** then offers the packages to `apt` and `dnf`: final versions as
   `stable`, the newest version of any kind as `beta`. Until the first final version there is only `beta`.

To try the builds without a release, start the workflow **Release** by hand. It needs the secrets too.

### When a run fails

For a fault of GitHub or of the network, use **Re-run failed jobs**. After a change in the files, move the tag:

```bash
git push --delete origin v0.2.0-beta.1
git tag -f v0.2.0-beta.1
git push origin v0.2.0-beta.1
```

The new run replaces the draft. It refuses to replace a release that is already published; use the next number then.

## Take a release back

```bash
gh release edit v0.2.0 --draft=true       # hides it; `gh release delete v0.2.0` removes it
gh workflow run repository.yml            # builds the package source again without it
```

Computers and devices that already have the version keep it: `apt`, `dnf` and Android do not go back to an older
one. To repair them, publish a higher version. If no published release is left, the second command fails and the old
package source stays; `gh api -X DELETE repos/ppotepa/WBeam/pages` switches it off.

## Build packages on your own computer

```bash
export WBEAM_TAG=v0.2.0-beta.1
bash scripts/ci/build_apk_release.sh                   # needs the four WBEAM_ANDROID_... variables, see the script
bash scripts/ci/build_package.sh deb dist/*.apk        # or rpm
podman run --rm -v "$PWD:/w:ro,z" debian:12 bash /w/scripts/ci/try-package.sh /w/dist/waybeam_*.deb
```
