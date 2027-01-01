#!/bin/bash
# Leaves nothing running and no temporary files on the project's own runner: ends the test user's processes
# (Gradle daemons, servers a test started) and deletes its temporary folder. Nobody else uses that user.
set -euo pipefail

[ "${RUNNER_ENVIRONMENT:-}" = self-hosted ] || { echo "::error::$0 is for self-hosted runners"; exit 1; }
here=$(cd "$(dirname "$0")" && pwd)
[ "$(id -u)" = 0 ] || exec sudo -E "$here/cleanup.sh"
. "$here/env.sh"

if id "$CI_USER" > /dev/null 2>&1; then
  for _ in 1 2 3 4 5; do
    pkill -KILL -u "$CI_USER" || break
    sleep 1
  done
fi
rm -rf /tmp/openidea-ci
# setup.sh gave the checkout to the test user; the next job's actions/checkout runs as the runner.
chown -R --reference="$(dirname "${GITHUB_WORKSPACE:?}")" "$GITHUB_WORKSPACE"
