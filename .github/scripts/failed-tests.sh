#!/bin/bash
# Usage: .github/scripts/failed-tests.sh <log>
# The tests that failed in the output of cargo-nextest, one per line: `<status> <package>[::<target>] <test>`. With
# retries, a test is named for its last try, and a flaky one too: the profile `ci` counts it as failed.
set -uo pipefail

# What nextest 0.9.155 writes: long for a test without retries, short after `TRY 2`. A signal is SIGSEGV or SEGV.
failed='FAIL|FAIL \+ LEAK|FL|FL\+LK|XFAIL|TIMEOUT|TMT|LEAK-FAIL|LKFAIL|ABORT|SIG[A-Z0-9]+'
signals='ABRT|SEGV|BUS|ILL|FPE|KILL|TRAP|TERM|PIPE|INT|HUP|QUIT|ALRM|USR1|USR2|SYS'
LC_ALL=C sed $'s/\x1b\\[[0-9;]*m//g; s/\r$//' "$1" |
  LC_ALL=C sed -nE "s/^ *((TRY [2-9][0-9]* |FLKY-)?($failed|$signals)( [0-9]+\/[0-9]+)?) +\[[^]]*\] +(\([^)]*\) +)?([A-Za-z0-9_-]+(::[^ ]+)? +[^ ]+)$/\1 \6/p" |
  sort -u
