#!/bin/bash
# Usage: .github/scripts/cargo-test-each.sh [--skips <file>] <package>... [-- <test binary args>]
# Runs the tests of each package one test binary at a time (the library's unit tests, every
# integration test, then the doctests) and deletes each binary after its run. ide-host and ide-gpui
# have some 80 test binaries each, of several hundred MB; all of them at once need more disk than a
# GitHub-hosted runner has. Keeps going after a failure and exits non-zero if any target failed.
# --skips names tests not to run, one per line: `<package>:<target> <test>` (target `lib` for the
# unit tests, else the test file's name); `#` starts a comment.
set -uo pipefail

skips_file=
if [ "${1:-}" = --skips ]; then skips_file=$2; shift 2; fi
pkgs=()
while [ $# -gt 0 ] && [ "$1" != -- ]; do pkgs+=("$1"); shift; done
[ "${1:-}" = -- ] && shift
args=("$@")

meta=$(cargo metadata --locked --format-version 1 --no-deps)
failed=()

# The libtest options among the test binary arguments, without the test name filters.
test_flags() {
  while [ $# -gt 0 ]; do
    case "$1" in
      --skip | --test-threads | --format | --color | --logfile | --shuffle-seed | -Z) printf '%s\n' "$1" "${2:-}"; shift ;;
      -*) printf '%s\n' "$1" ;;
    esac
    shift
  done
}

run() { # <package> <target> <cargo target flags...>
  local pkg=$1 target=$2
  shift 2
  echo "::group::$pkg $*"
  local skip=()
  if [ -n "$skips_file" ]; then
    local name
    while read -r name; do skip+=("$name"); done < <(
      sed 's/#.*//' "$skips_file" | awk -v k="$pkg:$target" '$1 == k { print $2 }')
    [ ${#skip[@]} -gt 0 ] && echo "skipped: ${skip[*]}"
  fi
  local out exes
  if ! out=$(cargo test --locked -p "$pkg" "$@" --no-run --message-format=json |
    jq -r 'select(.reason == "compiler-artifact" and .executable != null and .profile.test) | .executable'); then
    failed+=("$pkg $* (build)")
    echo "::endgroup::"
    return
  fi
  local run_args=("${args[@]}")
  if [ ${#skip[@]} -gt 0 ]; then
    # A skip names one test, not every test that contains it, but libtest's --exact would also make the
    # caller's filters exact: list the tests the caller's arguments select, then run those not skipped by name.
    local listed keep=() name
    if ! listed=$(cargo test --locked -q -p "$pkg" "$@" -- --list --format terse "${args[@]}" 2>/dev/null); then
      failed+=("$pkg $* (list)")
      echo "::endgroup::"
      return
    fi
    while read -r name; do
      [ -n "$name" ] && ! printf '%s\n' "${skip[@]}" | grep -qxF -- "$name" && keep+=("$name")
    done < <(sed -n 's/: test$//p' <<< "$listed")
    if [ ${#keep[@]} -eq 0 ]; then
      echo "no tests left to run"
      [ -n "$out" ] && mapfile -t exes <<< "$out" && rm -f -- "${exes[@]}"
      echo "::endgroup::"
      return
    fi
    mapfile -t run_args < <(test_flags "${args[@]}")
    run_args+=(--exact "${keep[@]}")
  fi
  cargo test --locked -p "$pkg" "$@" -- "${run_args[@]}" || failed+=("$pkg $*")
  mapfile -t exes <<< "$out"
  [ -n "$out" ] && rm -f -- "${exes[@]}"
  echo "::endgroup::"
}

for pkg in "${pkgs[@]}"; do
  kinds=$(jq -r --arg p "$pkg" '.packages[] | select(.name == $p) | .targets[] | "\(.kind | join(",")) \(.name)"' <<< "$meta")
  [ -n "$kinds" ] || { echo "::error::no package $pkg"; exit 1; }
  if grep -Eq '^(lib|rlib|dylib|proc-macro)[ ,]' <<< "$kinds"; then
    run "$pkg" lib --lib
  fi
  while read -r kind name; do
    case "$kind" in
      bin) run "$pkg" "bin:$name" --bin "$name" ;;
      test) run "$pkg" "$name" --test "$name" ;;
    esac
  done <<< "$kinds"
  if grep -Eq '^(lib|rlib)[ ,]' <<< "$kinds"; then
    echo "::group::$pkg --doc"
    cargo test --locked -p "$pkg" --doc || failed+=("$pkg --doc")
    echo "::endgroup::"
  fi
done

if [ ${#failed[@]} -gt 0 ]; then
  printf '::error::failed: %s\n' "${failed[@]}"
  exit 1
fi
echo "all test targets of ${pkgs[*]} passed"
