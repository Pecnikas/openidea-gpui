#!/bin/bash
# Usage: .github/scripts/limited-network.sh [--observe] <list of hosts> <command> [<arguments>]
# Runs the command as the same user, with a name server that knows only the hosts of the list. So a test that begins to
# need the network fails in its own pull request, and not on the day on which a server somewhere is down. Other
# processes of the machine keep the real name server: GitHub's runner needs it. At the end it says which other names were
# asked for; --observe only says it and refuses none.
# A program that has an address and no name still gets through: this is against accidents.
# The list: a host a line, `*.` in front for all below it, `#` starts a comment.
set -euo pipefail

mode=refuse
if [ "${1:-}" = --observe ]; then mode=observe; shift; fi
list=$(realpath "${1:?list of hosts}")
shift
[ $# -gt 0 ] || { echo "::error::no command"; exit 1; }
as_root() { if [ "$(id -u)" = 0 ]; then "$@"; else sudo "$@"; fi; }

work=$(mktemp -d)
server=
finish() {
  [ -z "$server" ] || as_root kill "$server" 2> /dev/null || true
  if [ -s "$work/others" ]; then
    # shellcheck disable=SC2015
    [ "$mode" = observe ] && echo "Hosts that are not in $(basename "$list"):" ||
      echo "::warning::refused, because $(basename "$list") does not have them:"
    sort "$work/others"
    if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
      { echo "### Hosts asked for that are not in the list ($mode)"; echo; sort "$work/others" | sed 's/.*/- `&`/'; echo; } >> "$GITHUB_STEP_SUMMARY"
    fi
  fi
  as_root rm -rf "$work"
}
trap finish EXIT

upstream=${LIMITED_NETWORK_UPSTREAM:-$(awk '$1 == "nameserver" { print $2; exit }' /etc/resolv.conf)}
address=127.0.0.77
: > "$work/others"
# Its output apart, or the shell that waits for it reports its end.
(as_root python3 "$(dirname "$0")/limited-network.py" "$mode" "$list" "$address" "$upstream" "$work") 2> "$work/errors" &
for _ in {1..100}; do [ ! -s "$work/pid" ] || break; sleep 0.1; done
server=$(cat "$work/pid") || { echo "::error::the name server did not start: $(cat "$work/errors")"; exit 1; }

env -0 > "$work/env"
for limit in c l n s u; do
  # In a container root may not raise every one.
  echo "ulimit -H$limit $(ulimit -H$limit) 2> /dev/null || true; ulimit -S$limit $(ulimit -S$limit) 2> /dev/null || true"
done > "$work/limits"
echo "nameserver $address" > "$work/resolv.conf"
# Not by way of systemd, which does not read resolv.conf.
sed 's/^hosts:.*/hosts: files dns/' /etc/nsswitch.conf > "$work/nsswitch.conf"
chmod 755 "$work"
status=0
# sudo changes the environment and the limits, so the command gets them from files.
# shellcheck disable=SC2016
as_root unshare --mount --propagation private bash -c '
  set -euo pipefail
  work=$1 uid=$2 gid=$3 dir=$4
  shift 4
  mount --bind "$work/resolv.conf" /etc/resolv.conf
  mount --bind "$work/nsswitch.conf" /etc/nsswitch.conf
  . "$work/limits"
  mapfile -d "" -t vars < "$work/env"
  cd "$dir"
  exec setpriv --reuid "$uid" --regid "$gid" --init-groups env -i "${vars[@]}" "$@"
' _ "$work" "$(id -u)" "$(id -g)" "$PWD" "$@" || status=$?
exit "$status"
