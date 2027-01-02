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
  # When the planner ended early: a writer whose reader has gone is ended by a signal, and a pipe with it.
  cat > /dev/null
  printf 'run=all\ntargets=\n'
  exit 0
}

# What may run nothing. This list is short on purpose: the longer one of the test selection leaves nothing out before
# a maintainer turns the selection on (docs/en/contribute/testing/selection.mdx).
documentation() { # <path>
  case $1 in
    # The workflows besides ci.yml do not change what it does. Not release.yml: a test of ide-tools reads it.
    .github/workflows/cancel-on-close.yml | .github/workflows/e2e.yml | .github/workflows/platform-tests.yml | \
      .github/workflows/pr-check.yml | .github/workflows/windows.yml | \
      .github/dependabot.yml) return 0 ;;
    docs/* | .agents/* | .claude/* | .codex/* | .impeccable/* | .github/ISSUE_TEMPLATE/* | .github/assets/* | \
      .github/pull_request_template.md | .github/screenshot*.png | scripts/selfhost-runner/README.md) return 0 ;;
  esac
  # Of the Markdown files only those at the top: a crate, a plugin or a fixture may embed or test its own.
  [[ $1 =~ ^[A-Za-z_]+\.md$ ]]
}

# scripts/test-selection/inputs.toml knows which of them a test reads all the same.
changes=$(python3 scripts/test-selection/plan.py --outside) || all "no answer of the test selection"

files=0
while IFS=$'\t' read -r status path answer; do
  [ -n "$path" ] || continue
  files=$((files + 1))
  if documentation "$path"; then
    case $answer in
      -) ;;
      '?') all "$path, which more than single tests read" ;;
      *) for target in $answer; do targets+=("$target"); done ;;
    esac
    continue
  fi
  if [[ $path =~ ^crates/([a-z0-9-]+)/tests/([A-Za-z0-9_]+)\.rs$ ]]; then
    target=${BASH_REMATCH[1]}:${BASH_REMATCH[2]} listed="$target "
  elif [[ $path =~ ^crates/([a-z0-9-]+)/tests/([A-Za-z0-9_]+)/([A-Za-z0-9_]+)\.rs$ ]] &&
    [ -f "crates/${BASH_REMATCH[1]}/tests/${BASH_REMATCH[2]}/main.rs" ]; then
    # A module of the test binary of an area; its main.rs says which modules there are. A deleted one has no tests, but
    # without it the binary may no longer compile.
    target=${BASH_REMATCH[1]}:${BASH_REMATCH[2]} listed="$target "
    if [ "${BASH_REMATCH[3]}" != main ] && [ "$status" != removed ]; then
      listed+=${BASH_REMATCH[3]}:: target+=:${BASH_REMATCH[3]}
    fi
    status=module
  else
    all "$path"
  fi
  # Some of its tests run on macOS only.
  ! grep -qF "$listed" "$skips" || all "$path has tests for the macOS job"
  # A test binary of its own, deleted: nothing to run.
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
