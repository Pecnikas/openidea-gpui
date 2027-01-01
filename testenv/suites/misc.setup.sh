#!/bin/bash
# Gives git a user, whom `bundle gem` names as the author: Bundler refuses the TODO it writes without one.
# Locks the gems of fixtures/ruby-app to the installed ones: ruby-lsp does not start without a Gemfile.lock.
# Argument: the repository's root (default: the current folder).
set -euo pipefail
git config --system user.name Tester
git config --system user.email tester@example.com
repo=$(cd "${1:-.}" && pwd)
cd "$repo/fixtures/ruby-app"
[ -e Gemfile.lock ] || bundle lock --local
