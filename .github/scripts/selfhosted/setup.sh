#!/bin/bash
# Prepares a job on the project's own runner (scripts/selfhost-runner/README.md): installs what the tests
# use and the container does not have, makes the user the tests run as, and hands it the checkout.
# Everything stays installed, so a later run only checks that it is there.
# Versions follow the ubuntu-24.04 image of GitHub's runners; Rust comes from mise.toml.
set -euo pipefail

[ "${RUNNER_ENVIRONMENT:-}" = self-hosted ] || { echo "::error::$0 is for self-hosted runners"; exit 1; }
here=$(cd "$(dirname "$0")" && pwd)
# The runner may run as an ordinary user with sudo.
[ "$(id -u)" = 0 ] || exec sudo -E env "PATH=$PATH" "$here/setup.sh"
. "$here/env.sh"
export DEBIAN_FRONTEND=noninteractive

NODE=22.23.5 NODE_SHA256=cdeb8670a0c81f51b4dc4ac61919f9b1ad917b304bf8221eb939570663d240f8
GO=1.26.11 GO_SHA256=9849f4e04ee35303714e34fbc3ac8ab44ea3e448a95aa182f91e3b9b79c710ec
MAVEN=3.10.2 MAVEN_SHA256=8ba13121794243e604dbca50439f6ae649ce602675a167129556fd502947b249
GRADLE=9.9.3 GRADLE_SHA256=4f2135b741f272acc88c168a52202a0a63fceee0cd61ee753da79694cd2b1e4b
SWIFT=6.4.3 SWIFT_SHA256=9456e95bcbf73849dde44c90e94c6e4f747f72b35f70891eb7ea8562a2aea202
RUSTUP=1.29.3 RUSTUP_SHA256=b1c8cb14e30889e7e2999e6b69e62d9e9b9ffc0f4df8180564d306d9680e6c55

# What a stopped job may have left: the test user runs nothing between jobs.
"$here/cleanup.sh"
install -d -m 755 "$CI_ROOT" "$CI_TOOLS"

packages=(
  # What setup-rust installs on GitHub's image.
  libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libvulkan-dev
  libx11-xcb-dev libxcb1-dev libfontconfig-dev libfreetype-dev subversion
  # What that image already has.
  build-essential pkg-config clang lldb cmake ninja-build libssl-dev libsqlite3-dev sqlite3
  xvfb xauth mesa-vulkan-drivers fonts-noto-color-emoji git git-lfs openssh-client openssh-server
  python3 python3-venv python3-pip ruby ruby-dev php-cli file jq zstd unzip zip xz-utils rsync
  curl ca-certificates gnupg procps iproute2 net-tools netcat-openbsd
  # Swift's toolchain links against these.
  libcurl4-openssl-dev libedit2 libncurses-dev libxml2-dev libz3-dev
  temurin-8-jdk temurin-11-jdk temurin-17-jdk temurin-21-jdk temurin-25-jdk
)
missing=()
for p in "${packages[@]}"; do
  [ "$(dpkg-query -W -f='${Status}' "$p" 2>/dev/null)" = "install ok installed" ] || missing+=("$p")
