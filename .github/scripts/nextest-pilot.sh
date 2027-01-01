#!/bin/bash
# nextest-pilot.sh <package> <targets in a batch>: the whole package with a process per test.
set -uo pipefail
pkg=$1 size=$2
mem=$(awk '/^MemTotal/ { print int($2 / 1048576 + 0.5) }' /proc/meminfo); cpus=$(nproc)
threads=$((cpus < mem ? cpus : mem)); jobs=$((mem / 3)); [ $jobs -le "$cpus" ] || jobs=$cpus
echo "cpus $cpus memory $mem: $threads tests, $jobs links"
mapfile -t tests < <(cargo metadata --locked --format-version 1 --no-deps | jq -r --arg p "$pkg" '.packages[] | select(.name == $p) | .targets[] | select(.kind[0] == "test") | .name' | sort)
run() {
  echo "::group::$pkg $*"
  local s=$(date +%s) b
  local -a j=(); [ "$1" = --lib ] || j=(--build-jobs "$jobs")
  cargo nextest run --locked --no-run -p "$pkg" "${j[@]}" "$@" 2>&1 | tail -3; b=$(date +%s)
  cargo nextest run --locked --no-fail-fast --profile ci --no-tests pass --test-threads "$threads" -p "$pkg" "$@" 2>&1 | tee -a all.log
  echo "PILOT $1 $# flags: build $((b - s)) s, run $(($(date +%s) - b)) s"
  cp target/nextest/ci/junit.xml "junit-$(date +%s).xml" 2>/dev/null || true
  find target/debug -type f -size +200M -perm -u+x ! -name 'openidea-*' -delete
  echo "::endgroup::"
}
run --lib --bins
for ((i = 0; i < ${#tests[@]}; i += size)); do
  f=(); for t in "${tests[@]:i:size}"; do f+=(--test "$t"); done
  run "${f[@]}"
done
echo "=== not passed"
sed 's/\x1b\[[0-9;]*m//g' all.log | grep -E '^ +(FAIL|FLAKY|FLKY|TIMEOUT|TMT|SIG[A-Z]+|ABORT|LEAK|LEAK-FAIL|TRY [0-9]+ [A-Z]+) ' | sed 's/^ *//' | sort | uniq -c
sed 's/\x1b\[[0-9;]*m//g' all.log | grep -E '^ +Summary'
