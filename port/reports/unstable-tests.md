FINAL, fix/unstable-tests-2, head 87761beaf (7 commits on 7eabbaf32). release/0.4.0 (ec413e51e) already holds the first six; only 87761beaf, the forced-order test and its test-only hook in review.rs, is missing there. It merges without conflict.

Clippy, ide-agent + ide-host + ide-gpui, all targets, -D warnings, --keep-going: the only error is `missing field deliberate` in crates/ide-gpui/tests/edit_preview.rs. It is in 7eabbaf32, not from me, and release/0.4.0 has the field already. I did not run clippy on the merged release.

PER TEST
- agent_review (all that wait for the agent's edits): app, 0bbddda63. 19 of 24 suite runs green before, 48 of 48 after, three copies. Forced test 87761beaf: 0 of 15 / 15 of 15. In main too, unchanged since the feature landed; not from PR 683 or w6/agents.
- Same area, app, not the cause of the red runs: 7d63e0942 queue sent out of order (forced: 0 of 5 / 15 of 15); a127b8d1f gives up when the host needs over 2 s (0 of 9 / 9 of 9).
- the_interpreter_settings_of_the_packages...: app, 8bd390097. New test 0 of 5 / 15 of 15. The original failure was not reproduced (24 of 24 before).
- a_configuration_saved_while_the_list_reloads...: test, 714b4f759. Forced: hangs in 5 of 40 before, 0 of 40 after.
- attach_to_process_lists...: test, 37f119562. Only with several copies at once: 3 of 9 before, 9 of 9 after.
- django: no change from me. 9 of 9 suite runs on 7eabbaf32 and 9 of 9 on my branch, as fix/platform-tests has it.
- a_marked_jvm_object...: NOT explained. 316 of 316 alone on 7eabbaf32 against your 10 failures in 100, so probably cured by something merged, but I do not know what.

CHECKS: ide-agent unit tests 1073 passed; ide-host agent_review 86 passed; ide-gpui agent_review, django, run and python suites green under load; debug (CI skips) 2 of 3, the third run was killed for lack of memory. fmt clean.

LEFT: ide-gpui unit tests and its other suites not run here, nor anything on the merged release: CI has to show that. The race of the turn record has one narrow remainder, seen by reading only: if a whole turn started and ended while the late record is being made, the record would stay behind.
