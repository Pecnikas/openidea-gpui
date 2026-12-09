#!/bin/bash
# Usage: packaging/macos/bundle.sh [--dmg]   (VERSION=x.y.z overrides the ide-gpui crate version)
#
# Signing: ad-hoc by default. With DEVELOPER_ID set to a "Developer ID Application: Name (TEAMID)" identity in
# the keychain, the app (and the .dmg) are signed with it and the hardened runtime. With NOTARY_PROFILE also set
# to a notarytool keychain profile (xcrun notarytool store-credentials <profile> ...), the app and the .dmg are
# notarized and the tickets stapled.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../.." && pwd)"
dist="$root/dist"
bin="${CARGO_TARGET_DIR:-$root/target}/release/openidea-gpui"
[ -x "$bin" ] || { echo "missing $bin; run: cargo build --release -p ide-gpui" >&2; exit 1; }

# ide-gpui has its own version in its Cargo.toml
version="${VERSION:-$(awk '/^version *=/{gsub(/[" ]/,"",$3);print $3;exit}' "$root/crates/ide-gpui/Cargo.toml")}"
[ -n "$version" ] || { echo "cannot read version from $root/crates/ide-gpui/Cargo.toml" >&2; exit 1; }

app="$dist/OpenIDEA GPUI.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$bin" "$app/Contents/MacOS/openidea-gpui"
cp "$here/AppIcon.icns" "$app/Contents/Resources/AppIcon.icns"
for f in LICENSE NOTICE THIRD_PARTY_LICENSES.md; do cp "$root/$f" "$app/Contents/Resources/$f"; done
sed "s/@VERSION@/$version/g" "$here/Info.plist" > "$app/Contents/Info.plist"
developer_id="${DEVELOPER_ID:-}"
notary="${NOTARY_PROFILE:-}"
[ -z "$notary" ] || [ -n "$developer_id" ] || { echo "NOTARY_PROFILE needs DEVELOPER_ID" >&2; exit 1; }

# notarize <file>: submits and waits; prints the log of a rejected submission.
notarize() {
  local out id
  out="$(xcrun notarytool submit "$1" --keychain-profile "$notary" --wait --output-format json)" || true
  id="$(printf '%s' "$out" | plutil -extract id raw -o - - 2>/dev/null || true)"
  if ! printf '%s' "$out" | grep -q '"status" *: *"Accepted"'; then
    echo "notarization of $1 failed: $out" >&2
    [ -z "$id" ] || xcrun notarytool log "$id" --keychain-profile "$notary" >&2 || true
    exit 1
  fi
}

# Temporary folders (the notarization archive, the disk image staging), removed however the script ends.
scratch=()
# (`${a[@]+…}`: bash 3.2 on macOS calls an empty array unbound under `set -u`.)
trap 'rm -rf ${scratch[@]+"${scratch[@]}"}' EXIT

if [ -n "$developer_id" ]; then
  codesign --force --options runtime --timestamp --entitlements "$here/entitlements.plist" \
    --sign "$developer_id" "$app/Contents/MacOS/openidea-gpui"
  codesign --force --options runtime --timestamp --entitlements "$here/entitlements.plist" \
    --sign "$developer_id" "$app"
else
  codesign --force --deep --sign - "$app"
fi
codesign --verify --deep --strict "$app"
if [ -n "$notary" ]; then
  zipdir="$(mktemp -d)"
  scratch+=("$zipdir")
  zip="$zipdir/app.zip"
  ditto -c -k --keepParent "$app" "$zip"
  notarize "$zip"
  xcrun stapler staple "$app"
  xcrun stapler validate "$app"
  spctl --assess --type execute --verbose "$app"
fi
echo "built $app ($version)"

if [ "${1:-}" = "--dmg" ]; then
  dmg="$dist/OpenIDEA-GPUI-$version-macos-$(uname -m).dmg"
  stage="$(mktemp -d)"
  scratch+=("$stage")
  cp -R "$app" "$stage/"
  for f in LICENSE NOTICE THIRD_PARTY_LICENSES.md; do cp "$root/$f" "$stage/$f"; done
  ln -s /Applications "$stage/Applications"
  rm -f "$dmg"
  hdiutil create -volname "OpenIDEA GPUI" -srcfolder "$stage" -format UDZO -ov "$dmg" >/dev/null
  if [ -n "$developer_id" ]; then
    codesign --force --timestamp --sign "$developer_id" "$dmg"
  fi
  if [ -n "$notary" ]; then
    notarize "$dmg"
    xcrun stapler staple "$dmg"
    xcrun stapler validate "$dmg"
    spctl --assess --type open --context context:primary-signature --verbose "$dmg"
  fi
  (cd "$dist" && shasum -a 256 "$(basename "$dmg")" > "$(basename "$dmg").sha256")
  echo "built $dmg"
fi
