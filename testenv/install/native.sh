#!/bin/bash
# Go, Rust, Swift and C/C++ toolchains (x86_64), the debug adapters, and the programs they debug.
# Everything a test downloads at run time has a copy here (suites/native.env points at it): no network is needed.
. /opt/testenv/lib.sh

RUST=${RUST:-1.100.0} # mise.toml
RUST_DATE=${RUST_DATE:-2026-11-12} # the release day of RUST
RUSTUP=${RUSTUP:-1.29.0}
CARGO_NEXTEST=${CARGO_NEXTEST:-0.9.155}
CARGO_LLVM_COV=${CARGO_LLVM_COV:-0.9.4}
GO=${GO:-1.27.5}
DELVE=${DELVE:-v1.28.0}
GOLANGCI_LINT=${GOLANGCI_LINT:-2.16.0}
MESON=${MESON:-1.13.1}
LLVM=${LLVM:-20} # Ubuntu's package; the remote debug test asks for lldb-server or lldb-server-20
NODE=${NODE:-26.15.1}
TSX=${TSX:-4.23.18}
DENO=${DENO:-2.9.10}
DEBUGPY=${DEBUGPY:-1.8.23}
JS_DEBUG=${JS_DEBUG:-1.151.0}
CODELLDB=${CODELLDB:-1.12.3}
NETCOREDBG=${NETCOREDBG:-3.2.0-1092}

target=x86_64-unknown-linux-gnu
umask 022
work=$(mktemp -d)
export TMPDIR=$work
cd "$work"

# C and C++; what Swift's toolchain links; the .NET runtime of the program netcoredbg attaches to.
apt_install cmake ninja-build valgrind libc6-dbg gdb gdbserver libgtest-dev catch2 \
  "clangd-$LLVM" "lldb-$LLVM" \
  libedit2 libncurses6 libxml2 libsqlite3-0 binutils-gold \
  dotnet-runtime-8.0
for tool in clangd lldb lldb-dap lldb-server; do ln -sf "/usr/lib/llvm-$LLVM/bin/$tool" "/usr/local/bin/$tool"; done

# Ubuntu's Meson leaves the project out of the names of its tests.
fetch "$(curl -fsSL --retry 5 "https://pypi.org/pypi/meson/$MESON/json" | jq -r '.urls[] | select(.filename | endswith(".whl")).url')" meson.whl
unzip -qo meson.whl 'mesonbuild/*' -d /usr/local/lib/python3.12/dist-packages
printf '#!/usr/bin/python3\nfrom mesonbuild.mesonmain import main\nraise SystemExit(main())\n' > /usr/local/bin/meson
chmod +x /usr/local/bin/meson

# --- Go, from the module proxy (the files of go.dev/dl as a module: go.mod is _go.mod, no mode bits).
fetch "https://proxy.golang.org/golang.org/toolchain/@v/v0.0.1-go$GO.linux-amd64.zip" go.zip
unzip -q go.zip && rm go.zip
rm -rf /usr/local/go
mv "golang.org/toolchain@v0.0.1-go$GO.linux-amd64" /usr/local/go
find /usr/local/go -name _go.mod -execdir mv {} go.mod \;
chmod +x /usr/local/go/bin/* /usr/local/go/pkg/tool/*/*
rm -rf /usr/local/go/{test,api,doc}
export PATH=/usr/local/go/bin:$PATH GOTOOLCHAIN=local GOFLAGS=-modcacherw GOPATH=$work/gopath GOCACHE=$work/gocache
# gopls in a folder of its own: the test that installs it leaves the folder out of PATH.
GOBIN=/opt/gopls/bin go install "golang.org/x/tools/gopls@$GOPLS"
tools=/opt/dap-tools
GOBIN=$tools/delve/bin go install "github.com/go-delve/delve/cmd/dlv@$DELVE"
# A GOPROXY with gopls, for the test that installs it, and the outdated golang.org/x/text of gomod_e2e.
rm -rf "$GOPATH"
GOBIN=$work go install "golang.org/x/tools/gopls@$GOPLS"
go mod download golang.org/x/text@v0.3.0
rm -rf /opt/goproxy && cp -r "$GOPATH/pkg/mod/cache/download" /opt/goproxy
rm -rf /opt/goproxy/sumdb
echo "$GOPLS" > /opt/goproxy/golang.org/x/tools/gopls/@v/list # what @latest finds
rm -rf "$GOPATH" "$GOCACHE"
fetch "https://github.com/golangci/golangci-lint/releases/download/v$GOLANGCI_LINT/golangci-lint-$GOLANGCI_LINT-linux-amd64.tar.gz" lint.tgz
tar xzf lint.tgz --strip-components=1 -C /usr/local/bin "golangci-lint-$GOLANGCI_LINT-linux-amd64/golangci-lint"

