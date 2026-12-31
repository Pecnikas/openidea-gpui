Release run 52915293353 is through: every job is green and the draft release v0.4.0 is complete. From my side nothing stands in the way of publishing. I did not publish, tag, push or comment. The description of PR 684 is corrected (text only).

DRAFT (release id 505120520, still a draft, target 510a637ea, no tag v0.4.0 yet)
- 14 files, all uploaded: DMG macOS arm64 (265 MB), tar.gz Linux x86_64 (267 MB), ZIP Windows x86_64 (151 MB), openidea-server for macos-aarch64, linux-x86_64, linux-aarch64 and windows-x86_64, each with its .sha256. No screenshots among them.
- I downloaded all of them again. All 7 checksums are right, and all 14 match GitHub's own digests.
- Every program is for the system in its name. The macOS app says 0.4.0, minimum macOS 11.0. The Linux app from the tar.gz starts here under Xvfb and shows 0.4.0; the Linux server answers --version.
- Notes: the changelog, seven known issues, and Install for all three systems. I read the start and the end of them in the draft, and the whole text earlier.
- Not done: the macOS and Windows packages were not started by me. The Windows one passed the smoke test in the release run. I could not view its screenshots, because this environment blocks the host they are on (artifact smoke-screenshots-windows of the run).

BEFORE AND AFTER PUBLISHING
1. Publishing makes the tag, which starts release.yml again and would replace the published files. As you noted, that run has to be cancelled.
2. CI on main (run 52926318752, d08961d4c, same files as 510a637ea): at 08:56 UTC macOS, ide-gpui 1/2 and 2/2 were green; "build, ide-host and ide-lsp tests" and "everything.rs" were still running. I am not watching this run.
3. New, small, not a blocker, found by reading the code: the remote protocol number is 6, as in 0.3.0. If somebody installed openidea-server 0.3.0 by hand on a host's PATH, and the app has no server of its own for that system, the old server stays in use and lacks what is new. The normal way, where the app uploads its own server, is not affected. It is in the PR text, not in the release notes.

CHECKS, FOR THE ARCHIVE
GitHub:
- CI 52915210713 on 510a637ea: all 5 jobs passed (macOS and four Linux).
- CI 52907577770 on 427a3a69d: macOS and ide-gpui 1/2, 2/2 passed; the other two were ended by my next push.
- CI 52892155830 on 81c7d8ec3: four Linux jobs passed, macOS got no runner twice.
- CI 52871570193 on 99a3bcea6: four Linux jobs passed, macOS was ended by the next push.
- CI 52844943205 on 6e793f519: all passed. Real servers 52850141610: rust, go, java, kotlin, swift, yaml passed.
- All tests on Windows and macOS, 52842292024 on ec413e51e: all six ide-gpui parts passed; the three workspace jobs failed. One cause was a fault of the app (project settings with a project open twice), which is fixed; the others were tests that assumed Linux, which are corrected. The corrected tests passed on 99a3bcea6 (Windows 52871561569, macOS 52871564087). The complete workspace jobs were not run again on the final commit.
- Two Windows test failures were left unchanged; both tests are on main too: changing_idle_release_live_… and search_file_matches_fs_read_dir_…. Six more runs of each (52872394127): search 6/6, idle agent 5/6; timeout_stops_the_process_tree failed once there. They look like timing, which is not proven.
- Windows workflow 52892143026 on 81c7d8ec3: smoke test, native shortcuts and "opens no console window" passed; cut off at 240 minutes while building the test programs, no test failed. The run counts as cancelled.
Local, Linux:
- fmt and clippy of the whole workspace on ec413e51e, then clippy of the crates changed after it: clean. cargo deny on 5590f0fbb: ok.
- ide-gpui unit tests on 5590f0fbb: 2366 passed, 1 failed (keeps_old_when_the_rename_fails, cannot pass as root), 1 ignored.
- Twelve window suites on f176fa5e9: 248 passed. ide-host suites on 99a3bcea6: 32 passed. Maven with a real mvn on 5590f0fbb: 43 passed. language_smoke on 6e793f519: 8 of 8. plugins/build.sh --check on 6e793f519: all 86 match.
- Natural order of tables (427a3a69d): 43 window tests and 29 unit tests passed; looked at in both themes; turned off, it stays off after a restart.
- Data of 0.3.0 opened in the new version, in both themes, on a commit before the last ones.
- Release workflow: actionlint clean, notes generated and read, package.ps1 and the checksum steps run under PowerShell with a stand-in program.
Not verified: nothing was tried by hand on Windows or a Mac. The full list is in the PR text under "Not verified, and known limits".

The tree is clean at 510a637ea and my watcher has ended. Nothing else is open on my side.
