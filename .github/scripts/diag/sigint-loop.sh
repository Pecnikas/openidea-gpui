#!/usr/bin/env bash
# What made ide-run's Xcode Stop test hang on macOS: a SIGINT to a script's process group while the
# command the script waits for ends by itself. bash (macOS's /bin/sh is bash 3.2) takes that command to
# have handled the signal and carries on with the loop; dash (Linux CI's /bin/sh) ends. A SIGINT trap
# ends the script under every shell.
# A job started with & has SIGINT ignored; perl restores it for the script, as the IDE starts it.
set -u
dir=$(mktemp -d)
cat >"$dir/untrapped" <<'S'
while :; do perl -e '$SIG{INT} = "IGNORE"; select(undef, undef, undef, 0.3)'; done
S
printf "trap 'exit 130' INT\n" >"$dir/trapped"
cat "$dir/untrapped" >>"$dir/trapped"
status=0
for shell in /bin/sh "$(command -v bash)"; do
  for script in untrapped trapped; do
    perl -e '$SIG{INT} = "DEFAULT"; setpgrp(0, 0); exec @ARGV' "$shell" "$dir/$script" &
    pid=$!
    sleep 1
    kill -INT -- "-$pid"
    sleep 2
    if kill -0 "$pid" 2>/dev/null; then
      result="still running 2 s after SIGINT"
      kill -KILL -- "-$pid"
    else
      result="ended"
    fi
    wait "$pid" 2>/dev/null
    echo "$shell ($("$shell" -c 'echo $BASH_VERSION')) $script: $result"
  done
done
rm -rf "$dir"
exit "$status"
