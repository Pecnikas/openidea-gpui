#!/bin/bash
# Installs the cargo-nextest that .config/nextest.toml recommends into Cargo's bin folder, once.
set -euo pipefail

version=0.9.155
bin=${CARGO_HOME:-$HOME/.cargo}/bin
! "$bin/cargo-nextest" nextest --version 2>/dev/null | grep -q "^cargo-nextest $version " || exit 0
case "$(uname -s)-$(uname -m)" in
  Linux-x86_64) target=x86_64-unknown-linux-gnu sha256=57a03a92e0777006803c182d1008645f63970ee1a6ccba205f06ae9971d3ded3 ;;
  Darwin-*) target=universal-apple-darwin sha256=af610191a52cf5a939385b49f5bdb2eea2800235a19ec71ea2a0e4e34fe0fec2 ;;
  MINGW*-x86_64 | MSYS*-x86_64) target=x86_64-pc-windows-msvc sha256=b587e0589dc53fab9054eda963897cebc7f8a185732213a61c6e3cc0bd694328 ;;
  *) echo "::error::no cargo-nextest for $(uname -s) on $(uname -m)"; exit 1 ;;
esac
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
curl -fsSL --retry 5 -o "$work/nextest.tar.gz" \
  "https://github.com/nextest-rs/nextest/releases/download/cargo-nextest-$version/cargo-nextest-$version-$target.tar.gz"
echo "$sha256  $work/nextest.tar.gz" | { sha256sum -c --quiet 2>/dev/null || shasum -a 256 -c - > /dev/null; }
mkdir -p "$bin"
tar -xzf "$work/nextest.tar.gz" -C "$bin"
"$bin/cargo-nextest" nextest --version | head -1
