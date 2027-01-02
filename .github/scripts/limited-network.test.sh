#!/bin/bash
# Checks limited-network.sh against a name server that says 192.0.2.1 to every question; ci.yml runs this.
set -euo pipefail
cd "$(dirname "$0")"
work=$(mktemp -d)
real=
trap '[ -z "$real" ] || kill "$real"; rm -rf "$work"' EXIT

python3 - "$work/port" <<'PY' &
import os, socket, sys
server = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
server.bind(("127.0.0.1", 0))
with open(sys.argv[1] + ".new", "w") as out:
    out.write(str(server.getsockname()[1]))
os.rename(sys.argv[1] + ".new", sys.argv[1])
while True:
    packet, client = server.recvfrom(4096)
    at = 12
    while packet[at]:
        at += 1 + packet[at]
    is_a = packet[at + 1 : at + 3] == b"\0\1"
    answer = b"\xc0\x0c\0\1\0\1\0\0\0\x3c\0\4\xc0\0\2\1" if is_a else b""
    server.sendto(packet[:2] + b"\x81\x80\0\1" + bytes([0, is_a]) + b"\0\0\0\0" + packet[12 : at + 5] + answer, client)
PY
real=$!
for _ in {1..100}; do [ ! -e "$work/port" ] || break; sleep 0.1; done
LIMITED_NETWORK_UPSTREAM=127.0.0.1#$(cat "$work/port")
export LIMITED_NETWORK_UPSTREAM
printf 'good.net # why\n*.below.net\n' > "$work/hosts"

failed=0
expect() { # <what is checked> <expected> <got>
  [ "$2" = "$3" ] || { echo "::error::limited-network.sh: $1: expected '$2', got '$3'"; failed=1; }
}
limited() { ./limited-network.sh "$@" 2>&1; }
# shellcheck disable=SC2016
ask='for host; do getent ahostsv4 "$host" > /dev/null && echo "$host yes" || echo "$host no"; done'
out=$(GITHUB_STEP_SUMMARY=$work/summary limited "$work/hosts" bash -c "$ask" _ good.net a.b.below.net below.net bad.net localhost none.invalid "$(hostname)")
expect "the answers" "good.net yes a.b.below.net yes below.net no bad.net no localhost yes none.invalid no $(hostname) yes" \
  "$(grep -E ' (yes|no)$' <<< "$out" | paste -sd' ')"
expect "what was refused" "bad.net below.net" "$(grep -xE '[a-z.]+' <<< "$out" | paste -sd' ')"
expect "the summary" 2 "$(grep -c '^- `' "$work/summary")"
out=$(GITHUB_STEP_SUMMARY='' limited --observe "$work/hosts" bash -c "$ask" _ bad.net)
expect "observing" "bad.net yes bad.net" "$(grep -E '^bad' <<< "$out" | paste -sd' ')"
expect "the user" "$(id)" "$(limited "$work/hosts" id)"
expect "the folder and the environment" "$PWD|a  b|$PATH" \
  "$(VAR='a  b' limited "$work/hosts" bash -c 'echo "$PWD|$VAR|$PATH"')"
expect "the limits" "$(ulimit -n 777; ulimit -a)" "$(ulimit -n 777; limited "$work/hosts" bash -c 'ulimit -a')"
status=0
limited "$work/hosts" bash -c 'exit 7' > /dev/null || status=$?
expect "the exit code" 7 "$status"
[ "$failed" = 0 ] && echo "limited-network.sh works as expected"
exit "$failed"
