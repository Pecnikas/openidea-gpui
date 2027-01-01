#!/bin/bash
# Checks what-to-test.sh; ci.yml runs this before it trusts the answer.
set -euo pipefail
cd "$(dirname "$0")"

failed=0
# expect <answer> <changed files, as printf writes them>
expect() {
  local got
  got=$(printf "$2" | ./what-to-test.sh 2> /dev/null | paste -sd' ') || got="exit $?"
  [ "$got" = "$1" ] || { echo "::error::what-to-test.sh: expected '$1', got '$got' for $2"; failed=1; }
}
everything='run=all targets='
nothing='run=nothing targets='
expect "$nothing" 'modified\tdocs/en/index.mdx\nmodified\tREADME.md\n'
expect "$nothing" 'modified\t.github/workflows/e2e.yml\n'
expect "$everything" 'modified\t.github/workflows/ci.yml\n'
expect "$everything" 'modified\t.github/workflows/release.yml\n'
expect "$everything" 'modified\tcrates/ide-ai/README.md\n'
expect "$everything" 'modified\tCargo.lock\n'
expect "$everything" 'modified\tREADME.md\nmodified\tcrates/ide-core/src/lib.rs\n'
expect "$everything" 'modified\tcrates/ide-vcs/tests/common/mod.rs\n'
expect "$everything" ''
expect 'run=targets targets=ide-sdk:nvmrc' 'modified\tcrates/ide-sdk/tests/nvmrc.rs\nremoved\tcrates/ide-sdk/tests/gone.rs\n'
expect 'run=targets targets=ide-host:vcs:svn' 'modified\tcrates/ide-host/tests/vcs/svn.rs\n'
expect 'run=targets targets=ide-host:vcs ide-host:vcs:svn' 'modified\tcrates/ide-host/tests/vcs/main.rs\nadded\tcrates/ide-host/tests/vcs/svn.rs\n'
expect 'run=targets targets=ide-gpui:editing:edit' 'modified\tcrates/ide-gpui/tests/editing/edit.rs\n'
expect "$everything" 'modified\tcrates/ide-gpui/tests/debugger/debug.rs\n'
expect "$everything" 'modified\tcrates/ide-gpui/tests/common/mod.rs\n'
expect "$everything" 'modified\tcrates/ide-host/tests/common/mod.rs\n'
expect "$everything" 'modified\tcrates/ide-host/tests/vcs/svn/plugin_commit.rs\n'

# A long list is still being written when the answer is clear. The writer must not be ended by that.
for files in 100 3000; do
  got=$(seq "$files" | sed 's#.*#modified\tcrates/ide-gpui/src/a/folder/with/a/long/name/file_&.rs#' |
    ./what-to-test.sh 2> /dev/null | paste -sd' ') || got="exit $?"
  [ "$got" = "$everything" ] || { echo "::error::what-to-test.sh: $files files: $got"; failed=1; }
done
[ "$failed" = 0 ] && echo "what-to-test.sh answers as expected"
exit "$failed"
