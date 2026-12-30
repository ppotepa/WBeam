# The EVDI display driver

Most computers do not need this driver. GNOME 43 and newer, KDE Plasma 6 and Sway add the display for WayBeam
themselves. The driver is for other desktops. It is a kernel module, so it has to be built for each kernel.

## Install

From a source checkout:

```bash
./install-waybeam --backend evdi
```

With an installed package, open **Settings** in the panel and press **Install driver** under **Display driver
(EVDI)**, or run
`sudo waybeam deps virtual install --yes`.

Then restart the picture. In **Options > Extend desktop using** you can choose the driver for one device.

| System | Package |
| --- | --- |
| Debian 12, Ubuntu 24.04 | `evdi-dkms` and `libevdi0` or `libevdi1` from the distribution |
| Fedora 43 | The package of the [DisplayLink RPM project](https://github.com/displaylink-rpm/displaylink-rpm), which the installer downloads |

## Secure Boot

With Secure Boot the computer loads only drivers that are signed with a known key; `mokutil --sb-state` says
whether it is on. The driver is built on your computer, so its key must be enrolled once:

- **Fedora:** the installer asks for a one-time password and then stops. Restart, choose **Enroll MOK**,
  **Continue**, **Yes** and type the password. Then run the installer again.
- **Debian:** run `sudo mokutil --import /var/lib/dkms/mok.pub`, restart and enroll the key in the same way.
- **Ubuntu** asks for the password by itself while it installs the driver.

These steps follow the scripts and the distributions' tools. Nobody has recorded them on a computer with Secure
Boot yet.

## If it does not work

```bash
waybeam deps virtual check                                   # what is missing
bash /usr/lib/waybeam/scripts/evdi-diagnose.sh --verbose     # in a checkout: scripts/evdi-diagnose.sh
```

| What you find | What to do |
| --- | --- |
| `evdi-kernel-module` | The module was not built for this kernel. Compare `uname -r` with `dkms status`, install the headers of the running kernel, and look into the `make.log` that the check names. |
| Built, but not loaded | See [Secure Boot](#secure-boot). Without Secure Boot: `sudo modprobe evdi initial_device_count=4`. |
| `libevdi-runtime-library` | Install `libevdi1` or `libevdi0`. On Fedora it comes with the DisplayLink package. |
| `evdi-drm-access` | Log out and in again. Your account needs access to the new device in `/dev/dri`. |

**Known faults.** EVDI 1.12.0, the version of Debian 12, loses 16 to 24 MB of memory with every start of a picture;
the memory comes back only with a restart of the computer. The
[repair](https://github.com/DisplayLink/evdi/commit/0e28223e9) is in EVDI 1.13.1 and newer. With EVDI 1.15.1 on
Fedora 43 the memory did not grow.

## Remove

```bash
sudo rm -f /etc/modules-load.d/wbeam-evdi.conf /etc/modprobe.d/wbeam-evdi.conf \
  /etc/udev/rules.d/70-wbeam-evdi.rules /etc/ld.so.conf.d/displaylink-evdi.conf
sudo udevadm control --reload-rules && sudo ldconfig
```

Then remove the package `evdi-dkms` (Debian, Ubuntu) or `displaylink` (Fedora), unless a DisplayLink dock needs it.
