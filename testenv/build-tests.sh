#!/bin/bash
# Builds the test binaries that testenv/run.sh starts and writes what nextest needs to know about them.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
cd "${TESTENV_REPO:-$(dirname "$here")}"
mapfile -t targets < <(awk '!/^#/ && NF && $2 != "lib" {print $2}' "$here"/suites/*.tests | sort -u | sed 's/^/--test=/')
# --workspace keeps the features, and so the built crates, the same whatever is selected.
select=(--locked --workspace --lib "${targets[@]}")
mkdir -p target/testenv/store && chmod -R a+rwX target/testenv
cargo nextest list "${select[@]}" --list-type binaries-only --message-format json > target/testenv/binaries.json
cargo metadata --locked --format-version 1 > target/testenv/cargo.json
cp "$here/nextest.toml" target/testenv/nextest.toml
