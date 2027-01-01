#!/bin/bash
# Regenerates AppIcon.ico. Needs rsvg-convert and icotool (Debian or Ubuntu: librsvg2-bin and icoutils).
# The drawing is ../macos/AppIcon.svg without the margin macOS leaves around it: Windows icons fill their square.
# At 16, 20 and 24 px its letters blur, so those sizes have a simpler drawing on the pixel grid, icon/<size>.svg.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
sed 's/viewBox="0 0 100 100"/viewBox="10 10 80 80"/' "$here/../macos/AppIcon.svg" > "$tmp/full.svg"
grep -q 'viewBox="10 10 80 80"' "$tmp/full.svg" || { echo "the viewBox of AppIcon.svg has changed" >&2; exit 1; }
images=()
for s in 16 20 24 32 40 48 64 128; do
  svg="$here/icon/$s.svg"
  [ -f "$svg" ] || svg="$tmp/full.svg"
  rsvg-convert -w "$s" -h "$s" "$svg" -o "$tmp/$s.png"
  images+=("$tmp/$s.png")
done
rsvg-convert -w 256 -h 256 "$tmp/full.svg" -o "$tmp/256.png"
icotool --create --output="$here/AppIcon.ico" "${images[@]}" --raw="$tmp/256.png"
