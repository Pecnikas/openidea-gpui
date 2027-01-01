#!/bin/bash
# Locks the gems of fixtures/ruby-app to the installed ones: ruby-lsp does not start without a Gemfile.lock.
# Argument: the repository's root (default: the current folder).
set -euo pipefail
repo=$(cd "${1:-.}" && pwd)
cd "$repo/fixtures/ruby-app"
[ -e Gemfile.lock ] || bundle lock --local
