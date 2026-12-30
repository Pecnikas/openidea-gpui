# Final report: lane workbench

**Branch `w6/workbench`, head `d1af554f09`**, pushed. It contains `origin/main` 74423a290a. Nothing is half finished in it.
**Merge the branch as a whole or squash it; do not cherry-pick.** Commits `1d13b053e9`..`b6c3e0f497` do not all build on their own (some lines landed in the wrong place; `66de7a5cb4` and `9684ed9225` repair that). Their messages say "Not compiled or tested yet"; the head is compiled and tested.

## Done (17 upstream commits)
- e4274b4ce6: files in libraries, SDKs and archives cannot be renamed, moved, cut, deleted, reformatted or pasted into from the project view. The host refuses to move or delete them too. Copying out of a library still works. New is left out of the menu there.
- 7a7892917d, bfc3397954: a changed file opened through a link has its Git colour in the project view, also after its tab closes, until it is committed.
- d2dfc3378a: problems of deleted files and folders disappear.
- 90e542d9fc: Type Hierarchy opens only where there is a type and otherwise says so. Also fixes "Loading…" staying after a failed request.
- 63d2122d60: drag the corner where two tool window gaps meet to resize both.
- a30fdd638d: the detached Terminal remembers its size and place.
- ab7e9846a8: Recent Files selects the best match and also matches paths.
- 7e1a7b0ff7: themes can draw a line under the selected editor tab (`--tab-underline-selected`). The upstream `-inactive` token is not supported: there are no inactive tab variants here.
- 94d1c45f64: interrupted tool and JDK downloads continue where they stopped (without its pending.rs part, which has no counterpart here).
- aa7670ff08: a missing main language server is offered even when another one is.
- 65e3dbb4cb: the tool update check asks npm four at a time.
- b52ac7b29d, c7516b80ea: the index notices folders renamed only in letter case, and folders changed during start-up.
- e03fadd651, aba7cabd8f, b0657610ff: caches and skips for symbol and text search. Speed gain not measured.

## Already here or not affected (4)
a0a971c4f3 all Maven projects listed; 5fe1494fd3 menu acts on the clicked row; 7a3df7cd21 copy belongs to the editor or the tree; dfbfe9b802 no late queue of balloons.

## Skipped (60)
- The thing it changes is not in this app: 068922e010, ee607c9434, 14650ed877, d0f1c5d4a6 (project icons, WSL badge); 47e725dd24 (no menu on project popup rows); 08a16ec40b (background image always covers the window); 62ff19c4b9 (no Project Structure page); b851004770 (no second-stroke recorder); d2597e6729 (no Show Only Matches); ab7f83188f, 75303d7868 (no Windows PATH compaction); f3ddbdf574 (that Windows java-analyzer encoding).
- Web view, web frontend or its dev tooling: 959f2c2629, f7642f2765, 210add6776, 3227a8dbf9, a10cbfb421, d568b0cae5, c9accb55cc, db4df23bbc, 71b7d52256, 50fb11c057, fab102c38f, d51c1d5201, ad76e68673, ae61300cc1, a091bccdf4, 273c327130, cbcc4b363a.
- Performance of React rows or bundle loading: 37cefcaeb8, 1b0e02b329, e8d3af02e0, 521d239451, a4d6eefc49, 57124a6f27, 7d1795f761, d5ceb4cb4f, 5d05451ac3.
- Performance, risk without a measured gain: 37e55786ff (marks that moved could stay wrong); 55a51c20c4, 49047401e1 (document text caches: conflicts and invalidation risk).
- Docs, tests, CI, translations, chores, merges: 16b6dff41a, 8113ce554c, 9dc93f647e, 641e47dc9c, 4a2d2164fb, 99fed33709, 2b2847d30c, 3b7c6b5715, 07b886cff1, 35dfe61007, 49661616b0, 3f53abe508, 31166452d1, 08d2d0b7bc, 3838371f82, c750c166f0, f1c226ce13, 5923952acb, 0f9cde9d83.

## Unfinished (3), nothing of them is in the branch
- ed5f19ae51 New Project on an SSH host: needs a backend operation, a UI flow and a real `openidea-server` host to test.
- 681f162327 offer to install Node.js: about 1,300 lines in five crates.
- 5a93042b1e AltGr on Windows: see decision 1.

I checked the list by script: all 84 hashes, each exactly once.

