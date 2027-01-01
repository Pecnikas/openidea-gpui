#!/bin/sh
# What an agent should know about this clone and machine when a session starts. Claude Code and Codex run it and
# show its output to the model, so it prints only what matters here. It never fails a session.
cd "$(dirname "$0")/../.." || exit 0
.githooks/setup.sh

if [ -r /proc/meminfo ]; then
  memory=$(awk '/^MemTotal:/ { print int($2 / 1048576) }' /proc/meminfo)
else
  memory=$(($(sysctl -n hw.memsize 2>/dev/null || echo 0) / 1073741824))
fi
if [ "${memory:-0}" -gt 0 ] && [ "$memory" -lt 31 ]; then
  disk=$(df -Pk . | awk 'NR == 2 { print int($4 / 1048576) }')
  echo "This machine has $memory GB of memory and $disk GB of free disk: keep to the limits of \"Build and test\" in AGENTS.md."
fi

# https://github.com/rtk-ai/rtk shortens the output of commands. A crate of the same name has no `hook` command.
if command -v rtk >/dev/null 2>&1 && rtk hook --help >/dev/null 2>&1; then
  echo "rtk is installed: put it before commands with long output (\`rtk cargo test …\`, \`rtk git diff\`). Run the plain command when a detail is missing."
fi
exit 0
