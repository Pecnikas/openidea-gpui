#!/bin/bash
# Regenerates AppIcon.png, AppIcon.icns and the Linux 512 px icon from AppIcon.svg (macOS only).
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
swiftc -O "$here/render-svg.swift" -o "$tmp/render"
set=$tmp/AppIcon.iconset
mkdir "$set"
for s in 16 32 128 256 512; do
  "$tmp/render" "$here/AppIcon.svg" "$set/icon_${s}x${s}.png" "$s"
  "$tmp/render" "$here/AppIcon.svg" "$set/icon_${s}x${s}@2x.png" "$((s * 2))"
done
cp "$set/icon_512x512@2x.png" "$here/AppIcon.png"
cp "$set/icon_512x512.png" "$here/../linux/io.github.pecnikas.openidea-gpui.png"
iconutil -c icns "$set" -o "$here/AppIcon.icns"
