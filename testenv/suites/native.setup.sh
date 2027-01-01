#!/bin/bash
# What the tests look for in the home folder of the user that runs them, and the workspace's own plugin CLI.
# Argument: the repository's root.
set -euo pipefail
for home in /root /home/*; do
  # rustup's proxies, where rustup-init puts them.
  [ -d "$home/.cargo" ] || ln -s /opt/cargo "$home/.cargo"
  chown -Rh --reference="$home" "$home/Library" "$home/.cargo"
done
[ -z "${1:-}" ] || ln -sf "$1/target/debug/openidea-plugin" /usr/local/bin/openidea-plugin
