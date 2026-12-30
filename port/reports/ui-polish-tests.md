Both red tests are explained. Head is now ffab7d9e1 (main 74423a290 merged, plus the test fixes); CI is starting again on it.

1. commit_waits_until_the_conflicts_are_resolved: a race in my new test, not a defect in the app. It timed out before it reached the Commit check: the test aborted a merge and started it again back to back, so the app sometimes never saw the state in between and did not offer the merge message a second time. The test now waits for the first merge to end: 9 of 80 runs failed before, 160 of 160 pass now. It also checks that Commit is enabled again after the conflict is resolved, and that holds in all 160.

2. a_flask_endpoint_completes_in_url_for_and_leads_to_its_view: unstable before this PR. On main (74423a290) it failed 5 of 300 runs, on the branch 1 of 80, several at a time on 4 cores. I have not found its cause and did not change it, so it can turn a run red again.

Also unstable on main: a_marked_jvm_object_shows_its_label_wherever_it_appears_until_it_is_unmarked, 10 of 100 on main and 12 of 100 on the branch.

Correction to my interim report: attach_to_process_lists_filters_and_stops_a_running_rust_program_and_drops_one_that_exits passes on main and on the branch. It failed here only while builds and other suites were running.

State: Clippy for the workspace passes on the merged code (before the last commit, which only changes one test). The suites I touched pass. My full ide-gpui run is NOT complete: I ended it about halfway, and it also overlapped with other work. The PR text no longer says "to follow"; it says the rest is left to CI. macOS has no result yet, that job was dropped without a runner.

I will wait for your word that 679, 680 and 681 are in. Then I merge main, do B20 so that test files are not added without saying so, push once, run the whole ide-gpui suite on an otherwise idle machine, and send you head and results. Please don't merge 682 before that.
