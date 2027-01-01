#!/bin/bash
# Starts the Jupyter server of the remote kernel tests (python.env names it) and waits for its answer.
set -euo pipefail
api="${OPENIDEA_TEST_JUPYTER_URL}api/status"
auth="Authorization: token $OPENIDEA_TEST_JUPYTER_TOKEN"
up() { curl -fs --noproxy '*' -o /dev/null -H "$auth" "$api"; }
up && exit 0
dir=$(mktemp -d /tmp/jupyter.XXXXXX)
mkdir "$dir/notebooks"
port=${OPENIDEA_TEST_JUPYTER_URL##*:}
setsid nohup /opt/jupyter/bin/jupyter server --allow-root --no-browser --ip=127.0.0.1 --port="${port%/}" \
  --ServerApp.port_retries=0 --ServerApp.root_dir="$dir/notebooks" \
  --IdentityProvider.token="$OPENIDEA_TEST_JUPYTER_TOKEN" > "$dir/log" 2>&1 < /dev/null &
for _ in $(seq 120); do
  up && exit 0
  sleep 0.5
done
cat "$dir/log"
exit 1
