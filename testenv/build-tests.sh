#!/bin/bash
# Usage: testenv/build-tests.sh [suite ...]
# Builds the test binaries that testenv/run.sh starts, of all suites or of those named, and writes what nextest needs
# to know about them.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
cd "${TESTENV_REPO:-$(dirname "$here")}"
lists=("${@/%/.tests}")
[ $# -gt 0 ] || lists=(python.tests web.tests jvm.tests native.tests misc.tests services.tests)
tests=$(cd "$here/suites" && awk '!/^#/ && NF {print $1, $2}' "${lists[@]}" | sort -u)
mkdir -p target/testenv/store && chmod -R a+rwX target/testenv
build() { cargo nextest list --locked "$@" --list-type binaries-only --message-format json; }
# --workspace keeps the features, and so the built crates, the same whatever is selected. With --lib it would build the
# unit tests of every crate, so those have a call of their own.
mapfile -t targets < <(awk '$2 != "lib" {print "--test=" $2}' <<< "$tests" | sort -u)
mapfile -t libs < <(awk '$2 == "lib" {print "--package=" $1}' <<< "$tests")
{
  [ ${#targets[@]} = 0 ] || build --workspace "${targets[@]}"
  [ ${#libs[@]} = 0 ] || build --lib "${libs[@]}"
} | jq -s '.[0]["rust-binaries"] = (map(.["rust-binaries"]) | add) | .[0]' > target/testenv/binaries.json
cargo metadata --locked --format-version 1 > target/testenv/cargo.json
cp "$here/nextest.toml" target/testenv/nextest.toml
