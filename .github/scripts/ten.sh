#!/bin/bash
# Measures for check/ten-minutes.
set -euo pipefail
say() { echo "TEN $1: $(($(date +%s) - t)) s"; }
t=$(date +%s)
case $1 in
  build)
    cargo nextest run --locked --workspace --no-run 2>&1 | grep -vE '^ +(Compiling|Downloaded|Downloading) ' | tail -4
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