done
if [ ${#missing[@]} -gt 0 ]; then
  echo "::group::Install packages: ${missing[*]}"
  if [ ! -s /etc/apt/keyrings/adoptium.gpg ]; then
    install -d /etc/apt/keyrings
    key=$CI_ROOT/adoptium.gpg
    curl -fsSL --retry 5 https://packages.adoptium.net/artifactory/api/gpg/key/public | gpg --batch --yes --dearmor -o "$key"
    gpg --show-keys --with-colons "$key" | grep '^fpr:::::::::3B04D753C9050D9A5D343F39843C48A565F8F04B:' > /dev/null ||
      { echo "::error::unexpected key of the Adoptium repository"; exit 1; }
    install -m 644 "$key" /etc/apt/keyrings/adoptium.gpg
    echo "deb [signed-by=/etc/apt/keyrings/adoptium.gpg] https://packages.adoptium.net/artifactory/deb noble main" \
      > /etc/apt/sources.list.d/adoptium.list
  fi
  apt-get update -qq
  apt-get install -y -qq --no-install-recommends "${missing[@]}" > "$CI_ROOT/apt.log" 2>&1 ||
    { tail -30 "$CI_ROOT/apt.log"; exit 1; }
  apt-get clean
  echo "::endgroup::"
fi

# tool <name> <version> <SHA-256> <url>: unpacks the archive into $CI_TOOLS/<name>-<version>, once.
tool() {
  local dir=$CI_TOOLS/$1-$2 work
  [ ! -d "$dir" ] || return 0
  echo "Install $1 $2"
  work=$(mktemp -d "$CI_TOOLS/new.XXXXXX")
  curl -fsSL --retry 5 --retry-all-errors -o "$work/archive" "$4"
  echo "$3  $work/archive" | sha256sum -c --quiet
  mkdir "$work/files"
  if [[ $4 == *.zip ]]; then
    unzip -q "$work/archive" -d "$work/files"
  else
    tar -xf "$work/archive" -C "$work/files" --no-same-owner
  fi
  # Every archive holds one folder.
  mv "$work"/files/* "$dir"
  rm "$work/archive"
  rmdir "$work/files" "$work"
}
# link <folder in tools> <program>...: on the PATH every shell has, as on GitHub's image; the app looks
# programs up through a login shell.
link() {
  local dir=$1 t
  shift
  for t in "$@"; do ln -sfn "$CI_TOOLS/$dir/$t" "/usr/local/bin/$(basename "$t")"; done
}
tool node "$NODE" "$NODE_SHA256" "https://nodejs.org/dist/v$NODE/node-v$NODE-linux-x64.tar.xz"
link "node-$NODE" bin/node bin/npm bin/npx
tool go "$GO" "$GO_SHA256" "https://dl.google.com/go/go$GO.linux-amd64.tar.gz"
link "go-$GO" bin/go bin/gofmt
tool maven "$MAVEN" "$MAVEN_SHA256" \
  "https://archive.apache.org/dist/maven/maven-3/$MAVEN/binaries/apache-maven-$MAVEN-bin.tar.gz"
link "maven-$MAVEN" bin/mvn
tool gradle "$GRADLE" "$GRADLE_SHA256" "https://services.gradle.org/distributions/gradle-$GRADLE-bin.zip"
link "gradle-$GRADLE" bin/gradle
tool swift "$SWIFT" "$SWIFT_SHA256" \
  "https://download.swift.org/swift-$SWIFT-release/ubuntu2404/swift-$SWIFT-RELEASE/swift-$SWIFT-RELEASE-ubuntu24.04.tar.gz"
link "swift-$SWIFT" usr/bin/swift usr/bin/swiftc
for t in java javac; do update-alternatives --set "$t" "/usr/lib/jvm/temurin-17-jdk-amd64/bin/$t" > /dev/null; done

# An ordinary user without sudo: some tests need a folder they may not write to, which root always may,
# and what the tests click and run cannot change the container.
id "$CI_USER" > /dev/null 2>&1 || useradd --no-create-home --home-dir "$CI_HOME" --shell /bin/bash "$CI_USER"
install -d -o "$CI_USER" -g "$CI_USER" "$CI_HOME" "$CI_TARGET" "$CI_TMP"

# empty <folder> [name to keep]...: deletes what is in a folder of the test user.
empty() {
  local dir=$1 keep=() k
  shift
  [[ $dir == "$CI_HOME"* || $dir == "$CI_TARGET" ]] || { echo "::error::not a folder of the test user"; exit 1; }
  [ -d "$dir" ] || return 0
  for k in "$@"; do keep+=(! -name "$k"); done
  find "${dir:?}" -mindepth 1 -maxdepth 1 "${keep[@]}" -exec rm -rf -- {} +
}
# The home folder starts as good as new; only downloads stay.
empty "$CI_HOME" .cargo .rustup .m2 .gradle .npm go
empty "$CI_HOME/.gradle" caches wrapper
empty "$CI_HOME/.m2" repository
# The markers of failed downloads would keep Maven from trying them again.
[ ! -d "$CI_HOME/.m2/repository" ] ||
  find "$CI_HOME/.m2/repository" \( -name '*.lastUpdated' -o -name resolver-status.properties \) -delete

# limit <folder> <GB>: empties a cache that outgrew its limit; the next build fills it again.
limit() {
  local gb
  [ -d "$1" ] || return 0
  gb=$(($(du -sm "$1" | cut -f1) / 1024))
  echo "$(basename "$1"): $gb GB of at most $2"
  if [ "$gb" -ge "$2" ]; then
    echo "over the limit, emptied"
    empty "$1"
  fi
}
limit "$CI_TARGET" 35
limit "$CI_HOME/.gradle" 6
limit "$CI_HOME/.m2" 4
limit "$CI_HOME/.npm" 2
limit "$CI_HOME/go" 3
free=$(($(df -m --output=avail "$CI_ROOT" | tail -1) / 1024))
echo "free disk space: $free GB"
if [ "$free" -lt 15 ]; then
  echo "::warning::less than 15 GB free: the build folder is emptied"
  empty "$CI_TARGET"
fi

chown -R "$CI_USER:$CI_USER" "${GITHUB_WORKSPACE:?}"
# Outside the checkout, which actions/checkout empties.
ln -sfn "$CI_TARGET" "$GITHUB_WORKSPACE/target"

# Memory, not threads, is what a build runs out of: one process per 1.5 GB.
jobs=$(($(awk '/^MemTotal/{print $2}' /proc/meminfo) * 2 / 3 / 1048576))
[ "$jobs" -ge 1 ] || jobs=1
[ "$jobs" -le "$(nproc)" ] || jobs=$(nproc)
echo "parallel compiler processes: $jobs"
"$here/as-test-user.sh" "$here/rust.sh" "$RUSTUP" "$RUSTUP_SHA256" "$jobs"
