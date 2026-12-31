# Make a release

The pipeline runs on our own computer. It tests the commit, builds and signs the packages, tries them out, pushes
the branch and, for a version tag, creates a draft for manual testing. Publishing the draft also updates the package
source for `apt` and `dnf`.

The workflows on GitHub do the same, but only when they are [started by hand](#with-github-actions).
See [Windows packaging](../scripts/windows/PACKAGING.md) for the contents and signing requirements of the
[Windows preview](WINDOWS.md).

## The pipeline on your own computer

On Windows, with WSL 2, Python, the Android SDK and the tools of the [Windows build](WINDOWS.md#reproduce-the-build):

```powershell
pwsh scripts/local-ci.ps1 -BuildRoot X:\Build\WBeam\local-ci   # the first time: names the directory for everything
pwsh scripts/local-ci.ps1                                      # test the commit
pwsh scripts/local-ci.ps1 -Push                                # and push the branch if all of it passed
```

The first run sets up a WSL distribution `wbeam-ci`, a Rust compiler and the Android tools below that directory,
some 60 GB with all caches. It accepts Google's licences for the Android tools. Nothing else on the computer changes.

| Part | What runs |
| --- | --- |
| `checks` | `scripts/check.sh`, each part in a container like GitHub's, and both ends of the cable tunnel |
| `app`, `package` | The signed app, the DEB on Debian 12, the RPM on Fedora 43 |
| `install`, `repository` | Installing, starting and removing on clean systems, also from a package source |
| `trials` | The RPM on GNOME and Sway without a screen: picture, touch, sound, clipboard and the panel |
| `windows` | Both architectures with tests, ZIP and MSI, both apps, and the packaged host with pretend devices |

The packages, pictures of the panel, logs and `passed.json` are in `out` below the directory. Without the
[key of the app](#1-the-key-of-the-app) a test key signs it, and `TEST-KEY.txt` says so: such packages are not for a
release. The run names what it leaves out: KDE without a render device, and the pretend device on a virtual USB port.
No pipeline replaces a real computer with a real device.

On Linux, `sudo scripts/ci/local.sh` runs the same without the Windows part, or only some parts: `sudo
scripts/ci/local.sh checks`. `wsl --unregister wbeam-ci` and deleting the directory remove everything again.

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

### 4. Tell the pipeline

Name the key of the app in the PowerShell window that starts the pipeline:

```powershell
$env:WBEAM_ANDROID_KEYSTORE_PATH = 'X:\keys\waybeam-release.keystore'
$env:WBEAM_ANDROID_KEY_ALIAS = 'waybeam'
$env:WBEAM_ANDROID_STORE_PASSWORD = Read-Host 'Password' -MaskInput
$env:WBEAM_ANDROID_KEY_PASSWORD = $env:WBEAM_ANDROID_STORE_PASSWORD
```

### 5. Tell GitHub

The package source is still built there, and the workflow **Release** needs the same. The secrets live in an environment called `release`:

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
2. Commit, and run the pipeline with a tag. Test versions end in `-alpha.N`, `-beta.N` or `-rc.N` (N up to 29, for
   rc up to 38); a version without such an end is final. The tag must fit the version from step 1.

   ```powershell
   pwsh scripts/local-ci.ps1 -Tag v0.2.0-beta.1 -Push -Draft
   ```

3. When everything passed, it pushes the branch and the tag, and makes a draft release with checksums. A second run
   replaces the draft. It refuses to replace a release that is already published; use the next number then.
4. Try the draft on a real computer with a real device: install the package over the previous version, open the panel,
   press **Extend desktop**, then **Mirror a screen**, touch, unplug and connect again, stop.
5. Publish the draft. The workflow **Package source** then offers the packages to `apt` and `dnf`: final versions as
   `stable`, the newest version of any kind as `beta`. Until the first final version there is only `beta`.

After a change in the files, take the tag of a draft away before the next run:
`git push --delete origin v0.2.0-beta.1`.

### With GitHub Actions

The workflows **Checks**, **Release** and **Windows egui verification** wait for a start by hand, for example
`gh workflow run release.yml --ref v0.2.0-beta.1`. **Release** needs the secrets, and makes a draft only for a tag.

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
