#!/bin/sh
# Type-checks the workspace and its tests for Windows, from Linux or macOS. CI runs on Windows only at night.
set -eu
target=x86_64-pc-windows-gnu

if ! rustup target list --installed | grep -qx "$target"; then
  echo "The Rust target $target is missing. Install it with: rustup target add $target" >&2
  exit 1
fi
# The C and C++ parts of the dependencies are compiled.
for tool in x86_64-w64-mingw32-gcc x86_64-w64-mingw32-g++; do
  if ! command -v "$tool" >/dev/null; then
    echo "$tool is missing. Install mingw-w64 with: apt install gcc-mingw-w64-x86-64 g++-mingw-w64-x86-64" >&2
    echo "On macOS: brew install mingw-w64" >&2
    exit 1
  fi
done

export CARGO_INCREMENTAL=0
exec cargo check --locked --keep-going --workspace --all-targets --target "$target"
