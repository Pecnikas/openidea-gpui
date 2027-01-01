#!/bin/bash
# Usage: testenv/run.sh <suite> [cargo nextest run arguments]
# Runs the ignored tests of a suite (testenv/suites/<suite>.tests) in one container that has the tools they need.
# The test binaries are built on this machine first: testenv/build-tests.sh.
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
# nextest runs what any of its filters selects, so the caller's narrows the suite's own.
narrow='' args=()
while [ $# -gt 0 ]; do
  case $1 in
    -E | --filterset) narrow=" & ($2)" && shift ;;
    *) args+=("$1") ;;
  esac
  shift
done
[ -z "$narrow" ] || args+=(--no-tests=pass)
set -- "${args[@]}"
[ -r "$here/suites/$suite.tests" ] || { echo "no suite $suite" >&2; exit 1; }
meta=$repo/target/testenv
[ -r "$meta/binaries.json" ] || { echo "build the tests first: testenv/build-tests.sh" >&2; exit 1; }

image=testenv:$suite name=testenv-$suite
docker image inspect "$image" > /dev/null 2>&1 ||
  docker build --network host --target "$suite" -t "$image" --build-arg BASE="${TESTENV_BASE:-ubuntu:24.04}" "$here"
[ "$suite" != services ] || docker compose -f "$here/compose.yml" up --wait --quiet-pull

cleanup() { [ -n "${TESTENV_KEEP:-}" ] || docker rm -f "$name" > /dev/null 2>&1 || true; }
trap cleanup EXIT
docker rm -f "$name" > /dev/null 2>&1 || true

args=(-d --name "$name" --init --network host --shm-size 1g --cap-add SYS_PTRACE --security-opt seccomp=unconfined
  --env-file "$here/suites/$suite.env" -v "$repo:$repo" -v "$here:/opt/testenv-suite:ro"
  -v "$(command -v cargo-nextest):/usr/local/bin/cargo-nextest:ro" -w "$repo")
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
# CARGO_TARGET_TMPDIR of the integration tests.
chmod 1777 "$repo/target/tmp"

# A line of the list: <crate> <target> <test> [NAME=value ...] [no-groups]. Tests with the same settings after the
# name share one call of nextest; no-groups takes the user's other groups away, the one of the Docker socket too.
list() { awk '!/^#/ && NF' "$here/suites/$suite.tests"; }
settings() { awk '{$1 = $2 = $3 = ""; sub(/^ +/, ""); print}'; }
filter() {
  awk '{
    bin = $2 == "lib" ? "kind(lib)" : "binary(=" $2 ")"
    printf "%s(package(=%s) & %s & test(/(^|::)%s$/))", (n++ ? " | " : ""), $1, bin, $3 }'
}
failed=0 n=0
while IFS= read -r set; do
  user=tester env=()
  for word in $set; do
    if [ "$word" = no-groups ]; then user=tester:tester; else env+=(-e "$word"); fi
  done
  expr=$(list | while IFS= read -r line; do [ "$(settings <<< "$line")" != "$set" ] || printf '%s\n' "$line"; done | filter)
  docker exec -u "$user" -e OPENIDEA_SERVER_BINARY="$repo/target/debug/openidea-server" "${env[@]}" -e NEXTEST_HIDE_PROGRESS_BAR=1 "$name" xvfb-run --auto-servernum \
    cargo-nextest nextest run --binaries-metadata "$meta/binaries.json" --cargo-metadata "$meta/cargo.json" \
    --config-file "$meta/nextest.toml" --profile testenv --run-ignored only \
    --test-threads "$threads" --no-fail-fast -E "($expr)$narrow" "$@" || failed=$?
  n=$((n + 1))
  docker exec "$name" sh -c "cp '$meta/store/testenv/junit.xml' '$out/$n.xml' && chmod a+r '$out/$n.xml'" || true
done < <(list | settings | sort -u)
exit "$failed"
