#!/bin/bash
# Usage: what-to-test.sh < <changed files>
# Says what the CI of a pull request has to run, from the files it changes, one `<status><TAB><path>` a line (the
# statuses of GitHub's list of changed files; a renamed file is listed with both of its names). Prints outputs:
#   run=nothing   only files that no test and no build reads, such as documentation
#   run=targets   besides those only integration test files, and files that single tests read; `targets` names the
#                 tests, as <package>:<file>, or <package>:<area>:<module> for a file of tests/<area>/
#   run=all       anything else, and everything this script is not sure about
# Only what cannot change another test is left out: a shared module in tests/<folder>/, a fixture or a
# Cargo.toml is `all`.
set -euo pipefail

cd "$(dirname "$0")/../.."
skips=.github/linux-test-skips.txt
targets=()

all() {
  echo "everything: $1" >&2
  printf 'run=all\ntargets=\n'
  exit 0
}

# scripts/test-selection/inputs.toml knows which files outside the crates a test reads.
changes=$(python3 scripts/test-selection/plan.py --outside) || all "no answer of the test selection"

files=0
while IFS=$'\t' read -r status path answer; do
  [ -n "$path" ] || continue
  files=$((files + 1))
  case $answer in
    # Of a crate, or more than single tests: what follows decides.
    '?') ;;
    # Documentation, and what only people or other workflows read.
    -) continue ;;
    *)
      for target in $answer; do targets+=("$target"); done
      continue
      ;;
  esac
  if [[ $path =~ ^crates/([a-z0-9-]+)/tests/([A-Za-z0-9_]+)\.rs$ ]]; then
    target=${BASH_REMATCH[1]}:${BASH_REMATCH[2]} listed="$target "
  elif [[ $path =~ ^crates/([a-z0-9-]+)/tests/([A-Za-z0-9_]+)/([A-Za-z0-9_]+)\.rs$ ]] &&
    [ -f "crates/${BASH_REMATCH[1]}/tests/${BASH_REMATCH[2]}/main.rs" ]; then
    # A module of the test binary of an area; its main.rs says which modules there are.
    target=${BASH_REMATCH[1]}:${BASH_REMATCH[2]} listed="$target "
    [ "${BASH_REMATCH[3]}" = main ] || { listed+=${BASH_REMATCH[3]}:: && target+=:${BASH_REMATCH[3]}; }
  else
    all "$path"
  fi
  # Some of its tests run on macOS only.
  ! grep -qF "$listed" "$skips" || all "$path has tests for the macOS job"
  # Deleted: nothing to run.
  [ "$status" != removed ] || continue
  targets+=("$target")
done <<< "$changes"

# GitHub lists at most 3000 files.
[ "$files" -gt 0 ] || all "no list of files"
[ "$files" -lt 3000 ] || all "too many files"
[ ${#targets[@]} -le 20 ] || all "${#targets[@]} test files"
if [ ${#targets[@]} -eq 0 ]; then
  printf 'run=nothing\ntargets=\n'
else
  printf 'run=targets\ntargets=%s\n' "$(printf '%s\n' "${targets[@]}" | sort -u | paste -sd' ')"
fi
