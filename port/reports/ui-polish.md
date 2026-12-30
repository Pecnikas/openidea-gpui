Final report, PR 682, ui/polish, head ffab7d9e1 (contains main 74423a290). I push nothing more.

A. All done
1. Button order: Cancel first, main button at the right, sorted in the shared question frame.
2. Enter / Escape: Enter presses the main button of questions with one or two buttons. Destructive questions and grants ignore Enter; Tab reaches the refusal first. Also treated as grants: Share in Go Playground, Explain shell. Not changed: three-button questions without a text field ignore Enter; the agent's permission card still answers "allow once" on Enter.
3. Commit: was already disabled with nothing ticked. New: disabled with unresolved conflicts, tooltip says why.
4. Subversion-only projects hide or disable Git's controls.
5. Generator and refactoring cards are modal dialogs. DESIGN.md corrected.
Inline forms in panels and settings pages keep their main button first, at the left.

B.
Done: 1 (not translated: the placeholders of Find in Files' fields), 2, 3, 4, 5, 6 (LSP Console uses the JSON icon), 7, 8, 9 (menus are now limited by the window, not by 16 rows), 10, 11, 12, 13 (header only; I saw the task list, Agent Settings and Import pages), 14, 15, 16, 17 (five result rows, count), 18, 19.
Left out: 20, now with the release session. Suggestion: with_generated() in tree/nesting.rs should leave out the test rules, as defaults() does.
Already fixed before: none, except the "nothing ticked" half of A3.

Pictures (sent to the user in my session): 1 Commit with conflicts, 2 button order, 3 field chooser, 4 Subversion project, 5 long menu, 6 More Tool Windows, 7 Find Action Maven, 8 Find Action GitLab Accounts, 9 Share on GitLab, 10 menu in a small window, 11 Nothing found, 12 Database, 13 Surround With (Russian), 14 Find in Files (Russian), 15 Agent panel, 16 Subversion Properties.

Checks
- Clippy --workspace -D warnings passed on e4b6bb6c9; ffab7d9e1 changes one test file only. fmt passes.
- The suites I touched pass, plus lib with the two known container failures.
- Full ide-gpui run on ffab7d9e1: not complete, 47 targets started; 2847 passed, 3 failed: keeps_old_when_the_rename_fails, the_gradle_jvms_get_the_agent_alone, attach_to_process_lists_…. I am stopping it, as you run the whole suite.
- CORRECTION on attach_to_process_lists_…: the cause is not load, as I told you. It fails when CARGO_PROFILE_DEV_DEBUG=0 / STRIP=debuginfo are set while the test runs, because the program it builds then has no debug info. Shown on the main binary: passes without them, fails with them. The set-up in the brief exports them, so expect it red in your run; unset them for that test.
- Unstable on main too: a_marked_jvm_object_… (10 of 100 main, 12 of 100 branch), a_flask_endpoint_… (5 of 300 main, 1 of 80 branch).
- CI on ffab7d9e1: four Linux jobs still running, no result yet. macOS cancelled again; I did not check the reason this time (the previous one had no runner). So there is NO macOS result for this PR.
- Between commits: only the final state was built and tested, not each commit.

Not seen in the running app, tests only: 4, 12, 15, 16, 17, 19. The comment button in a diff (18) has neither test nor picture.

To try by hand
macOS: Enter in a question with a prefilled name keeps the text; Enter on Delete, Trust and plugin questions does nothing; Cmd+Enter in an .http file; Shift+Escape in a tool window and in the terminal; Settings opened right after the start keeps the keyboard.
Windows: Ctrl+Enter in .http, Shift+Escape, a long context menu in a low window and its submenus, a Subversion project.
Both: Override Methods or Pull Members Up: scrim over the window, shortcuts dead beneath, Escape closes, a "Problems Detected" question appears above it; review a diff and hover a line: the + must not cover code; a multi-line suggestion on the last visible row; drag a breakpoint to a blank line.

Changelog: the lines are in CHANGELOG.md of the branch (8 lines under Unreleased: Editor, Search and project, Git and version control, HTTP client and databases). Not mentioned there: the Russian texts, breakpoints on blank lines, the count in Find Usages, the Agent header, the GitLab accounts button.
