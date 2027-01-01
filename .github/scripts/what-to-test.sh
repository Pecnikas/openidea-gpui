#!/bin/bash
# Usage: what-to-test.sh < <changed files>
# Says what the CI of a pull request has to run, from the files it changes, one `<status><TAB><path>` a line (the
# statuses of GitHub's list of changed files; a renamed file is listed with both of its names). Prints outputs:
#   run=nothing   only documentation, which no test and no build reads
#   run=targets   besides documentation only integration test files; `targets` names them, as <package>:<file>
#   run=all       anything else, and everything this script is not sure about
# Only what cannot change another test is left out: a shared module in tests/<folder>/, a fixture or a
# Cargo.toml is `all`.
set -euo pipefail

cd "$(dirname "$0")/../.."
skips=.github/linux-test-skips.txt
targets=()

all() {
  echo "everything: $1" >&2
  # What is still to come: a writer whose reader has gone is ended by a signal, and a pipe with it.
  cat > /dev/null
  printf 'run=all\ntargets=\n'
  exit 0
}

files=0
while IFS=$'\t' read -r status path; do
  [ -n "$path" ] || continue
  files=$((files + 1))
  case $path in
    # The workflows besides ci.yml do not change what it does. Not release.yml: a test of ide-tools reads it.
    .github/workflows/cancel-on-close.yml | .github/workflows/e2e.yml | .github/workflows/platform-tests.yml | \
      .github/workflows/pr-check.yml | .github/workflows/windows.yml | \
      .github/dependabot.yml) continue ;;
    docs/* | .agents/* | .claude/* | .codex/* | .impeccable/* | .github/ISSUE_TEMPLATE/* | .github/assets/* | \
      .github/pull_request_template.md | .github/screenshot*.png | scripts/selfhost-runner/README.md) continue ;;
  esac
  # Of the Markdown files only those at the top: a crate, a plugin or a fixture may embed or test its own.
  [[ ! $path =~ ^[A-Za-z_]+\.md$ ]] || continue
  [[ $path =~ ^crates/([a-z0-9-]+)/tests/([A-Za-z0-9_]+)\.rs$ ]] || all "$path"
  target=${BASH_REMATCH[1]}:${BASH_REMATCH[2]}
  # Some of its tests run on macOS only.
  ! grep -q "^$target " "$skips" || all "$path has tests for the macOS job"
  # Deleted: nothing to run.
  [ "$status" != removed ] || continue
  targets+=("$target")
done

# GitHub lists at most 3000 files.
[ "$files" -gt 0 ] || all "no list of files"
[ "$files" -lt 3000 ] || all "too many files"
[ ${#targets[@]} -le 20 ] || all "${#targets[@]} test files"
if [ ${#targets[@]} -eq 0 ]; then
  printf 'run=nothing\ntargets=\n'
else
  printf 'run=targets\ntargets=%s\n' "$(printf '%s\n' "${targets[@]}" | sort -u | paste -sd' ')"
fi
