#!/bin/bash
# Usage: .github/scripts/cargo-test-each.sh [--shard <k>/<n>|alone[:<k>/<n>]] [--alone <target>] [--skips <file> | --only <file>] <package>... [-- <test binary args>]
# Runs the tests of each package (the library's unit tests, every integration test, then the doctests) a batch
# of test binaries at a time and deletes them after their run. The workspace has about 200 test
# binaries, of some hundred MB to 1 GB each; all of them at once need more disk than a GitHub-hosted runner
# has. One cargo call builds a batch, so that its binaries link side by side; the free disk space says how many
# make a batch ($TEST_BATCH: a fixed number), the memory how many link at once. Keeps going after a failure and
# exits non-zero if any target failed.
# --skips names tests not to run, one per line: `<package>:<target> <test>` (target `lib` for the
# unit tests, else the test file's name); `#` starts a comment.
# --only runs just those names, for the macOS job that covers the Linux exclusions.
# --targets "<package>:<target>[:<module>] ..." instead of packages runs just those targets of them, or modules.
# The integration tests of ide-host and ide-gpui are a few binaries with a module for each file. Their tests change environment
# variables and what a process has one of, so such a package runs under nextest, which starts a process for each.
# Every package is built beside ide-features, so that all have the same dependencies (crates/ide-features/Cargo.toml).
# --shard k/n runs every n-th test target, starting with the k-th, so n jobs share the targets.
# --alone "<package>:<target> ..." names targets too long to share a shard: `--shard k/n` leaves them out and
# `--shard alone` runs only them. Give every job the same --alone, so that each target is in exactly one of them.
# --shard alone:k/n runs every n-th test of each of them, starting with the k-th, so n jobs share its tests.
set -uo pipefail

# jq.exe on Windows ends its lines with CRLF.
case "${OSTYPE:-}" in
  msys* | cygwin*) jq() { command jq "$@" | tr -d '\r'; } ;;
esac

shard=1 shards=1
part=1 parts=1
if [ "${1:-}" = --shard ]; then
  if [ "${2:-}" = alone ]; then
    shard=alone
  elif [[ "${2:-}" =~ ^alone:([1-9][0-9]*)/([1-9][0-9]*)$ ]] && [ "${BASH_REMATCH[1]}" -le "${BASH_REMATCH[2]}" ]; then
    shard=alone part=${BASH_REMATCH[1]} parts=${BASH_REMATCH[2]}
  elif [[ "${2:-}" =~ ^([1-9][0-9]*)/([1-9][0-9]*)$ ]] && [ "${BASH_REMATCH[1]}" -le "${BASH_REMATCH[2]}" ]; then
    shard=${BASH_REMATCH[1]} shards=${BASH_REMATCH[2]}
  else
    echo "::error::--shard takes <k>/<n> with 1 <= k <= n, alone or alone:<k>/<n>"
    exit 1
  fi
  if [ "$shard" = alone ] && [ "${3:-}" != --alone ]; then
    echo "::error::--shard alone needs --alone <package>:<target>"
    exit 1
  fi
  shift 2
fi
alone= alone_found=
if [ "${1:-}" = --alone ]; then
  alone=${2:?missing target}
  shift 2
fi
target_index=0
# in_shard <package>:<target>: whether the next test target belongs to this shard.
in_shard() {
  [ -z "$targets" ] || [[ " $targets " == *" $1 "* || " $targets " == *" $1:"* ]] || return 1
  if [[ " $alone " == *" $1 "* ]]; then
    alone_found+=" $1"
    [ "$shard" = alone ]
    return
  fi
  [ "$shard" != alone ] || return 1
  target_index=$((target_index + 1))
  [ $(((target_index - 1) % shards + 1)) -eq "$shard" ]
}
skips_file=
only=false
if [ "${1:-}" = --skips ] || [ "${1:-}" = --only ]; then
  [ "$1" = --only ] && only=true
  skips_file=${2:?missing test list}
  [ -r "$skips_file" ] || { echo "::error::cannot read $skips_file"; exit 1; }
  shift 2
fi
pkgs=() targets=
if [ "${1:-}" = --targets ]; then
  targets=${2:?missing targets}
  shift 2
  mapfile -t pkgs < <(tr ' ' '\n' <<< "$targets" | sed 's/:.*//' | sort -u)
