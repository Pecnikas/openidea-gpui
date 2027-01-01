#!/bin/bash
# What every suite needs: the libraries the GUI test binaries link, an X server, git and a C toolchain.
. /opt/testenv/lib.sh
apt_install ca-certificates curl git jq unzip zip xz-utils zstd file procps psmisc less subversion openssh-client \
  build-essential pkg-config python3 locales tzdata \
  xvfb xauth libxkbcommon0 libxkbcommon-x11-0 libwayland-client0 libvulkan1 mesa-vulkan-drivers \
  libx11-xcb1 libxcb1 libfontconfig1 libfreetype6 fonts-dejavu-core
# Some tests check file permissions, which root ignores.
# ubuntu:24.04 has a user with this number already.
userdel -r ubuntu 2>/dev/null || true
useradd --create-home --shell /bin/bash --uid 1000 tester
