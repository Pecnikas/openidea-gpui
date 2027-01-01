#!/bin/bash
# Usage: .github/scripts/install-test-tools.sh [dlv] [lldb] [npm-fixtures] [python] [rust] [zsh]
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

# The debugger of Rust, C and Swift programs: Ubuntu's own, 18, often misses a stop. The IDE takes the newest.
install_lldb() { apt_install lldb-20; }

# For `python3` itself, because the tests start that one. pip compares every file with the hash in the list.
install_python() {
  as_root python3 -m pip install --quiet --break-system-packages --ignore-installed --no-deps --only-binary :all: \
    --require-hashes --root-user-action ignore --disable-pip-version-check -r .github/test-tools/python.txt
}

install_rust() { rustup component add clippy rust-analyzer rust-src; }

install_zsh() { apt_install zsh; }

logs=$(mktemp -d)
trap 'rm -rf "$logs"' EXIT
declare -A running
for tool in "$@"; do
  case $tool in
    dlv) has+=,dlv ;;
    lldb) has+=,lldb-dap ;;
    npm-fixtures) has+=,npm-fixtures ;;
    python) has+=,coverage.py,docutils,ipykernel,matplotlib,memray,pandas,yappi ;;
    rust) has+=,clippy,rust-analyzer ;;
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