fi
while [ $# -gt 0 ] && [ "$1" != -- ]; do pkgs+=("$1"); shift; done
[ "${1:-}" = -- ] && shift
args=("$@")

if $only && [ ${#args[@]} -ne 0 ]; then
  echo "::error::--only takes no additional filters"
  exit 1
fi
if [ ${#pkgs[@]} -eq 0 ]; then
  echo "::error::provide a package to test"
  exit 1
fi
if $only; then
  # A misspelled package or a broken record must not silently leave macOS green.
  if ! awk -v packages="${pkgs[*]}" '
    BEGIN { split(packages, names, " "); for (i in names) wanted[names[i]] = 1 }
    { sub(/#.*/, "") }
    NF {
      split($1, key, ":")
      if (NF != 2 || !(key[1] in wanted) || $1 !~ /^[^:]+:[^:]+$/) {
        print "::error::unexpected test entry on line " NR ": " $0
        exit 1
      }
      count++
    }
    END { if (!count) { print "::error::empty test selection"; exit 1 } }
  ' "$skips_file"; then exit 1; fi
fi
meta=$(cargo metadata --locked --format-version 1 --no-deps) || exit 1
# Whether the package keeps its integration tests in tests/<area>/main.rs.
by_process() { # <package>
  jq -e --arg p "$1" 'any(.packages[] | select(.name == $p) | .targets[];
    .kind == ["test"] and (.src_path | test("[/\\\\]main\\.rs$")))' <<< "$meta" > /dev/null
}

failed=()
for pkg in "${pkgs[@]}"; do
  ! by_process "$pkg" || cargo nextest --version > /dev/null || { echo "::error::$pkg needs cargo-nextest: .github/scripts/install-nextest.sh"; exit 1; }
done
# The tests that skip themselves say so there (crates/ide-core/src/needs.rs).
if [ -z "${OPENIDEA_SKIP_LOG:-}" ]; then
  OPENIDEA_SKIP_LOG=$(jq -r .target_directory <<< "$meta")/test-skips/cargo-test-each.jsonl
  rm -f -- "$OPENIDEA_SKIP_LOG"
fi
export OPENIDEA_SKIP_LOG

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

# A link of a test binary needs about 3 GB of memory (ide-host, ide-gpui), more than compiling most crates does.
cpus=$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo "${NUMBER_OF_PROCESSORS:-2}")
if [ -r /proc/meminfo ]; then
  memory=$(awk '/^MemTotal/ { print int($2 / 1048576 + 0.5) }' /proc/meminfo)
else
  memory=$(($(sysctl -n hw.memsize 2>/dev/null || echo 0) / 1073741824))
fi
link_jobs=$((memory / 3))
[ "$link_jobs" -ge 1 ] || link_jobs=1
[ "$link_jobs" -le "$cpus" ] || link_jobs=$cpus

# How many test binaries may be on the disk at once: 1.5 GB each, 10 GB stay free.
batch_size() {
  local free n=${TEST_BATCH:-}
  if [ -z "$n" ]; then
    # On the project's runner target/ is a link to another place.
    free=$(df -Pk "$([ -d target ] && echo target/ || echo .)" | awk 'NR == 2 { print int($4 / 1048576) }')
    n=$(((free - 10) * 2 / 3))
    [ "$n" -le 24 ] || n=24
  fi
  [ "$n" -ge 1 ] || n=1
  echo "$n"
}

# The executables of the tests the cargo flags select, built.
build() { # <package> <cargo flags...>
  local pkg=$1
  shift
  cargo test --locked -p "$pkg" -p ide-features "$@" --no-run --message-format=json-render-diagnostics |
    # A compiler or its cache may print a line of its own between the JSON; jq would stop there, and cargo with it.
    jq -rR 'fromjson? | select(.reason == "compiler-artifact" and .executable != null and .profile.test) | .executable'
}

delete() { # <executables, one per line>
  local exes
  [ -n "$1" ] || return 0
  mapfile -t exes <<< "$1"
  rm -f -- "${exes[@]}"
}

# As many tests at once as there are CPUs, and at most one for each GB of memory.
test_threads=$cpus
[ "$memory" -eq 0 ] || [ "$test_threads" -le "$memory" ] || test_threads=$memory

# Runs the tests the cargo flags select; what stands after -- goes to the test binaries. Adds to `failed`.
start_tests() { # <package> <cargo flags...> -- <test binary args...>
  local pkg=$1 flags=() names
  shift
  while [ "$1" != -- ]; do flags+=("$1"); shift; done
  shift
  if by_process "$pkg"; then
    cargo nextest run --locked --profile ci --no-tests pass --test-threads "$test_threads" \
      -p "$pkg" -p ide-features "${flags[@]}" -- "$@" 2> >(tee "$errors" >&2) && return
    sleep 1 # for tee, which nothing waits for: a process a test left behind may hold its input open
    # Without the status: `ide-host::vcs svn::commits`.
    mapfile -t names < <("$(dirname "$0")/failed-tests.sh" "$errors" | sed -E 's/^.* ([^ ]+ +[^ ]+)$/\1/' | sort -u)
  else
    cargo test --locked -p "$pkg" -p ide-features --no-fail-fast "${flags[@]}" -- "$@" 2> >(tee "$errors" >&2) && return
    sleep 1
    # Cargo ends with the targets that failed: `-p ide-host --test svn`.
    mapfile -t names < <(grep -oE '`-p [^`]+`' "$errors" | tr -d '`' | sort -u)
  fi
  [ ${#names[@]} -gt 0 ] || names=("$pkg ${flags[*]}")
  failed+=("${names[@]}")
}

# The targets of the next batch: the cargo flags of each.
batch=()
# The first batch of a package also compiles what it depends on, which takes all CPUs; so it has two targets,
# which is enough to compile the library for its unit tests and for the integration tests at the same time.
first_batch=true
run_batch() { # <package>
  local pkg=$1 flags=() jobs=(--jobs "$link_jobs") line out
  [ ${#batch[@]} -gt 0 ] || return 0
  $first_batch && jobs=()
  first_batch=false
  for line in "${batch[@]}"; do flags+=($line); done
  echo "::group::$pkg ${flags[*]}"
  if ! out=$(build "$pkg" "${jobs[@]}" "${flags[@]}"); then
    echo "::endgroup::"
    if [ ${#batch[@]} -eq 1 ]; then
      failed+=("$pkg ${flags[*]} (build)")
    else
      # One that does not build must not hide the others.
      local targets=("${batch[@]}")
      for line in "${targets[@]}"; do
        batch=("$line")
        run_batch "$pkg"
      done
    fi
    batch=()
    return
  fi
  start_tests "$pkg" "${flags[@]}" -- "${args[@]}"
  delete "$out"
  batch=()
  echo "::endgroup::"
}

run() { # <package> <target> <cargo target flags...>
  local pkg=$1 target=$2
  shift 2
  in_shard "$pkg:$target" || return 0
  local skip=() most modules=()
  if [ -n "$targets" ] && [[ " $targets " != *" $pkg:$target "* ]]; then
    mapfile -t modules < <(tr ' ' '\n' <<< "$targets" | sed -n "s/^$pkg:$target://p" | sort -u)
  fi
  if [ -n "$skips_file" ]; then
    local name
    while read -r name; do skip+=("$name"); done < <(
      sed 's/#.*//' "$skips_file" | awk -v k="$pkg:$target" '$1 == k { print $2 }')
    if $only && [ ${#skip[@]} -eq 0 ]; then return; fi
  fi
  if [ ${#skip[@]} -eq 0 ] && [ ${#modules[@]} -eq 0 ] && [ "$parts" -eq 1 ]; then
    batch+=("$*")
    if $first_batch; then
      most=2
      # The compiler takes 8 GB for its unit tests and 5 GB for the library.
      [ "$pkg" != ide-gpui ] || [ "$memory" -ge 24 ] || most=1
    else
      most=$(batch_size)
    fi
    [ ${#batch[@]} -lt "$most" ] || run_batch "$pkg"
    return
  fi
  # Some of its tests are left out: it runs by itself.
  echo "::group::$pkg $*"
  local out
  if ! out=$(build "$pkg" "$@"); then
    failed+=("$pkg $* (build)")
    echo "::endgroup::"
    return
  fi
  local run_args=("${args[@]}")
  if [ ${#skip[@]} -gt 0 ] || [ ${#modules[@]} -gt 0 ] || [ "$parts" -gt 1 ]; then
    $only || [ ${#skip[@]} -eq 0 ] || echo "skipped: ${skip[*]}"
    # A skip names one test, not every test that contains it, but libtest's --exact would also make the
    # caller's filters exact: list the tests the caller's arguments select, then run those not skipped by name.
    local listed keep=() name
    if ! listed=$(cargo test --locked -q -p "$pkg" -p ide-features "$@" -- --list --format terse "${args[@]}" 2>/dev/null); then
      failed+=("$pkg $* (list)")
      echo "::endgroup::"
      return
    fi
    while read -r name; do
      [ -n "$name" ] || continue
      [ ${#modules[@]} -eq 0 ] || printf '%s\n' "${modules[@]}" | grep -qxF -- "${name%%::*}" || continue
      if [ ${#skip[@]} -gt 0 ] && printf '%s\n' "${skip[@]}" | grep -qxF -- "$name"; then
        $only && keep+=("$name")
      elif ! $only; then
        keep+=("$name")
      fi
    done < <(sed -n 's/: test$//p' <<< "$listed")
    if [ "$parts" -gt 1 ]; then
      # Ignored tests take no time; counted, they would make the parts uneven.
      local ignored all=("${keep[@]}") i=0
      ignored=$(cargo test --locked -q -p "$pkg" -p ide-features "$@" -- --list --format terse --ignored "${args[@]}" 2>/dev/null)
      keep=()
      for name in "${all[@]}"; do
        ! grep -qxF -- "$name: test" <<< "$ignored" || continue
        i=$((i + 1))
        [ $(((i - 1) % parts + 1)) -ne "$part" ] || keep+=("$name")
      done
      echo "part $part/$parts: ${keep[*]}"
    fi
    if $only && [ ${#keep[@]} -ne ${#skip[@]} ]; then
      echo "::error::missing or duplicate test in $pkg:$target: expected ${skip[*]}, found ${keep[*]}"
      failed+=("$pkg $* (selection)")
    fi
    if [ ${#keep[@]} -eq 0 ]; then
      echo "no tests left to run"
      delete "$out"
      echo "::endgroup::"
      return
    fi
    mapfile -t run_args < <(test_flags "${args[@]}")
    run_args+=(--exact "${keep[@]}")
  fi
  start_tests "$pkg" "$@" -- "${run_args[@]}"
  delete "$out"
  echo "::endgroup::"
}

errors=$(mktemp)
trap 'rm -f "$errors"' EXIT
for pkg in "${pkgs[@]}"; do
  first_batch=true
  kinds=$(jq -r --arg p "$pkg" '.packages[] | select(.name == $p) | .targets[] | "\(.kind | join(",")) \(.name)"' <<< "$meta")
  [ -n "$kinds" ] || { echo "::error::no package $pkg"; exit 1; }
  if $only; then
    while read -r target; do
      if [ "$target" = lib ]; then run "$pkg" lib --lib
      else run "$pkg" "$target" --test "$target"; fi
    done < <(sed 's/#.*//' "$skips_file" | awk -v p="$pkg" 'index($1, p ":") == 1 {print substr($1, length(p)+2)}' | sort -u)
    continue
  fi
  if grep -Eq '^(lib|rlib|dylib|proc-macro)[ ,]' <<< "$kinds"; then
    run "$pkg" lib --lib
  fi
  while read -r kind name; do
    case "$kind" in
      bin) run "$pkg" "bin:$name" --bin "$name" ;;
      test) run "$pkg" "$name" --test "$name" ;;
    esac
  done <<< "$kinds"
  run_batch "$pkg"
  if grep -Eq '^(lib|rlib)[ ,]' <<< "$kinds" && in_shard "$pkg:doc"; then
    echo "::group::$pkg --doc"
    cargo test --locked -p "$pkg" -p ide-features --doc || failed+=("$pkg --doc")
    echo "::endgroup::"
  fi
done

"$(dirname "$0")/../../scripts/skip-report.sh" "$OPENIDEA_SKIP_LOG" || failed+=("the report of skipped tests")

for target in $alone; do
  [[ "$alone_found " == *" $target "* ]] || failed+=("--alone $target: no such target")
done
if [ ${#failed[@]} -gt 0 ]; then
  printf '::error::failed: %s\n' "${failed[@]}"
  exit 1
fi
echo "all test targets of ${pkgs[*]} passed"
