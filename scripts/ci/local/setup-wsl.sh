#!/usr/bin/env bash
# Makes the WSL distribution of scripts/local-ci.ps1 ready: podman, and nothing of Windows on the PATH.
set -Eeuo pipefail
export DEBIAN_FRONTEND=noninteractive
mkdir -p /etc/cloud /etc/containers
touch /etc/cloud/cloud-init.disabled
printf '[boot]\nsystemd=false\n[interop]\nappendWindowsPath=false\n[user]\ndefault=root\n' > /etc/wsl.conf
apt-get update -qq
apt-get install -y -qq --no-install-recommends podman crun catatonit fuse-overlayfs netavark aardvark-dns iptables uidmap \
  git ca-certificates curl > /dev/null
# There is no systemd that podman could ask.
printf '[engine]\ncgroup_manager="cgroupfs"\nevents_logger="file"\n[containers]\nlog_driver="k8s-file"\n' > /etc/containers/containers.conf
podman --version
