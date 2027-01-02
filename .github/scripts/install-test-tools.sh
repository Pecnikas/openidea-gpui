#!/bin/bash
# Usage: .github/scripts/install-test-tools.sh [dlv] [docutils] [lldb] [llvm-cov] [npm-fixtures] [npm-programs] [perf]
#        [python] [rust] [swiftlint] [zsh]
# Installs what tests otherwise skip for, side by side, and says how long each took. Versions: tool-versions.env and
# test-tools. In a GitHub job it also promises the tools to the tests (OPENIDEA_TEST_HAS,
# crates/ide-core/src/needs.rs), with what the Linux images bring: a test that misses one of them fails.
set -uo pipefail
cd "$(dirname "$0")/../.." || exit 1
set -a
. .github/tool-versions.env
set +a

# On GitHub's Linux image, or installed by setup-rust or selfhosted/setup.sh.
has=svn,svnadmin,svnserve,sqlite3,jdk,mvn,gradle,go,node,npm,python3,git,git-lfs,curl,bash,make,cc,openssl
has+=,ssh-agent,ssh-add,not-root
bin=${RUNNER_TEMP:-$PWD/target}/test-tools/bin
mkdir -p "$bin"

as_root() { if [ "$(id -u)" = 0 ]; then "$@"; else sudo "$@"; fi; }
# One apt-get at a time: the next waits for the lock.
apt_install() { as_root apt-get install -y -qq --no-install-recommends -o DPkg::Lock::Timeout=300 "$@"; }

# For the debugger tests in Go. Go checks the source against sum.golang.org.
install_dlv() { GOBIN=$bin go install "github.com/go-delve/delve/cmd/dlv@$DELVE"; }

# Jest, Vitest, Mocha and Jasmine, which the tests run on copies of the fixtures. A fixture has no lock file: the tests
# copy its files. To make one again, run `npm install --package-lock-only` in a copy of the fixture.
install_npm_fixtures() {
  local lock dir pid pids=() status=0
  for lock in .github/test-tools/npm/*.json; do
    dir=fixtures/$(basename "$lock" .json)
    (
      trap 'rm -f "$dir/package-lock.json"' EXIT
      cp "$lock" "$dir/package-lock.json" && npm ci --prefix "$dir" --ignore-scripts --no-audit --no-fund
    ) &
    pids+=($!)
  done
  for pid in "${pids[@]}"; do wait "$pid" || status=1; done
  return "$status"
}

# Programs that npm has, each with its hash in the lock file. To raise one, change package.json and run
# `npm install --package-lock-only` beside it.
install_npm_programs() {
  local dir=$bin/../npm program
  mkdir -p "$dir" && cp .github/test-tools/programs/*.json "$dir" &&
    npm ci --prefix "$dir" --ignore-scripts --no-audit --no-fund || return
  for program in deno prettier; do ln -sf "$dir/node_modules/.bin/$program" "$bin/$program" || return; done
  # Where a test of ide-sdk looks for TypeScript.
  [ -e node_modules ] || ln -s "$dir/node_modules" node_modules
}

# unpack <url> <SHA-256> <file in the archive> <program>
unpack() {
  local work
  work=$(mktemp -d) || return
  curl -fsSL --retry 5 -o "$work/archive" "$1" && echo "$2  $work/archive" | sha256sum -c --quiet &&
    case $1 in *.zip) unzip -q "$work/archive" "$3" -d "$work" ;; *) tar -xzf "$work/archive" -C "$work" "$3" ;; esac &&
    install -m 755 "$work/$3" "$bin/$4"
  local status=$?
  rm -rf "$work"
  return "$status"
}

# The one without SourceKit, which needs no Swift toolchain.
install_swiftlint() {
  unpack "https://github.com/realm/SwiftLint/releases/download/$SWIFTLINT/swiftlint_linux_amd64.zip" \
    "$SWIFTLINT_SHA256" swiftlint-static swiftlint
}

install_llvm_cov() {
  unpack "https://github.com/taiki-e/cargo-llvm-cov/releases/download/v$CARGO_LLVM_COV/cargo-llvm-cov-x86_64-unknown-linux-gnu.tar.gz" \
    "$CARGO_LLVM_COV_SHA256" cargo-llvm-cov cargo-llvm-cov && rustup component add llvm-tools-preview
}

# That of Ubuntu's own kernel, 6.8: the 7.0 for the kernel of the runner leaves the callers out of a stack that it reads
# by the debug information (it has libdw in place of libunwind). The kernel lets a user record only their own programs
# after the last line.
install_perf() {
  local perf
  apt_install linux-tools-generic && perf=$(compgen -G '/usr/lib/linux-tools-6.8*/perf' | sort -V | tail -1) &&
    ln -sf "$perf" "$bin/perf" && as_root sysctl -w kernel.perf_event_paranoid=1
}

