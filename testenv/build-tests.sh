#!/bin/bash
# Usage: testenv/build-tests.sh [suite ...]
# Builds the test binaries that testenv/run.sh starts, those of every suite without an argument, and writes what
# nextest needs to know about them.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
cd "${TESTENV_REPO:-$(dirname "$here")}"
lists=("${@/%/.tests}")
[ $# -gt 0 ] || lists=($(cd "$here/suites" && ls ./*.tests))
mapfile -t targets < <(cd "$here/suites" && awk '!/^#/ && NF {print $2 == "lib" ? "--lib" : "--test=" $2}' "${lists[@]}" | sort -u)
# --workspace keeps the features, and so the built crates, the same whatever is selected.
select=(--locked --workspace "${targets[@]}")
mkdir -p target/testenv/store && chmod -R a+rwX target/testenv
cargo nextest list "${select[@]}" --list-type binaries-only --message-format json > target/testenv/binaries.json
cargo metadata --locked --format-version 1 > target/testenv/cargo.json
cp "$here/nextest.toml" target/testenv/nextest.toml
