#!/bin/bash
# Usage: packaging/linux/package.sh   (VERSION=x.y.z overrides the ide-gpui crate version)
# Writes dist/OpenIDEA-GPUI-<version>-linux-<arch>.tar.gz and its .sha256 from the release binary.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"
dist="$root/dist"
bin="${CARGO_TARGET_DIR:-$root/target}/release/openidea-gpui"
[ -x "$bin" ] || { echo "missing $bin; run: cargo build --release -p ide-gpui" >&2; exit 1; }

version="${VERSION:-$(awk '/^version *=/{gsub(/[" ]/,"",$3);print $3;exit}' "$root/crates/ide-gpui/Cargo.toml")}"
[ -n "$version" ] || { echo "cannot read version from $root/crates/ide-gpui/Cargo.toml" >&2; exit 1; }
id=io.github.pecnikas.openidea-gpui
name="OpenIDEA-GPUI-$version-linux-$(uname -m)"

stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT
dir="$stage/openidea-gpui-$version"
mkdir -p "$dir"
install -m755 "$bin" "$dir/openidea-gpui"
install -m755 "$here/install.sh" "$dir/install.sh"
install -m644 "$here/$id.desktop" "$dir/$id.desktop"
install -m644 "$here/$id.png" "$dir/$id.png"
for f in LICENSE NOTICE THIRD_PARTY_LICENSES.md; do cp "$root/$f" "$dir/$f"; done

mkdir -p "$dist"
tar -C "$stage" -czf "$dist/$name.tar.gz" "openidea-gpui-$version"
(cd "$dist" && sha256sum "$name.tar.gz" > "$name.tar.gz.sha256")
echo "built $dist/$name.tar.gz"
