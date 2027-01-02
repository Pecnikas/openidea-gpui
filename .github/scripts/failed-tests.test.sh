#!/bin/bash
# Tests of failed-tests.sh: .github/scripts/failed-tests.test.sh
set -euo pipefail
log=$(mktemp)
trap 'rm -f "$log"' EXIT
# Lines of cargo-nextest 0.9.155, the first with its colours.
printf '\e[35;1m  TRY 1 FAIL\e[0m [   0.004s] (─────) \e[35;1mide-gpui::vcs\e[0m \e[34;1mgit::first_try\e[0m\n' > "$log"
printf '\e[31;1m  TRY 2 FAIL\e[0m [   0.319s] (1784/2109) \e[35;1mide-gpui::vcs\e[0m \e[34;1mgitlab::fails\e[0m\n' >> "$log"
cat >> "$log" <<'LOG'
  TRY 2 ABRT [   0.005s] (2/4) ide-host aborts
  TRY 2 SEGV [   0.005s] (2/4) ide-host::lang crashes
   TRY 2 TMT [ 600.005s] (2/4) ide-host::vcs svn::hangs
 TRY 2 FL+LK [   1.005s] (2/4) ide-host::vcs svn::leaves_a_process
 FLKY-FL 2/2 [   2.217s] ( 788/2109) ide-gpui::editing inline::flaky
     SIGSEGV [   0.100s] (1/9) ide-dap one_try
     TIMEOUT [  60.100s] ide-dap::dap slow
        FAIL [   0.1s] ide-vfs::bin/tool tests::of_a_program
        PASS [   0.1s] (1/2) ide-host passes
  TRY 2 PASS [   0.1s] (1/2) ide-host passes_later
   FLAKY 2/2 [   0.1s] (1/2) ide-host flaky_but_allowed
        LEAK [   0.1s] (1/2) ide-host leaks
        SLOW [> 60.0s] (1/2) ide-host is_slow
  TRY 2 SLOW [> 60.0s] (1/2) ide-host is_slow
 TERMINATING [>600.0s] (1/2) ide-host is_slow
 TRY 2 TRMNTG [>600.0s] (1/2) ide-host is_slow
   DELAY 2/2 [   1.0s] (1/2) ide-host waits
   RETRY 2/2 [         ] (1/2) ide-host again
     Summary [ 594.734s] 2109 tests run: 2107 passed (5 slow), 2 failed, 127 skipped
    test svn::hangs ... FAILED
LOG
expected='FAIL ide-vfs::bin/tool tests::of_a_program
FLKY-FL 2/2 ide-gpui::editing inline::flaky
SIGSEGV ide-dap one_try
TIMEOUT ide-dap::dap slow
TRY 2 ABRT ide-host aborts
TRY 2 FAIL ide-gpui::vcs gitlab::fails
TRY 2 FL+LK ide-host::vcs svn::leaves_a_process
TRY 2 SEGV ide-host::lang crashes
TRY 2 TMT ide-host::vcs svn::hangs'
found=$("$(dirname "$0")/failed-tests.sh" "$log")
if [ "$(LC_ALL=C sort <<< "$found")" != "$expected" ]; then
  diff <(echo "$expected") <(LC_ALL=C sort <<< "$found") >&2 || true
  exit 1
fi
echo "failed-tests.sh names the tests that failed"
