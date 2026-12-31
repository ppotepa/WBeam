# Real desktops without a screen, for try-picture.sh and try-panel.sh.
FROM registry.fedoraproject.org/fedora:43
ENV LANG=C.UTF-8
RUN dnf -y --setopt=fastestmirror=1 --setopt=minrate=300k --setopt=timeout=15 install --setopt=install_weak_deps=False \
      gnome-shell sway kwin kscreen libkscreen xdg-desktop-portal xdg-desktop-portal-wlr xdg-desktop-portal-gnome grim \
      pipewire wireplumber pipewire-utils pipewire-gstreamer wl-clipboard dbus-daemon dbus-tools \
      python3 python3-gobject python3-cairo gtk3 at-spi2-core webkit2gtk4.1 glibc-langpack-pl \
      gstreamer1 gstreamer1-plugins-base gstreamer1-plugins-good gstreamer1-plugins-bad-free gstreamer1-plugin-openh264 \
      avahi avahi-tools android-tools zbar libayatana-appindicator-gtk3 polkit \
      adwaita-icon-theme adwaita-cursor-theme google-noto-sans-fonts \
      curl cpio findutils iproute iproute-tc procps-ng util-linux which \
    && dnf clean all
