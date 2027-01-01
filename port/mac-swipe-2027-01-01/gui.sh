#!/bin/bash
# Two-finger swipes over the editor of a build of this branch.
set -u
here=$(cd "$(dirname "$0")" && pwd)
bin=$1
out=$PWD/mac-check-out
w=$HOME/check
mkdir -p "$out" "$w"
n=0 failed=0
swiftc -O "$here/drive.swift" -o "$w/drive" || exit 1
d() { "$w/drive" "$@" 2> >(grep -v ParavirtDriver >&2); }
pic() { n=$((n + 1)); local f; f=$(printf '%02d-%s.png' $n "$1"); screencapture -x -m "$out/$f"; d texts > "$out/${f%.png}.txt"; echo "== $f"; }
ask() { python3 "$here/mcp.py" "$bin" "$project" "$@"; }
where() { ask get_current_file | grep -oE '(first|long|third)\.conf' | head -1; }
# The file that must be current after the step.
at() { local now; sleep 1.5; now=$(where); if [ "$now" = "$2" ]; then echo "ok    $1: $now"; else echo "WRONG $1: $now, not $2"; failed=1; fi; }
shows() { if d texts | grep -qF -- "$2"; then echo "ok    $1: shows \"$2\""; else echo "WRONG $1: no \"$2\""; failed=1; fi; }
hides() { if d texts | grep -qF -- "$2"; then echo "WRONG $1: shows \"$2\""; failed=1; else echo "ok    $1: no \"$2\""; fi; }

sw_vers
d probe
d display 1680
project=$w/swipe-app
mkdir -p "$project"
project=$(cd "$project" && pwd -P)
echo "the first file" > "$project/first.conf"
python3 -c 'print("LINESTART " + "middle of a long line " * 30 + "LINEEND"); [print("row", i) for i in range(200)]' > "$project/long.conf"
echo "the third file" > "$project/third.conf"
export OPENIDEA_GPUI_CONFIG_DIR=$w/config OPENIDEA_GPUI_DATA_DIR=$w/data OPENIDEA_GPUI_NEW_INSTANCE=1 OPENIDEA_GPUI_COMMANDS=$w/commands

start() {
  rm -rf "$w/config" "$w/data"
  mkdir -p "$w/config" "$w/data"
  printf '[general]\nlastRunVersion = "0.4.0"\n\n[mcpServer]\nenabled = true\nrunWithoutConfirmation = true\n' > "$w/config/settings.toml"
  printf '{"projects": ["%s"], "locations": [], "restricted": []}' "$project" > "$w/data/project-trust.json"
  : > "$w/commands"
  "$bin" "$project" >> "$out/app.log" 2>&1 < /dev/null &
  pid=$!
  sleep 20
  osascript -e "tell application \"System Events\" to tell (first process whose unix id is $pid)" -e 'set frontmost to true' -e 'set position of window 1 to {0, 30}' -e 'set size of window 1 to {1500, 860}' -e 'get {position, size} of window 1' -e 'end tell'
  for f in first long third; do echo "open $project/$f.conf" >> "$w/commands"; sleep 3; done
  d move 800 400
  sleep 1
}

defaults write -g AppleEnableSwipeNavigateWithScrolls -bool true
d setting
start
at "opened" third.conf
pic third
d scroll 20 0 momentum; at "swipe right" long.conf; pic back-to-long
shows "its start" LINESTART
d scroll 20 0 momentum; at "swipe right again" first.conf; pic back-to-first
d scroll 20 0 momentum; at "swipe right with nothing left" first.conf
d scroll -20 0 momentum; at "swipe left" long.conf; pic forward-to-long
shows "its start, whatever the momentum" LINESTART
d scroll -20 0; at "swipe left over the long line" long.conf; pic long-line-scrolled
hides "the text scrolled" LINESTART
d scroll 60 0; at "swipe right, to the left edge on the way" long.conf
shows "its start" LINESTART
d scroll 1 -30 momentum; at "vertical scroll" long.conf; pic long-scrolled-down
d scroll 1 60 momentum; at "vertical scroll back" long.conf
d scroll -900 0 momentum; at "swipe left, to the right edge on the way" long.conf; pic long-line-end
shows "its end" LINEEND
d scroll -20 0 momentum; at "swipe left from the right edge" third.conf; pic forward-to-third
d scroll 4 0; at "short swipe" third.conf
d scroll 20 0 back; at "swipe right that goes back" third.conf
d scroll 20 0 shift; at "swipe right with shift" third.conf
d wheel 5; at "mouse wheel" third.conf
d scroll 6 40; at "slanted scroll" third.conf
kill $pid; wait $pid

defaults write -g AppleEnableSwipeNavigateWithScrolls -bool false
d setting
start
at "opened with the setting off" third.conf
d scroll 20 0 momentum; at "swipe right, setting off" third.conf; pic setting-off
echo "key: back"; d key 33 cmd; at "cmd-[ with the setting off" long.conf
d scroll -20 0 momentum; at "swipe left, setting off" long.conf
kill $pid; wait $pid
echo "failed: $failed"
exit $failed
