#!/usr/bin/env python3
"""Tests of observe.py: python3 scripts/test-selection/test_observe.py"""

import unittest

import observe

AT = "2027-01-01T18:56:38.0230906Z "
CARGO = f"""\ufeff{AT}##[group]ide-host --test svn
{AT}\x1b[1m\x1b[92m     Running\x1b[0m unittests src/lib.rs (target/debug/build/ide-ai/df532d2a69c02ce2/out/ide_ai-df532d2a69c02ce2)
{AT}test a::works ... ok
{AT}test a::b ... FAILED
{AT}error: test failed, to rerun pass `-p ide-ai --lib`
{AT}     Running unittests src/main.rs (target/debug/build/ide-host/df532d2a69c02ce2/out/openidea_plugin-df532d2a69c02ce2)
{AT}test panics - should panic ... FAILED
{AT}     Running tests/svn.rs (target/debug/build/ide-host/df532d2a69c02ce2/out/svn-df532d2a69c02ce2)
{AT}error: test failed, to rerun pass `-p ide-host --test svn`
{AT}   Doc-tests ide_command
{AT}test crates/ide-command/src/lib.rs - run (line 9) ... FAILED
{AT}error: could not compile `ide-lsp` (test "mock_server") due to 1 previous error
{AT}error: could not compile `ide-vcs` (lib test) due to 1 previous error
"""
NEXTEST = f"""{AT}        FAIL [   0.101s] ( 12/990) ide-host::vcs svn::commits
{AT}   TRY 1 FAIL [   0.101s] (─────────) ide-host::vcs svn::updates
{AT}   FLAKY 2/2 [   0.101s] ( 13/990) ide-host::vcs svn::updates
{AT}     TIMEOUT [ 600.101s] ( 14/990) ide-host ops::waits
{AT}        PASS [   0.101s] ( 15/990) ide-host::vcs svn::adds
"""


class FailuresTest(unittest.TestCase):
    def test_cargo(self):
        failed, flaky = observe.failures(CARGO)
        self.assertEqual(failed, {
            ("ide-ai", "lib", "a::b"),
            ("ide-host", "bin:openidea_plugin", "panics"),
            ("ide-host", "svn", None),
            ("ide-command", "doc", "crates/ide-command/src/lib.rs - run (line 9)"),
            ("ide-lsp", "mock_server", None),
            ("ide-vcs", "lib", None),
        })
        self.assertEqual(flaky, set())

    def test_nextest(self):
        failed, flaky = observe.failures(NEXTEST)
        self.assertEqual(failed, {("ide-host", "vcs", "svn::commits"), ("ide-host", "lib", "ops::waits")})
        self.assertEqual(flaky, {("ide-host", "vcs", "svn::updates")})


def record(branch="a", tree="1", failed=(), planned=False, jobs=None, flaky=(), event="pull_request"):
    return {
        "run": 1, "attempt": 1, "event": event, "branch": branch, "tree": tree, "jobs": jobs or {"Linux": "failure"}, "unread": [],
        "plan": {"everything": None, "jobs": ["linux"]}, "flaky": list(flaky),
        "failed": [{"test": test, "job": "Linux", "planned": planned} for test in failed],
    }


class JudgeTest(unittest.TestCase):
    def verdicts(self, *found):
        return [verdict.split(":")[0] for _, _, verdict in observe.judge(found)]

    def test_a_failure_outside_the_plan_is_a_miss(self):
        self.assertEqual(self.verdicts(record(failed=["x"])), ["MISS"])
        self.assertEqual(self.verdicts(record(failed=["x"], planned=True)), [])

    def test_the_same_files_passed(self):
        self.assertEqual(self.verdicts(record(failed=["x"]), record(jobs={"Linux": "success"})), ["flaky"])
        self.assertEqual(self.verdicts(record(failed=["x"]), record(failed=["y"], planned=True)), ["flaky"])
        self.assertEqual(self.verdicts(record(failed=["x"]), record(tree="2", flaky=["x"])), ["flaky"])

    def test_another_state_or_an_unfinished_job_proves_nothing(self):
        for other in (record(tree="2", jobs={"Linux": "success"}), record(jobs={"Linux": "cancelled"}), record(jobs={"macOS": "success"})):
            self.assertEqual(self.verdicts(record(failed=["x"]), other), ["MISS"])

    def test_it_fails_elsewhere(self):
        found = record(failed=["x"]), record(branch="b", tree="2", failed=["x"], planned=True)
        self.assertEqual(self.verdicts(*found), ["not this change alone"])

    def test_a_run_by_hand_only_shows_what_passes(self):
        by_hand = record(failed=["x"], jobs={"Linux": "success"}, event="workflow_dispatch")
        self.assertEqual(self.verdicts(by_hand), [])
        by_hand = record(jobs={"Linux": "success"}, event="workflow_dispatch")
        self.assertEqual(self.verdicts(record(failed=["x"]), by_hand), ["flaky"])

    def test_report(self):
        text, missed = observe.report([record(failed=["x", "y"]), record(tree="2")])
        self.assertIn("2 failed tests, 2 outside the plan, 2 of them misses", text)
        self.assertEqual(len(missed), 2)


if __name__ == "__main__":
    unittest.main()