# --- Rust
export RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo
fetch "https://static.rust-lang.org/rustup/archive/$RUSTUP/$target/rustup-init" rustup-init
chmod +x rustup-init
./rustup-init -y --quiet --no-modify-path --profile minimal --default-toolchain "$RUST" \
  -c rustfmt -c rust-analyzer -c rust-src -c llvm-tools-preview
export PATH=/opt/cargo/bin:$PATH
# The same release without rust-analyzer and llvm-tools, for the tests of a toolchain that lacks them.
rustup toolchain install "stable-$RUST_DATE" --profile minimal --no-self-update
hardlink -q --ignore-time /opt/rustup/toolchains
# What `rustup component add llvm-tools-preview` downloads (RUSTUP_DIST_SERVER).
mkdir -p "/opt/rust-dist/dist/$RUST_DATE"
fetch "https://static.rust-lang.org/dist/$RUST_DATE/llvm-tools-$RUST-$target.tar.xz" \
  "/opt/rust-dist/dist/$RUST_DATE/llvm-tools-$RUST-$target.tar.xz"
fetch "https://github.com/nextest-rs/nextest/releases/download/cargo-nextest-$CARGO_NEXTEST/cargo-nextest-$CARGO_NEXTEST-$target.tar.gz" nextest.tgz
tar xzf nextest.tgz -C /opt/cargo/bin
fetch "https://github.com/taiki-e/cargo-llvm-cov/releases/download/v$CARGO_LLVM_COV/cargo-llvm-cov-$target.tar.gz" llvm-cov.tgz
tar xzf llvm-cov.tgz -C /opt/cargo/bin
# criterion, for the benchmark that runs with CARGO_NET_OFFLINE.
mkdir -p crates/src && touch crates/src/lib.rs
printf '[package]\nname = "crates"\nedition = "2021"\n[dependencies]\ncriterion = { version = "0.5", default-features = false }\n' > crates/Cargo.toml
(cd crates && cargo fetch --quiet --target "$target")

# --- Swift, without its debugger, static libraries and bare metal targets. sourcekit-lsp opens no package when the
# toolchain lacks clangd.
mkdir -p /opt/swift
fetch "https://download.swift.org/swift-$SWIFT-release/ubuntu2404/swift-$SWIFT-RELEASE/swift-$SWIFT-RELEASE-ubuntu24.04.tar.gz" swift.tgz
tar xzf swift.tgz -C /opt/swift --strip-components=1 \
  --exclude='*/usr/lib/swift_static' --exclude='*/usr/lib/swift/embedded' --exclude='*/usr/lib/swift/FrameworkABIBaseline' \
  --exclude='*/usr/share/doc' --exclude='*/usr/share/man' --exclude='*/usr/share/docc' \
  --exclude='*/usr/bin/*lldb*' --exclude='*/usr/lib/liblldb*' --exclude='*/usr/lib/python3*' \
  --exclude='*/usr/bin/docc' --exclude='*/usr/bin/wasmkit' \
  --exclude='*/usr/bin/swift-build-sdk-interfaces' --exclude='*/usr/bin/llvm-objdump' --exclude='*/usr/lib/libLTO*' \
  --exclude='*/usr/lib/libclang.so*'
rm swift.tgz
find /opt/swift/usr -type f -size +1M \( -path '*/bin/*' -o -name '*.so' \) -exec strip {} +

# --- JavaScript runtimes, for the programs js-debug runs.
mkdir -p /opt/node
fetch "https://nodejs.org/dist/v$NODE/node-v$NODE-linux-x64.tar.xz" node.txz
tar xJf node.txz -C /opt/node --strip-components=1 --exclude='*/include' --exclude='*/share' --exclude='*.md'
for tool in node npm npx; do ln -sf "/opt/node/bin/$tool" "/usr/local/bin/$tool"; done
fetch "https://github.com/denoland/deno/releases/download/v$DENO/deno-$target.zip" deno.zip
unzip -qo deno.zip -d /usr/local/bin

