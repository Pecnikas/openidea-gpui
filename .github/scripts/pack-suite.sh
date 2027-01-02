#!/bin/bash
# Usage: .github/scripts/pack-suite.sh <suite> <archive.tar.zst>
# Packs what testenv/run.sh <suite> needs from target/ after testenv/build-tests.sh: the test binaries of the suite,
# the programs they start, and nextest's description of them. Unpack with `tar -xp` in a checkout at the same path:
# the binaries know where they were built.
set -euo pipefail
cd "$(dirname "$0")/../.."
suite=${1:?suite} archive=${2:?archive}
meta=target/testenv
ids=$(awk '!/^#/ && NF {print $2 == "lib" ? $1 : $1 "::" $2}' "testenv/suites/$suite.tests" | sort -u | jq -R . | jq -s .)
description=$(mktemp)
trap 'rm -f "$description" "$description.files"' EXIT
jq --argjson ids "$ids" '
  ($ids - (."rust-binaries" | keys)) as $missing
  | if $missing == [] then . else error("not built: \($missing | join(", "))") end
  | ."rust-binaries" |= with_entries(select(.key | IN($ids[])))' "$meta/binaries.json" > "$description"
{
  printf '%s\n' "$meta/cargo.json" "$meta/nextest.toml" "$meta/store"
  jq -r --arg root "$PWD/" '
    (."rust-binaries"[]."binary-path" | ltrimstr($root)),
    (."rust-build-meta"."non-test-binaries"[][] | select(.kind == "bin-exe") | "target/" + .path)' "$description"
} > "$description.files"
chmod a+r "$description"
tar --zstd -cf "$archive" --transform "s|^${description#/}\$|$meta/binaries.json|" -T "$description.files" "$description"
ls -lh "$archive"
