#!/bin/sh
# Turns on the hooks of this folder for this clone. Run it once after cloning; Claude Code and Codex run it at the
# start of a session (.agents/hooks/session-start.sh).
set -eu
cd "$(dirname "$0")/.."
git config core.hooksPath .githooks

# A cloud agent commits under its own name. Its commits are by the person whose GitHub account it uses;
# the committer, which the agent's signature belongs to, stays.
case "$(git var GIT_AUTHOR_IDENT 2>/dev/null)" in
*"<noreply@anthropic.com>"* | *"<noreply@openai.com>"*)
  if who=$(gh api user --jq '"\(.id)+\(.login)@users.noreply.github.com \(.name // .login)"' 2>/dev/null); then
    git config author.email "${who%% *}"
    git config author.name "${who#* }"
  else
    echo "Commits in this clone would be by the agent. Set author.name and author.email with git config." >&2
  fi
  ;;
esac
