# Where things are on the project's own runner; sourced by the scripts next to it.
# OPENIDEA_CI_ROOT: a folder that outlives the container, if the runner has one.
CI_ROOT=${OPENIDEA_CI_ROOT:-/var/lib/openidea-ci}
case $CI_ROOT in
  /*/openidea-ci) ;;
  *) echo "::error::OPENIDEA_CI_ROOT must be the absolute path of a folder named openidea-ci"; exit 1 ;;
esac
CI_USER=openidea-ci
CI_HOME=$CI_ROOT/home
CI_TARGET=$CI_ROOT/target
CI_TOOLS=$CI_ROOT/tools
# GB. One job of the ide-host tests from scratch makes about 33.
TARGET_LIMIT=45
# Short: the path of a Unix socket has at most 107 bytes.
CI_TMP=/tmp/openidea-ci

# empty <folder> [name to keep]...: deletes what is in a folder of the test user.
empty() {
  local dir=$1 keep=() k
  shift
  [[ $dir == "$CI_HOME"* || $dir == "$CI_TARGET" ]] || { echo "::error::not a folder of the test user"; exit 1; }
  [ -d "$dir" ] || return 0
  for k in "$@"; do keep+=(! -name "$k"); done
  find "${dir:?}" -mindepth 1 -maxdepth 1 "${keep[@]}" -exec rm -rf -- {} +
}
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
