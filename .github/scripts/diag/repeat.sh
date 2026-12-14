#!/usr/bin/env bash
# repeat.sh <runs> <busy loops> <command...>: runs the command that many times in a row, with that many
# CPU-bound loops beside it; prints each failure's output and the count. Fails if any run failed.
set -u
runs=$1 load=$2
shift 2
pids=()
for ((i = 0; i < load; i++)); do
  (while :; do :; done) &
  pids+=($!)
done
fail=0
log=$(mktemp)
for ((i = 1; i <= runs; i++)); do
  start=$SECONDS
  if "$@" >"$log" 2>&1; then
    echo "run $i passed in $((SECONDS - start)) s"
  else
    fail=$((fail + 1))
    echo "::group::run $i FAILED in $((SECONDS - start)) s"
    tail -60 "$log"
    echo "::endgroup::"
  fi
done
[ ${#pids[@]} -eq 0 ] || kill "${pids[@]}"
echo "RESULT: $((runs - fail))/$runs passed with $load busy loops: $*"
[ "$fail" -eq 0 ]
