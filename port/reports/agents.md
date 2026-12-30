REPORT: lane "AI agents, their panel and settings, MCP"

Branch `w6/agents`, head 7dd6c696b8 (pushed). It has origin/main 74423a290a merged. Ready to merge into the release. No decision blocks it. No dependency was added.

## Conflict with fix/unstable-tests
Yes, there is one conflict, in `crates/ide-agent/src/review.rs`, `struct Queue`: my branch adds the field `restoring`, 43fa832372 adds `changed` and `reading` at the same place. Resolution: keep all three fields (remove only the markers). `review_changed` itself merges without a conflict. I tested the resolved merge in a scratch worktree (not pushed): ide-agent --lib `ok. 1072 passed; 0 failed; 6 ignored`, ide-host --test agent_review `ok. 85 passed; 0 failed`. I did not run the ide-gpui tests on that combination.

## Done: 21 of the 41 (upstream -> here)
- 1e103e6b05 -> 804f652a87: queued messages wait after Stop
- 8fd9c25d82 -> 6bee3dfaa9: Codex's Ask mode says it asks before editing (description only, this app has no mode icons)
- 181f291be9 -> f229dcbb27: task files stay small when many files are untracked
- 1411276281 -> 57f0a47424: lines of an undone refactoring are not counted as the agent's
- ab6ac394f7 -> 5c61bbe1e5: "Review edits in the editor" also covers the modes that approve everything (still off by default)
- e6e36238e5 -> ed8fc58674: files saved in the IDE are kept when an agent's work is rolled back, and a balloon says so (written anew for this app)
- db2ba9d31c -> fd1f3c6239: AGENTS.md stays whole when adding to it fails
- a828fc2b7b and 0e5fe83eb9 -> 63de3d7677: Hermes's config.yaml stays whole when changing its memory setting fails
- 29a3405ed2 -> 2b49059b9c: choose the site to sign in to CodeBuddy
- 04fac521a5 -> 4daa80abf3: npm is not started in its own folder
- a6763b4b04 -> f4528e90da: turns cancelled before their prompt was sent
- 5c1cd1f869 and f8f523ba98 -> 874d3bf072: a message that could not be sent or scheduled returns to its composer (adapted, there is no stash or editing of queued messages here)
- 4f7a829af3 -> 8ac8a1cbab: quick changes of a session's MCP, skill and memory settings add up
- 53253b4058 -> fdb0bc9795: a task's notification closes once it is read or answered
- 5601bc9963 -> 00305502a6: the next project does not get the previous one's servers, skills and memory
- dbb78fd585 -> 32e5d18ef0: rollback warns when it would discard another task's edits
- 186c284d3d -> 55852782c6: Keep / Keep All in the Changes view
- 82827f8754 -> 1bbe9af058, with follow-up bb63ff43cc: simple Markdown in sent messages, also before Chinese or Japanese text
- 4e43cda978 -> e1ed8c7dd6: Qoder shows whether it is signed in and its models are read again

## Already here: 6 (by reading the code)
- 00d240f024: progress and Stop while a commit message is generated
- 0157cf41b0: Import asks only the agent the user picks
- a89f0b3e29: a task on screen is marked read on the host
- d53d7d106d: late completion answers are dropped
- 51897f779a: import scans are matched by request
- 76e24631d7: there is only one file strip

## Skipped: 14
- Upstream test only: 5a435d5191
- Swarms: b0064df557, d671611537
- Phone or touch: 98b312575a, f0ccf7d2ab
- Detached task windows: cc5ee6da35, d30b2674a4
- Browser or Tauri only: 025337ed72 (drafts in browser tabs), 0fa04f3b60 (IPC batching)
- Feature not in this app: fb8ee4e962 (reference chips), 9d69c0c904 (pasted paths as references), 593907d221 (task pins and groups), a81616be01 (effort per Compare attempt), ca903968cb (I found no UI to attach projects; port it if attaching comes)

## Leftovers of the previous wave
- Done: b36b1ccd5 -> cb39f3f79c, short names for files of Claude Code worktrees in tool rows
- UNFINISHED: 111a42ace with a8cd22165. Large (about 900 lines in the backend alone, plus host and UI), not started, nothing half-done on the branch.
- Skipped: dfafcb7e3 (Import has no "This repository" scope), cba342ca8 (no Optimize Prompt), 59e1cc3bc (phone thumbnails), 78fabfc4a (test only), b3163ed56 (docs only)

