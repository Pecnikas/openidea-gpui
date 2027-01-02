#!/bin/bash
# Usage: testenv/build-tests.sh [suite ...]
# Builds the test binaries that testenv/run.sh starts, those of all suites or of the named ones, and writes what
# nextest needs to know about them.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
cd "${TESTENV_REPO:-$(dirname "$here")}"
lists=()
for suite in "$@"; do lists+=("$here/suites/$suite.tests"); done
[ $# != 0 ] || lists=("$here"/suites/*.tests)
mapfile -t targets < <(awk '!/^#/ && NF && $2 != "lib" {print "--test=" $2}' "${lists[@]}" | sort -u)
mapfile -t libs < <(awk '!/^#/ && $2 == "lib" {print "--package=" $1}' "${lists[@]}" | sort -u)
mkdir -p target/testenv/store && chmod -R a+rwX target/testenv
build() { cargo nextest list --locked "$@" --list-type binaries-only --message-format json; }
# --workspace, and ide-features where crates are named, keep the features, and so the built crates, the same whatever is
# selected. Only the unit tests are built by crate: those of the big ones take the most memory and time.
parts=$(mktemp -d)
trap 'rm -rf "$parts"' EXIT
[ ${#targets[@]} = 0 ] || build --workspace "${targets[@]}" > "$parts/tests.json"
[ ${#libs[@]} = 0 ] || build "${libs[@]}" --package=ide-features --lib > "$parts/libs.json"
jq -s 'reduce .[] as $part ({}; . * $part)' "$parts"/*.json > target/testenv/binaries.json
cargo metadata --locked --format-version 1 > target/testenv/cargo.json
cp "$here/nextest.toml" target/testenv/nextest.toml
