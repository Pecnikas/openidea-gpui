#!/bin/bash
# Usage: testenv/run.sh <suite> [cargo nextest run arguments]
# Runs the tests of a suite (testenv/suites/<suite>.tests) in one container that has the tools they need.
# The test binaries are built on this machine first: testenv/build-tests.sh. -E narrows the list.
#
# TESTENV_REPO         the checkout whose binaries run (default: this one)
# TESTENV_BASE         base image (default ubuntu:24.04)
# TESTENV_DOCKER_ARGS  more arguments for docker run, such as a proxy
# TESTENV_THREADS      tests at once (default: one for each CPU, and at most one for each 2 GB of memory)
# TESTENV_KEEP=1       leave the container running afterwards
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
repo=${TESTENV_REPO:-$(dirname "$here")}
suite=${1:?suite: python, web, jvm, native, misc or services}
shift
[ -r "$here/suites/$suite.tests" ] || { echo "no suite $suite" >&2; exit 1; }
meta=$repo/target/testenv
[ -r "$meta/binaries.json" ] || { echo "build the tests first: testenv/build-tests.sh" >&2; exit 1; }

image=testenv:$suite name=testenv-$suite
docker image inspect "$image" > /dev/null 2>&1 ||
  docker build --network host --target "$suite" -t "$image" --build-arg BASE="${TESTENV_BASE:-ubuntu:24.04}" "$here"
[ "$suite" != services ] || docker compose -f "$here/compose.yml" up -d --wait --quiet-pull

cleanup() { [ -n "${TESTENV_KEEP:-}" ] || docker rm -f "$name" > /dev/null 2>&1 || true; }
trap cleanup EXIT
docker rm -f "$name" > /dev/null 2>&1 || true

args=(-d --name "$name" --init --network host --shm-size 1g --cap-add SYS_PTRACE --security-opt seccomp=unconfined
  --env-file "$here/suites/$suite.env" -v "$repo:$repo" -v "$here:/opt/testenv-suite:ro"
  -v "$(command -v cargo-nextest):/usr/local/bin/cargo-nextest:ro" -w "$repo")
grep -q '^OPENIDEA_SERVER_BINARY=' "$here/suites/$suite.env" ||
  args+=(-e OPENIDEA_SERVER_BINARY="$repo/target/debug/openidea-server")
if [ "$suite" = services ]; then
  mkdir -p /tmp/testenv
  args+=(-v /var/run/docker.sock:/var/run/docker.sock -v /tmp/testenv:/tmp/testenv -v testenv_certs:/certs:ro)
fi
# shellcheck disable=SC2086
docker run "${args[@]}" ${TESTENV_DOCKER_ARGS:-} "$image" sleep infinity > /dev/null
# Tests run as an ordinary user: root ignores file permissions, which some of them check.
docker exec "$name" sh -c 'id tester > /dev/null 2>&1 || useradd --create-home --shell /bin/bash tester'
[ ! -r "$here/suites/$suite.setup.sh" ] || docker exec "$name" bash "/opt/testenv-suite/suites/$suite.setup.sh" "$repo"

cpus=$(nproc) mem=$(awk '/MemTotal/ {print int($2 / 2097152)}' /proc/meminfo 2> /dev/null || echo "$cpus")
threads=${TESTENV_THREADS:-$((cpus < mem ? cpus : mem))}

out=$repo/target/testenv/results/$suite
rm -rf "$out" && mkdir -p "$out" "$repo/target/tmp"
# The tests that skip themselves write here (crates/ide-core/src/needs.rs), as the container's user.
: > "$out/skips.jsonl" && chmod a+w "$out/skips.jsonl"
# CARGO_TARGET_TMPDIR of the integration tests.
chmod 1777 "$repo/target/tmp"

# A line of the list: <crate> <target> <test> [NAME=value ...] [no-groups]. Tests with the same settings after the
# name share one call of nextest; the test * stands for all tests of the target, <module>::* for those of a module; no-groups takes the user's other
# groups away, the one of the Docker socket too.
list() { awk '!/^#/ && NF' "$here/suites/$suite.tests"; }
settings() { awk '{$1 = $2 = $3 = ""; sub(/^ +/, ""); print}'; }
filter() {
  awk '{
    bin = $2 == "lib" ? "kind(lib)" : "binary(=" $2 ")"
    test = $3 == "*" ? "all()" : sub(/::\*$/, "::", $3) ? "test(/^" $3 "/)" : "test(/(^|::)" $3 "$/)"
    printf "%s(package(=%s) & %s & %s)", (n++ ? " | " : ""), $1, bin, test }'
}
# nextest runs what any of several -E select: the caller's becomes a part of the list's.
only="all()" rest=()
while [ $# -gt 0 ]; do
  case $1 in
    -E) only=$2; shift ;;
    *) rest+=("$1") ;;
  esac
  shift
done
failed=0 n=0
# A test that was renamed or moved would drop out of the run without a word.
unknown=$(docker exec -u tester "$name" cargo-nextest nextest list --binaries-metadata "$meta/binaries.json" \
  --cargo-metadata "$meta/cargo.json" --message-format json |
  jq -r '."rust-suites"[] | "\(."package-name") \(if .kind == "lib" then .kind else ."binary-name" end)" as $target
    | "\($target) *", (.testcases | keys[] | "\($target) \(.)")' |
  awk 'FILENAME == "-" {
      n = split($3, part, "::"); module = ""
      for (i = 1; i < n; i++) { module = module part[i] "::"; known[$1, $2, module "*"] }
      do { known[$1, $2, $3]; at = index($3, "::"); $3 = substr($3, at + 2) } while (at)
      next
    }
    !/^#/ && NF && !(($1, $2, $3) in known)' - "$here/suites/$suite.tests")
if [ -n "$unknown" ]; then
  printf 'no built test matches these lines of %s.tests:\n%s\n' "$suite" "$unknown" >&2
  failed=1
fi
while IFS= read -r set; do
  user=tester env=()
  for word in $set; do
    if [ "$word" = no-groups ]; then user=tester:tester; else env+=(-e "$word"); fi
  done
  expr=$(list | while IFS= read -r line; do [ "$(settings <<< "$line")" != "$set" ] || printf '%s\n' "$line"; done | filter)
  docker exec "$name" rm -f "$meta/store/testenv/junit.xml"
  docker exec -u "$user" "${env[@]}" -e OPENIDEA_SKIP_LOG="$out/skips.jsonl" -e NEXTEST_HIDE_PROGRESS_BAR=1 \
    "$name" xvfb-run --auto-servernum \
    cargo-nextest nextest run --binaries-metadata "$meta/binaries.json" --cargo-metadata "$meta/cargo.json" \
    --config-file "$meta/nextest.toml" --profile testenv --run-ignored all \
    --test-threads "$threads" --no-fail-fast --no-tests pass -E "($expr) & ($only)" "${rest[@]}" || failed=$?
  n=$((n + 1))
  docker exec "$name" sh -c "cp '$meta/store/testenv/junit.xml' '$out/$n.xml' && chmod a+r '$out/$n.xml'" || true
done < <(list | settings | sort -u)
"$(dirname "$here")/scripts/skip-report.sh" "$out/skips.jsonl"
exit "$failed"
