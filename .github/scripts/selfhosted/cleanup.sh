#!/bin/bash
# Leaves nothing running and no temporary files on the project's own runner: ends the test user's processes
# (Gradle daemons, servers a test started), deletes its temporary folder, and shrinks a build folder that
# outgrew its limit: it must not fill the disk between jobs. Nobody else uses that user.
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

# What goes first is what the next job needs least: the incremental data, most of it of test targets that seldom
# change, then what no build used for three days, and only then everything.
if [ -d "$CI_TARGET" ]; then
  over() {
    local gb free
    gb=$(($(du -sm "$CI_TARGET" | cut -f1) / 1024))
    free=$(($(df -m --output=avail "$CI_ROOT" | tail -1) / 1024))
    echo "build folder: $gb GB of at most $TARGET_LIMIT, free disk space: $free GB"
    [ "$gb" -ge "$TARGET_LIMIT" ] || [ "$free" -lt 15 ]
  }
  if over; then
    echo "delete the incremental data"
    rm -rf "${CI_TARGET:?}"/debug/incremental
    if over; then
      echo "delete what no build used for three days"
      find "$CI_TARGET/debug/deps" -type f -atime +3 -mtime +3 -delete 2>/dev/null || true
      if over; then
        echo "::warning::the build folder is emptied"
        empty "$CI_TARGET"
      fi
    fi
  fi
fi

# setup.sh gave the checkout to the test user; the next job's actions/checkout runs as the runner.
chown -R --reference="$(dirname "${GITHUB_WORKSPACE:?}")" "$GITHUB_WORKSPACE"
