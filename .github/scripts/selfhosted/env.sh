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
# Short: the path of a Unix socket has at most 107 bytes.
CI_TMP=/tmp/openidea-ci
