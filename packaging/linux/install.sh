#!/bin/sh
# Installs OpenIDEA GPUI for the current user: the binary to ~/.local/bin, the menu entry and the icon
# under ~/.local/share (or $XDG_DATA_HOME). Run it from the unpacked folder; PREFIX overrides ~/.local.
set -eu
here="$(cd "$(dirname "$0")" && pwd)"
id=io.github.pecnikas.openidea-gpui
if [ -n "${PREFIX:-}" ]; then
  prefix="$PREFIX" share="$PREFIX/share"
else
  prefix="$HOME/.local" share="${XDG_DATA_HOME:-$HOME/.local/share}"
fi
install -Dm755 "$here/openidea-gpui" "$prefix/bin/openidea-gpui"
install -Dm644 "$here/$id.png" "$share/icons/hicolor/512x512/apps/$id.png"
mkdir -p "$share/applications"
sed "s|^Exec=openidea-gpui|Exec=$prefix/bin/openidea-gpui|" "$here/$id.desktop" > "$share/applications/$id.desktop"
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database -q "$share/applications" || true
echo "installed $prefix/bin/openidea-gpui"
