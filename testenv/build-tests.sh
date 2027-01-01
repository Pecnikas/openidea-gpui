#!/bin/bash
# Usage: testenv/build-tests.sh [suite]
# Builds the test binaries that testenv/run.sh starts, all of them or those of one suite, and writes what nextest
# needs to know about them.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
lists=("$here"/suites/${1:-*}.tests)
[ -r "${lists[0]}" ] || { echo "no suite $1" >&2; exit 1; }
cd "${TESTENV_REPO:-$(dirname "$here")}"
# A mistake in the lists or in cargo leaves the file of the last build alone.
meta=target/testenv
mkdir -p $meta/store && chmod -R a+rwX $meta
binaries() { cargo nextest list --locked "$@" --list-type binaries-only --message-format json; }
words() { awk -v lib="$1" '!/^#/ && NF && ($2 == "lib") == lib {print lib ? "--package=" $1 : "--test=" $2}' "${lists[@]}" | sort -u; }
mapfile -t targets < <(words 0)
# --workspace keeps the features, and so the built crates, the same whatever is selected.
if [ -z "${1:-}" ]; then
  binaries --workspace --lib "${targets[@]}" > $meta/new.json
else
  # The unit tests of every crate would take hours and ide-gpui's 8 GB: only those of the list.
  mapfile -t libs < <(words 1)
  [ ${#targets[@]} = 0 ] || binaries --workspace "${targets[@]}" > $meta/new-tests.json
  [ ${#libs[@]} = 0 ] || binaries "${libs[@]}" --lib > $meta/new-lib.json
  jq -s 'reduce .[] as $part ({}; . * $part)' $meta/new-*.json > $meta/new.json
  rm $meta/new-*.json
fi
mv $meta/new.json $meta/binaries.json
cargo metadata --locked --format-version 1 > $meta/cargo.json
cp "$here/nextest.toml" $meta/nextest.toml
