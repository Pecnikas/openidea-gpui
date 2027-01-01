#!/bin/bash
# Usage: scripts/skip-report.sh [<log>...]
# Says which tests of a run passed without testing, and what they needed. They write that themselves
# (crates/ide-core/src/needs.rs): `cargo nextest run` into target/test-skips/, where this takes the newest log, and
# every run into the file that OPENIDEA_SKIP_LOG names. In a GitHub job the report also goes to the job's summary.
set -euo pipefail

# jq.exe on Windows ends its lines with CRLF.
case "${OSTYPE:-}" in
  msys* | cygwin*) jq() { command jq "$@" | tr -d '\r'; } ;;
esac

logs=("$@")
if [ ${#logs[@]} -eq 0 ]; then
  dir=${CARGO_TARGET_DIR:-$(cd "$(dirname "$0")/.." && pwd)/target}/test-skips
  # shellcheck disable=SC2012 # the names are ids of runs
  newest=$(ls -t "$dir"/*.jsonl 2> /dev/null | head -n 1 || true)
  [ -n "$newest" ] || { echo "no log of skipped tests in $dir"; exit 0; }
  logs=("$newest")
fi
# A run in which nothing skipped writes no log.
written=()
for log in "${logs[@]}"; do [ ! -s "$log" ] || written+=("$log"); done
if [ ${#written[@]} -eq 0 ]; then
  echo "No test skipped itself."
  [ -z "${GITHUB_STEP_SUMMARY:-}" ] || printf '### Skipped tests\n\nNo test skipped itself.\n\n' >> "$GITHUB_STEP_SUMMARY"
  exit 0
fi

# A test may skip for several needs, or for the same one in a loop.
report() { # <format of a need's line>, then the needs by their number of tests and the tests below each
  jq -rs --arg format "$1" '
    unique_by([.need, .binary, .test])
    | "\(map([.binary, .test]) | unique | length) tests skipped themselves, so they passed without testing:",
      "",
      (group_by(.need) | sort_by(-length, .[0].need)[]
        | if $format == "markdown" then
            "<details><summary>\(length) need <b>\(.[0].need)</b></summary>\n",
            (.[] | "- `\(.binary)` \(.test): \(.why | gsub("[\n<>]"; " "))"),
            "\n</details>"
          else
            "\(length)\t\(.[0].need)",
            (.[] | "\t  \(.binary) \(.test): \(.why | gsub("\n"; " "))")
          end)' "${written[@]}"
}
report text
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
  { echo "### Skipped tests"; echo; report markdown; echo; } >> "$GITHUB_STEP_SUMMARY"
fi
