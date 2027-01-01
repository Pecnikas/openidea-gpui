#!/bin/bash
# Usage: testenv/build-tests.sh [suite ...]
# Builds the test binaries that testenv/run.sh starts, of every suite or of those named, and writes what nextest needs
# to know about them.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
lists=("${@/#/$here/suites/}")
lists=("${lists[@]/%/.tests}")
[ $# -gt 0 ] || lists=("$here"/suites/*.tests)
targets=$(awk '!/^#/ && NF {print $2 == "lib" ? "--lib" : "--test=" $2}' "${lists[@]}" | sort -u)
cd "${TESTENV_REPO:-$(dirname "$here")}"
# --workspace keeps the features, and so the built crates, the same whatever is selected.
mapfile -t select <<< "$targets"
select+=(--locked --workspace)
mkdir -p target/testenv/store && chmod -R a+rwX target/testenv
cargo nextest list "${select[@]}" --list-type binaries-only --message-format json > target/testenv/binaries.json
cargo metadata --locked --format-version 1 > target/testenv/cargo.json
cp "$here/nextest.toml" target/testenv/nextest.toml
