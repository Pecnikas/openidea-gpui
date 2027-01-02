#!/bin/bash
# Usage: packaging/plugins.sh [key-file]
# Not part of a release while the app has plugins switched off (packaging/README.md).
# Writes the plugin marketplace of a release into dist/: each plugin of plugins/official as a signed package,
# and plugins-index.json, which the app reads from the latest release (ide_host::plugins::OFFICIAL_MARKET_INDEX).
# The key comes from `openidea-plugin keygen`. Without one the marketplace is there and empty. With one it has every
# plugin of plugins/official, or this fails. Their web pages are not checked in: `plugins/build.sh --web` builds them.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/.." && pwd)"
dist="${DIST:-$repo/dist}"
tool="${CARGO_TARGET_DIR:-$repo/target}/release/openidea-plugin"
[ -x "$tool" ] || tool="$tool.exe"
if [ ! -x "$tool" ]; then
  echo "missing $tool; run: cargo build --release -p ide-host --bin openidea-plugin" >&2
  exit 1
fi
mkdir -p "$dist"
market="$(mktemp -d)"
trap 'rm -rf "$market"' EXIT

if [ $# -eq 0 ]; then
  echo "no signing key: the marketplace is empty" >&2
  "$tool" index "$market" --out "$dist/plugins-index.json"
  exit 0
fi

for plugin in "$repo"/plugins/official/*/; do
  id="$(basename "$plugin")"
  if [ -d "$plugin/web-src" ] && [ ! -d "$plugin/web" ]; then
    echo "$id has no web page: build it first with plugins/build.sh --web" >&2
    exit 1
  fi
  "$tool" pack "$plugin" --key "$1" --publisher openidea --out "$market/$id.oiplugin"
done
"$tool" index "$market" --publisher openidea --name "OpenIDEA GPUI" --key "$1" --out "$market/plugins-index.json"
# What the app lists is the index, whatever was packed.
missing=0
for manifest in "$repo"/plugins/official/*/plugin.toml; do
  id="$(sed -n 's/^id *= *"\(.*\)".*/\1/p' "$manifest" | head -n 1)"
  if [ -z "$id" ] || ! grep -qF "\"id\": \"$id\"" "$market/plugins-index.json"; then
    echo "the index lacks ${id:-the plugin of $manifest}" >&2
    missing=1
  fi
done
[ "$missing" = 0 ] || exit 1
rm -f "$dist"/*.oiplugin
cp "$market"/*.oiplugin "$market/plugins-index.json" "$dist/"
if [ -d "$market/screenshots" ]; then
  echo "screenshots are not published: a release holds no folders" >&2
  exit 1
fi