## Decisions needed
1. AltGr on Windows: reading the code of `gpui-pre-windows` 0.3.15 (`process_key`), left Ctrl+Alt cannot be told from AltGr, so characters typed with AltGr may trigger shortcuts. Not reproduced. Recommend: list it as a known issue for 0.4.0, then fix it with someone who can test on Windows (check the physical left keys; may mean vendoring that crate).
2. Offering a Node.js download (new network traffic). Recommend: yes, only after a click, as its own PR.
3. New Project on SSH. Recommend: reuse the host, credential and trust steps of the Remote Development window; as its own PR.

## Checks on d1af554f09 (Linux container)
- `cargo fmt --all --check`: clean.
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: exit 0.
- `cargo-test-each.sh --shard 1/1 --alone ide-gpui:everything --skips .github/linux-test-skips.txt ide-gpui`: exit 1; 4426 passed, 4 failed, 163 ignored. `everything` was not run.
- `cargo-test-each.sh --skips … ide-host`: exit 1; 2645 passed, 2 failed, 178 ignored.
- `cargo test --locked --no-fail-fast -p ide-tools -p ide-index -p ide-workspace`: exit 101; 1078 passed, 3 failed, 6 ignored.

The nine failures:
- On the brief's list (5): `keeps_old_when_the_rename_fails`, `the_gradle_jvms_get_the_agent_alone`, go_vet `cancelling_kills_the_running_go…`, `vcs_remotes_clipboard_and_open_url`, `a_file_cut_short_by_undo…`.
- From my set-up (3), each passes without it: `attach_to_process_lists…` (my no-debug-info build variables reach the debugged program), `a_curl_43_names_the_proxy…` (proxy variables), `compressed_tar_cannot_escape…` (the container's `tar` wrapper).
- `a_flask_endpoint_completes…`: passed in the full run before the merge, failed in this one. I take your word that it is unstable on main; I stopped my own repeats without a result.

Two more unstable tests, in `agent_review`: `the_changed_words_follow_the_theme` and `the_bar_and_the_keys_walk_the_edits…`. In 60 rounds each: 4 failures on main, 4 on this branch. In one earlier full run (before the merge) refactor `a_refactoring_of_a_file_in_two_groups…` also failed once, then passed 20 of 20; I did not compare that one with main. I changed none of these tests.
The rust-analyzer tests pass once `rustup component add rust-analyzer` is run.

## Where it meets the other branches
Trial merges (git only, each branch separately, not compiled or tested together) have no text conflicts.
- PR 681 / `w5/save-and-tree`: both change `tree.rs`, `editor.rs`, `backend.rs`, `ru.json` and `documents.rs`. Mine changes colours, the read-only guard and the menu; theirs the nesting of rows. Worth a look: a changed linked file nested under a closed parent, and the menu on a nested row.
- `ui/polish`: both change `tree.rs`, `editor.rs`, `workspace.rs`, `menus.rs` and `ru.json`. The project view's context menu is changed by both: mine greys out writes in libraries and removes New, theirs splits Git and Subversion.

## Not verified
- Windows and macOS: nothing run.
- Seen in the running app in Islands Light and Dark: corner drag, Type Hierarchy and its message, greyed library menu. The app was built before the last fix (no New in libraries) and before the merge.
- Only by tests, not by eye: linked file colours, detached Terminal, tab underline, Recent Files, interrupted downloads.
- Dropping files onto a library folder uses the same guard but has no test of its own.
- High Contrast and compact mode not looked at.

## To try by hand
- Windows: AltGr characters on a German or Polish layout (@ { [ \ €) in the editor and in the Terminal; rename a folder only in letter case and search in it; open a project through a junction or symlink, change a file, check its colour, commit, and check the colour goes; interrupt a tool download and start it again.
- macOS: the same linked folder and letter-case checks; drag the corner between a side and the bottom tool window; detach the Terminal, move it to a second display, restart, then unplug that display and restart.
- Both: in External Libraries try rename, cut, paste, delete and drag and drop on an SDK file (all refused), and copy one into the project (works).

## Proposed changelog lines
Added
- Drag the corner where two tool windows meet to resize both at once.
- Themes can underline the selected editor tab (`--tab-underline-selected`).
Changed
- Recent Files selects the best match and finds files by path.
- Type Hierarchy says so when there is no type at the caret.
- Interrupted tool and JDK downloads continue where they stopped.
Fixed
- Files of libraries, SDKs and archives can no longer be renamed, moved or deleted from the project view.
- Changed files opened through a link show their Git colour in the project view.
- Problems of deleted files and folders disappear.
- The detached Terminal window remembers its size and place.
- A missing main language server is offered even when another one is.
- The index notices folders renamed only in letter case.