# --- Debug adapters, laid out as the app installs them. They stay off PATH: other tests expect them missing.
fetch "https://github.com/vadimcn/codelldb/releases/download/v$CODELLDB/codelldb-linux-x64.vsix" codelldb.zip
mkdir -p $tools/codelldb/bin
unzip -qo codelldb.zip 'extension/*' -d $tools/codelldb
ln -sf ../extension/adapter/codelldb $tools/codelldb/bin/codelldb
fetch "https://github.com/microsoft/vscode-js-debug/releases/download/v$JS_DEBUG/js-debug-dap-v$JS_DEBUG.tar.gz" js-debug.tgz
tar xzf js-debug.tgz -C $tools
mkdir -p $tools/js-debug/bin
printf '#!/bin/sh\nexec node %s/js-debug/src/dapDebugServer.js "$@"\n' $tools > $tools/js-debug/bin/js-debug-adapter
chmod +x $tools/js-debug/bin/js-debug-adapter
fetch "https://github.com/Samsung/netcoredbg/releases/download/$NETCOREDBG/netcoredbg-linux-amd64.tar.gz" netcoredbg.tgz
mkdir -p $tools/netcoredbg/bin
tar xzf netcoredbg.tgz -C $tools/netcoredbg
ln -sf ../netcoredbg/netcoredbg $tools/netcoredbg/bin/netcoredbg
# debugpy is a module of python3: one of the programs is attached to through `python3 -m debugpy --listen`.
wheel=$(curl -fsSL --retry 5 "https://pypi.org/pypi/debugpy/$DEBUGPY/json" |
  jq -r '[.urls[] | select(.filename | test("cp312-.*manylinux.*x86_64"))][0].url')
fetch "$wheel" debugpy.whl
unzip -qo debugpy.whl -d /usr/local/lib/python3.12/dist-packages

# --- The programs of the ide-dap tests (OPENIDEA_DAP_FIXTURES). The tests stop at fixed lines: see LOOP_LINE,
# PARSE_BODY and the `line`s of crates/ide-dap/tests/{real_adapters,script_debuggers}.rs before moving one.
f=/opt/dap-fixtures
rm -rf $f && mkdir -p $f/{py,node,ts,tsx,tsmap,npm,deno,go,goserver,rust/src,c,dotnet}
cat > $f/py/app.py <<'EOF'
# The sum of some numbers.
def parse(s):
    n = int(s)
    return n

def run(items):
    total = 0
    for s in items:
        total += parse(s)
    return total

print("total", run(["1", "2", "3", "1", "2", "3"]))
EOF
cat > $f/py/server.py <<'EOF'
import time


def tick(n):
    return n + 1


n = 0
while True:
    n = tick(n)
    time.sleep(0.1)
EOF
cat > $f/node/app.js <<'EOF'
// The sum of some numbers.
function parse(s) {
  const n = Number(s);
  return n;
}
function run(items) {
  let total = 0;
  for (const s of items) {
    total += parse(s);
  }
  return total;
}
console.log("total", run(["1", "2", "3", "1", "2", "3"]));
EOF
cat > $f/node/server.js <<'EOF'
let n = 0;
function tick(n) {
  return n + 1;
}
setInterval(() => { n = tick(n); }, 100);
EOF
sed -e 's/parse(s)/parse(s: string): number/;t' -e 's/run(items)/run(items: string[]): number/' $f/node/app.js > $f/ts/app.ts
sed -i 's/total += parse(s: string): number/total += parse(s)/' $f/ts/app.ts
cp $f/ts/app.ts $f/tsx && cp $f/ts/app.ts $f/tsmap && cp $f/ts/app.ts $f/deno && cp $f/node/app.js $f/npm
echo '{ "name": "app", "private": true, "scripts": { "start": "node app.js" } }' > $f/npm/package.json
export npm_config_cache=$work/npm npm_config_update_notifier=false npm_config_fund=false npm_config_audit=false
(cd $f/tsx && echo '{ "name": "app", "private": true }' > package.json && npm install --silent "tsx@$TSX")
npm install --silent --prefix "$work/tsc" "typescript@$TYPESCRIPT"
(cd $f/tsmap && "$work/tsc/node_modules/.bin/tsc" --ignoreConfig --sourceMap --outDir out app.ts)

cat > $f/go/main.go <<'EOF'
package main

import (
	"fmt"
	"strconv"
)

func parse(s string) int {
	n, _ := strconv.Atoi(s)
	return n
}

func run(items []string) int {
	total := 0
	for _, s := range items {
		total += parse(s)
	}
	return total
}

func main() { fmt.Println("total", run([]string{"1", "2", "3", "1", "2", "3"})) }
EOF
cat > $f/goserver/main.go <<'EOF'
package main

