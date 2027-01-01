#!/bin/bash
# The shell of the Linux jobs' steps: `shell: bash .github/scripts/selfhosted/as-test-user.sh {0}`.
# On a GitHub-hosted runner it is plain `bash -e`. On the project's own runner, where the runner is root,
# the script runs as the ordinary user setup.sh made, with that user's home folder, caches and PATH.
set -euo pipefail

[ "${RUNNER_ENVIRONMENT:-}" = self-hosted ] || exec bash -e "$@"
here=$(cd "$(dirname "$0")" && pwd)
[ "$(id -u)" = 0 ] || exec sudo -E env "PATH=$PATH" "$here/as-test-user.sh" "$@"
. "$here/env.sh"
id "$CI_USER" > /dev/null 2>&1 || { echo "::error::no test user: run setup.sh first"; exit 1; }
install -d -o "$CI_USER" -g "$CI_USER" "$CI_TMP"

# The runner's own settings (its registration among them) are not the tests' business, and its
# command files belong to the runner.
for name in $(compgen -e); do
  case $name in
    SUDO_* | *TOKEN* | *SECRET* | *PASSWORD* | APP_* | RUNNER_NAME* | RUNNER_WORKDIR | RUNNER_SCOPE | LABELS | REPO_URL | \
      GITHUB_ENV | GITHUB_PATH | GITHUB_OUTPUT | GITHUB_STATE | GITHUB_STEP_SUMMARY | \
      CARGO_HOME | CARGO_TARGET_DIR | RUSTUP_HOME | XDG_* | npm_config_*) unset "$name" ;;
  esac
done
for v in 8 11 17 21 25; do export "JAVA_HOME_${v}_X64=/usr/lib/jvm/temurin-$v-jdk-amd64"; done
export JAVA_HOME=/usr/lib/jvm/temurin-17-jdk-amd64
export HOME=$CI_HOME USER=$CI_USER LOGNAME=$CI_USER SHELL=/bin/bash LANG=C.UTF-8 TMPDIR=$CI_TMP
# /root's folders on the PATH are closed to this user.
PATH=$CI_HOME/.cargo/bin:$(tr : '\n' <<< "$PATH" | grep -v '^/root' | paste -sd:)
export PATH
# The build folder stays for the next job, so incremental builds pay off here.
[ -z "${CARGO_INCREMENTAL:-}" ] || export CARGO_INCREMENTAL=1
exec setpriv --reuid "$CI_USER" --regid "$CI_USER" --init-groups --no-new-privs --inh-caps=-all \
  bash -e "$@"
