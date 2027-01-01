#!/bin/bash
# The runner starts this before every job (ACTIONS_RUNNER_HOOK_JOB_STARTED) and ends the job if it fails.
# A pull request from a fork brings its own workflow files, so a condition in `runs-on` cannot keep it away
# from this runner; this check is outside its reach.
set -euo pipefail

refuse() {
  echo "::error::this runner does not take $1"
  exit 1
}
case "${GITHUB_EVENT_NAME:-}" in
  push | workflow_dispatch | schedule) ;;
  pull_request)
    head=$(jq -r '.pull_request.head.repo.full_name // ""' "$GITHUB_EVENT_PATH")
    [ "${head,,}" = "${GITHUB_REPOSITORY,,}" ] || refuse "pull requests from forks"
    ;;
  *) refuse "${GITHUB_EVENT_NAME:-unknown} events" ;;
esac