import "time"

func tick(n int) int {
	return n + 1
}

func main() {
	for n := 0; ; time.Sleep(100 * time.Millisecond) {
		n = tick(n)
	}
}
EOF
printf 'module demo\n\ngo 1.21\n' | tee $f/go/go.mod > $f/goserver/go.mod
(cd $f/go && go build -gcflags='all=-N -l' -o demo .)
(cd $f/goserver && go build -gcflags='all=-N -l' -o server .)

cat > $f/rust/src/main.rs <<'EOF'
// The sum of some numbers.
fn parse(s: &str) -> i32 {
    let n = s.bytes().fold(0, |n, b| n * 10 + i32::from(b - b'0'));
    n
}
fn run(items: &[&str]) -> i32 {
    let mut total = 0;
    for s in items {
        total += parse(s);
    }
    total
}
fn main() {
    println!("total {}", run(&["1", "2", "3", "1", "2", "3"]));
}
EOF
printf '[package]\nname = "demo"\nedition = "2021"\n' > $f/rust/Cargo.toml
(cd $f/rust && cargo build --quiet && rm -rf target/debug/{incremental,build,.fingerprint})

cat > $f/c/main.c <<'EOF'
#include <stdio.h>
#include <stdlib.h>

int parse(const char *s) {
    int n = atoi(s);
    return n;
}

int run(const char **items, int count) {
    char msg[] = "hello memory view";
    int total = 0;
    int i;
    for (i = 0; i < count; i++) {
        total += parse(items[i]);
    }
    return total + (msg[0] == 0);
}

int main(void) {
    const char *items[] = {"1", "2", "3", "1", "2", "3"};
    printf("total %d\n", run(items, 6));
    return 0;
}
EOF
cat > $f/c/server.c <<'EOF'
#include <unistd.h>
static volatile int ticks;
int tick(int n) {
    return n + 1;
}
int main(void) {
    for (;;) {
        ticks = tick(ticks);
        usleep(100000);
    }
}
EOF
cc -g -O0 -o $f/c/main $f/c/main.c
cc -g -O0 -o $f/c/server $f/c/server.c

cat > $f/dotnet/Program.cs <<'EOF'
static int Tick(int n) {
    return n + 1;
}
int ticks = 0;
while (true) {
    ticks = Tick(ticks);
    Thread.Sleep(100);
}
EOF
cat > $f/dotnet/Server.csproj <<'EOF'
<Project Sdk="Microsoft.NET.Sdk">
  <PropertyGroup>
    <OutputType>Exe</OutputType>
    <TargetFramework>net8.0</TargetFramework>
    <ImplicitUsings>enable</ImplicitUsings>
    <InvariantGlobalization>true</InvariantGlobalization>
    <OutDir>bin</OutDir>
  </PropertyGroup>
</Project>
EOF
apt_install dotnet-sdk-8.0
(cd $f/dotnet && HOME=$work DOTNET_CLI_TELEMETRY_OPTOUT=1 DOTNET_NOLOGO=1 dotnet build -v quiet && rm -rf obj)
apt-get purge -y -qq --auto-remove dotnet-sdk-8.0

# --- The Go project gopls_install.rs copies. The path is the one its author's Mac had; the code is a stand-in
# with what the test reads: `Sum` on the thirteenth line of money.go.
shop=/private/tmp/gpui-check/projects.orig/goshop/shop
mkdir -p $shop/pkg/money
printf 'module example.com/shop\n\ngo 1.21\n' > $shop/go.mod
cat > $shop/pkg/money/money.go <<'EOF'
// Package money adds up prices.
package money

// Amount is a price in cents.
type Amount int64

// Times returns the price of n items.
func (a Amount) Times(n int64) Amount {
	return a * Amount(n)
}

// Sum adds up amounts.
func Sum(amounts ...Amount) Amount {
	var total Amount
	for _, a := range amounts {
		total += a
	}
	return total
}
EOF

# Shared caches, writable by whichever user runs the tests; the standard library is compiled once, here.
export GOCACHE=/opt/gocache GOPATH=$work/gopath2
mkdir -p std && printf 'package main\n\nimport (\n\t_ "encoding/json"\n\t_ "net/http"\n\t_ "testing"\n)\n\nfunc main() {}\n' > std/main.go
go build -o /dev/null std/main.go
go vet std/main.go
chmod -R a+rwX /opt/gocache /opt/cargo /opt/rustup
cd / && rm -rf "$work" /root/.{cache,config,dotnet,npm}
