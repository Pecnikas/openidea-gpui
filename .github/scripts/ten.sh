#!/bin/bash
# Measures for check/ten-minutes.
set -euo pipefail
say() { echo "TEN $1: $(($(date +%s) - t)) s"; }
t=$(date +%s)
# The runner's shell turns incremental builds on: 40 GB for all tests.
export CARGO_INCREMENTAL=0
case $1 in
  build)
    # Stops before the disk of a machine that somebody else uses is full.
    (while sleep 5; do [ "$(df -m --output=avail . | tail -1)" -gt 8000 ] || { echo "TEN stopped: disk"; pkill -u "$(id -u)" cargo; }; done) &
    guard=$!; trap 'kill $guard 2>/dev/null || true' EXIT
    # In stages on a machine with many cores and 15 GB: the unit tests of ide-gpui alone take 11.
    quiet() { "$@" 2>&1 | grep -vE '^ +(Compiling|Downloaded|Downloading) ' | grep -oE '^error.{0,200}|signal: [^)]*|Finished.*' | tail -4; }
    if [ "${RUNNER_ENVIRONMENT:-}" = self-hosted ]; then
      quiet cargo test --locked --workspace --no-run --bins --test '*' -j 10 ||
        quiet cargo test --locked --workspace --no-run --bins --test '*' -j 4
      say "build $2, integration tests"
      quiet cargo test --locked --workspace --no-run --lib -j 2 || quiet cargo test --locked --workspace --no-run --lib -j 1
    fi
    quiet cargo nextest run --locked --workspace --no-run
    say "build $2"
    df -h . | tail -1; du -sh --dereference-args target | sed 's/^/TEN target /'
    ;;
  archive)
    rm -f tests.tar.zst
    cargo nextest archive --locked --workspace --archive-file tests.tar.zst 2>&1 | tail -3
    say archive
    ls -l tests.tar.zst | awk '{print "TEN size", $5 / 1048576, "MB"}'
    ;;
  doctests) cargo test --locked --workspace --doc 2>&1 | grep -E 'FAILED|^error' | head || true; say doctests ;;
  change) echo "pub fn changed_for_ten_minutes_$RANDOM() -> u8 { 1 }" >> "crates/$2/src/lib.rs" ;;
  run)
    mkdir -p target/tmp
    printf '\n[profile.ci.junit]\npath = "junit.xml"\n' >> .config/nextest.toml
    status=0
    xvfb-run --auto-servernum cargo nextest run --archive-file tests.tar.zst --extract-to "$PWD" --extract-overwrite \
      --workspace-remap "$PWD" --profile ci --partition "slice:$2" 2>&1 |
      grep -E 'Extract|Summary|FAIL|TMT|FLKY|^error' | tail -60 || status=$?
    say "tests $2"
    exit "$status"
    ;;
esac
