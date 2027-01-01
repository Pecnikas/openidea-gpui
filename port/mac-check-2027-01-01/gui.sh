#!/bin/bash
# The release app on this runner: Ruby coverage (#240), then Back and Forward (#102).
set -u
here=$(cd "$(dirname "$0")" && pwd)
out=$PWD/mac-check-out
mkdir -p "$out"
w=$HOME/check
mkdir -p "$w"
n=0
swiftc -O "$here/drive.swift" -o "$w/drive" || exit 1
d() { "$w/drive" "$@" 2> >(grep -v ParavirtDriver >&2); }
pic() { n=$((n + 1)); local f; f=$(printf '%02d-%s.png' $n "$1"); screencapture -x -m "$out/$f"; d texts > "$out/${f%.png}.txt"; echo "== $f"; }
# Waits until the screen shows a text.
see() { local i; for ((i = 0; i < ${2:-60}; i++)); do d texts | grep -qF -- "$1" && { echo "seen: $1"; return 0; }; sleep 1; done; echo "NOT SEEN: $1"; return 1; }
menu() { osascript -e "tell application \"System Events\" to tell (first process whose unix id is $pid) to click menu item \"$2\" of menu \"$1\" of menu bar item \"$1\" of menu bar 1"; }

sw_vers
d probe
d display 1680
sleep 3
pic desktop
tag=v0.4.0 dmg=OpenIDEA-GPUI-0.4.0-macos-arm64.dmg
(cd "$w" && gh release download "$tag" -R "$GITHUB_REPOSITORY" -p "$dmg" -p "$dmg.sha256" && cat "$dmg.sha256" && shasum -a 256 "$dmg" && shasum -a 256 -c "$dmg.sha256") || exit 1
hdiutil attach -nobrowse -readonly -mountpoint "$w/mnt" "$w/$dmg" | tail -1
ls "$w/mnt"
cp -R "$w"/mnt/*.app "$w/"
hdiutil detach "$w/mnt" | tail -1
app=$(ls -d "$w"/*.app)
bin=$app/Contents/MacOS/openidea-gpui
"$bin" --version

project=$w/ruby-app
cp -R fixtures/ruby-app "$project"
which ruby bundle; ruby -v
(cd "$project" && bundle install 2>&1 | tail -3; grep -c simplecov Gemfile Gemfile.lock)
export OPENIDEA_GPUI_CONFIG_DIR=$w/config OPENIDEA_GPUI_DATA_DIR=$w/data OPENIDEA_GPUI_NEW_INSTANCE=1 OPENIDEA_GPUI_COMMANDS=$w/commands
mkdir -p "$w/config" "$w/data"
printf '[general]\nlastRunVersion = "0.4.0"\n\n[mcpServer]\nenabled = true\nrunWithoutConfirmation = true\n' > "$w/config/settings.toml"
printf '{"projects": ["%s"], "locations": [], "restricted": []}' "$(cd "$project" && pwd -P)" > "$w/data/project-trust.json"
: > "$w/commands"
"$bin" "$project" > "$out/app.log" 2>&1 < /dev/null &
pid=$!
ask() { python3 "$here/mcp.py" "$bin" "$project" "$@"; }
sleep 20
d windows
osascript -e "tell application \"System Events\" to tell (first process whose unix id is $pid)" -e 'set frontmost to true' -e 'set position of window 1 to {0, 30}' -e 'set size of window 1 to {1500, 860}' -e 'get {position, size} of window 1' -e 'end tell'
sleep 2
pic started
ask get_run_configurations
. "$here/steps.sh"
pic end
kill $pid
wait $pid
echo "app ended: $?"