## Choices to confirm (none blocks)
1. "Review edits in the editor" now also covers the approve-everything modes. Recommend: keep, it stays off by default.
2. Keep is a toolbar button for the selected files, not a button in each file header as upstream. Recommend: keep.
3. Roll Back All leaves out kept files. Recommend: keep.

## Tests (Linux container, root)
On 7dd6c696b8:
- `cargo fmt --all --check`: clean
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: exit 0
- `cargo-test-each.sh --shard 1/1 --alone ide-gpui:everything --skips .github/linux-test-skips.txt ide-gpui`, under xvfb: 241 result lines, 4415 passed, 14 failed, 163 ignored. `--test agent`: `ok. 82 passed; 0 failed`.
  - 1 is `keeps_old_when_the_rename_fails` (known, root).
  - 12 need rust-analyzer, which is not installed here (intel 2, lens 1, platform_cases 1, rust_generate 3, rust_linter 3, rust_macros 1, semantic 1).
  - 1 is `attach_to_process_lists_filters_and_stops_a_running_rust_program_and_drops_one_that_exits`. I had exported CARGO_PROFILE_DEV_DEBUG=0, so the program it debugs had no debug info. The same test run without the variable: `ok. 1 passed; 0 failed`.
- ide-host, all targets and doctests: 161 result lines, 2648 passed, 2 failed, 178 ignored. Failures: `vcs_remotes_clipboard_and_open_url` and go_vet `cancelling_kills_the_running_go…`, both on the brief's list. The run hit a 2-hour limit; I ran the 52 remaining test files and the doctests separately on the same commit.
On bb63ff43cc, before merging main (main changes none of these crates):
- `cargo-test-each.sh ide-agent ide-core ide-workspace`: ide-agent --lib `ok. 1072 passed; 0 failed; 6 ignored`; ide-workspace --lib `398 passed; 1 failed`, the failure is `a_file_cut_short_by_undo_is_put_back_in_place_by_its_rollback` (known, root); everything else passed.

## Not verified
- `ide-gpui --test everything` and the tests in linux-test-skips.txt were not run.
- Nothing ran on Windows or macOS, or with a real agent or account; only the scripted agent.
- The Qoder "Account:" row was not looked at in the app and has no window test. The "saves kept" balloon has backend tests only.
- The intermediate commits were not compiled one by one, and the new tests were not run against the old code to see them fail.
- Looked at in the app in both themes, at the default panel width: sent-message Markdown, Keep, the rollback warning. Not at narrower sizes.

## To try by hand on Windows and macOS
1. An agent that starts through npm or npx: it starts, and from the project's folder (Windows first).
2. Qoder and CodeBuddy: account row, Refresh, choice of the sign-in site, with real accounts.
3. Save a file in the editor while a local agent works, then roll its work back: your save stays and a balloon says so.
4. Two local tasks change the same file; roll one back: the warning names the other task, Cancel is the default.
5. Changes view: Keep one file, then Roll Back All; the kept file stays. Let the agent change it again: the check mark goes.
6. Leave a task, let it finish or ask, then open it: the notification closes.
7. Undo a refactoring while "Review edits in the editor" is on and an agent works: no lines of yours are listed as the agent's. On Windows also with CRLF files.
8. Send a message with **bold**, `code` and a list.

## Proposed changelog lines
Added
- Agents: keep files in the Changes view with Keep and Keep All; Roll Back All leaves them alone.
- Agents: sent messages show simple Markdown.
- Agents: "Review edits in the editor" also works in the modes that approve everything.
- Agents: files in Claude Code worktrees have short names in tool rows.
Fixed
- Agents: rolling back keeps files you saved in the IDE and warns before discarding another task's edits.
- Agents: queued messages wait after Stop, and a message that could not be sent returns to the composer.
- Agents: a task's notification closes once you read or answer it.
- Agents: quick changes of a session's MCP, skill and memory settings no longer overwrite each other, and lists of the previous project are not shown in the next one.
- Agents: AGENTS.md and Hermes's config.yaml stay whole when writing them fails.
- Agents: lines of an undone refactoring are no longer shown as the agent's.
- Agents: task files stay small in projects with many untracked files.
- Agents: Qoder shows whether it is signed in, CodeBuddy lets you choose the sign-in site, Codex's Ask mode is described correctly, and npm no longer starts in its own folder.
- Agents: a turn cancelled before its prompt was sent is handled correctly.
