#!/bin/bash
# Usage: rust.sh <rustup version> <its SHA-256> <parallel rustc processes>
# Run by setup.sh as the test user: the Rust toolchain of mise.toml in that user's home folder.
set -euo pipefail

version=$(sed -n 's/^rust *= *{ *version *= *"\([^"]*\)".*/\1/p' mise.toml)
[ -n "$version" ] || { echo "::error::no rust version in mise.toml"; exit 1; }
if ! command -v rustup > /dev/null; then
  curl -fsSL --retry 5 -o "$TMPDIR/rustup-init" \
    "https://static.rust-lang.org/rustup/archive/$1/x86_64-unknown-linux-gnu/rustup-init"
  echo "$2  $TMPDIR/rustup-init" | sha256sum -c --quiet
  chmod +x "$TMPDIR/rustup-init"
  "$TMPDIR/rustup-init" -y -q --no-modify-path --profile minimal --default-toolchain none
  rm "$TMPDIR/rustup-init"
fi
rustup toolchain list | grep -q "^$version-" || rustup toolchain install "$version" --profile minimal --no-self-update
rustup default "$version"
# Only the version in use stays.
rustup toolchain list | cut -d' ' -f1 | { grep -v "^$version-" || true; } | xargs -r -n1 rustup toolchain uninstall
printf '[build]\njobs = %s\n' "$3" > "$HOME/.cargo/config.toml"
rustc --version
.github/scripts/install-nextest.sh