# The debugger of Rust, C and Swift programs: Ubuntu's own, 18, often misses a stop. The IDE takes the newest.
install_lldb() { apt_install lldb-20; }

# For `python3` itself, because the tests start that one. pip compares every file with the hash in the list.
install_python() {
  as_root python3 -m pip install --quiet --break-system-packages --ignore-installed --no-deps --only-binary :all: \
    --require-hashes --root-user-action ignore --disable-pip-version-check -r .github/test-tools/python.txt
}

# Of the packages above only this one, for the tests of ide-host, which also run without the others.
install_docutils() {
  local list
  list=$(mktemp) || return
  awk '/^[^ #]/ { wanted = /^docutils==/ } wanted' .github/test-tools/python.txt > "$list"
  [ -s "$list" ] && as_root python3 -m pip install --quiet --break-system-packages --no-deps --only-binary :all: \
    --require-hashes --root-user-action ignore --disable-pip-version-check -r "$list"
}

install_rust() { rustup component add clippy rust-analyzer rust-src; }

install_zsh() { apt_install zsh; }

logs=$(mktemp -d)
trap 'rm -rf "$logs"' EXIT
declare -A running
for tool in "$@"; do
  case $tool in
    dlv) has+=,dlv ;;
    docutils) has+=,docutils ;;
    lldb) has+=,lldb-dap ;;
    llvm-cov) has+=,cargo-llvm-cov ;;
    npm-fixtures) has+=,npm-fixtures ;;
    npm-programs) has+=,deno,prettier,typescript ;;
    perf) has+=,perf ;;
    python) has+=,coverage.py,docutils,ipykernel,matplotlib,memray,pandas,yappi ;;
    rust) has+=,clippy,rust-analyzer ;;
    swiftlint) has+=,swiftlint ;;
    zsh) has+=,zsh ;;
    *) echo "::error::no such tool: $tool"; exit 1 ;;
  esac
  (
    start=$SECONDS
    "install_${tool//-/_}" > "$logs/$tool" 2>&1
    status=$?
    echo "$tool: $((SECONDS - start)) s" > "$logs/$tool.time"
    exit "$status"
  ) &
  running[$tool]=$!
done

failed=()
for tool in "$@"; do
  wait "${running[$tool]}" || failed+=("$tool")
  echo "::group::$(cat "$logs/$tool.time")"
  cat "$logs/$tool"
  echo "::endgroup::"
done
if [ ${#failed[@]} -gt 0 ]; then
  echo "::error::not installed: ${failed[*]}"
  exit 1
fi

if [ -n "${GITHUB_ENV:-}" ]; then
  echo "$bin" >> "$GITHUB_PATH"
  {
    echo "OPENIDEA_TEST_HAS=${OPENIDEA_TEST_HAS:+$OPENIDEA_TEST_HAS,}$has"
    # The interpreter of the kernel test of ide-notebook.
    [[ " $* " != *" python "* ]] || echo "OPENIDEA_TEST_PYTHON=$(command -v python3)"
  } >> "$GITHUB_ENV"
else
  echo "programs: $bin"
  echo "OPENIDEA_TEST_HAS=$has"
fi
