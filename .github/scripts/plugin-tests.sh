#!/bin/bash
# Usage: .github/scripts/plugin-tests.sh [<cargo test arguments>]
# Runs the tests of the plugin SDK and of the repository's plugins. Each is a workspace of its own, which
# `cargo test --workspace` in the root leaves out; on this machine they run against the SDK's mock host.
# All share one target folder. Goes on after a failure and names every workspace that failed.
set -uo pipefail
cd "$(dirname "$0")/../.." || exit 1

export CARGO_TARGET_DIR=${CARGO_TARGET_DIR:-$PWD/target}/plugins
workspaces=0
failed=()
while IFS= read -r manifest; do
  workspaces=$((workspaces + 1))
  echo "::group::$(dirname "$manifest")"
  # Not the list that the loop reads.
  cargo test --locked --manifest-path "$manifest" "$@" < /dev/null || failed+=("$(dirname "$manifest")")
  echo "::endgroup::"
done < <(git ls-files --cached --others --exclude-standard -- 'sdk/*Cargo.toml' 'plugins/*Cargo.toml')

if [ "$workspaces" -eq 0 ]; then
  echo "::error::no Cargo.toml in sdk/ or plugins/"
  exit 1
fi
if [ ${#failed[@]} -gt 0 ]; then
  printf '::error::failed: %s\n' "${failed[@]}"
  exit 1
fi
echo "the tests of $workspaces workspaces passed"
