#!/bin/bash
# Installs the dependencies of fixtures/js-app and fixtures/ts-app, which the ESLint, Jest, Vitest and
# js-debug tests run from. Argument: the repository's root (default: the current folder).
set -euo pipefail
repo=$(cd "${1:-.}" && pwd)
# The smoke tests of New Project › OpenIDEA Plugin run the CLI.
ln -sf "$repo/target/debug/openidea-plugin" /usr/local/bin/openidea-plugin
for app in js-app ts-app; do
  dir=$repo/fixtures/$app
  [ -e "$dir/node_modules" ] || cp -a "/opt/fixtures/$app/node_modules" "$dir/"
  # Downloads only what the image does not have: after a change to the fixture's package.json.
  (cd "$dir" && npm install --no-package-lock --prefer-offline --no-audit --no-fund)
done
