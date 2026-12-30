Final report: fix/platform-tests is ready to merge, head b99c2bc865cfd044a648aac02c888cca3ef1f87e. It already contains origin/main 74423a290, so no merge was needed. Every test on the nightly list has passed on its real runner. There has been no full platform-tests run on this head; yours will be the first.

CORRECTION to my earlier message: there are two real bugs a Mac user can meet around the six macOS failures, not one. The second is Go to Declaration (item 1 below).

APP BUGS FIXED
All systems:
1. Go to Declaration (Cmd+B / Ctrl+B) right after typing or completing often did nothing in Django and Jinja templates, on Django/Flask names in Python, and in Ruby and Cucumber files. The answer was dropped when the typed text reached the host. b99c2bc86. New test on Linux: 26 of 40 rounds failed before, 0 of 40 after. macOS run 52810880769, 5 of 5.
2. Python: Ctrl+Space pressed again before the first list has arrived left out the project's names. 0a7d64a53. New test fails without the fix. macOS 52805662678, Windows 52792523711.
3. F4 right after typing in the usages preview put the caret on the wrong line. bbbaf1592. New test fails without the fix. Windows 52798411133, 5 of 5.
4. A logged class in the run console got no link if the pointer reached it while the project was still being indexed. f12f86cd5. With indexing slowed by 3 s the old code gives the nightly's failure, the new code passes. Windows 52795453165, 5 of 5.
Windows only:
5. The debugger's Stop sent a Ctrl+C that the program ignored if the IDE itself had been started with Ctrl+C disabled. db90e9de5. The runner covers the shared console helper; the added call where the debugger starts has no test of its own.
6. Paths of library files mixed / and \. 7199dd995, Windows 52801603704.

EACH NIGHTLY FAILURE
macOS
- a_constant_of_the_settings..., a_flask_endpoint..., a_macro_of_an_imported_jinja_template..., go_to_declaration_opens_the_template...: test. Ctrl+B is not bound on macOS. c8ca09de4; the waits also run the clock now, 0a23aa710. App bug 1 turned up behind them. Green: 52795449975, 52805662678, 52810880769.
- a_folder_a_setting_names...: test. Ctrl+A goes to the start of the line on macOS. c8ca09de4. Green: 52795449975.
- completion_asked_for_again...: app bug 2, and the test's clock stood still, 01a21f515. Which of the two hit the nightly cannot be told from its log. Green: 52795449975, 52805662678.
- The /var symlink was not the cause; the Django/Jinja tests also pass on Linux behind a symlink.
- macOS workspace job: cut off at 150 minutes. It now has 240, like the other macOS jobs, 918e7b6ce.
Windows
- generate_commit_message...: test. The settings page opened before the provider was saved. 5230db697, green 52792523711.
- a_silent_inspection..., a_docstring_section...: test. The clock stood still. 6342354ea, green 52792523711.
- build_apk...: test. The project had no gradlew.bat. 764bbc7a0, green 52792523711.
- the_preview_edits...: app bug 3. a_logged_class...: app bug 4.
- finds_files_of_library_folders: app bug 6, plus a test error, 6ede65f5c. Green: 52801603704, 4 of 4.
- linked_projects_of_any_kind...: test, compared \ with /. 60a61383b, green 52801603704.
- a_background_command...: test, /tmp/... is not absolute on Windows. 60a61383b, green 52801603704.
- counters_end...: test. The program lived 4 s, less than the tool may need to attach. It now ends once its counters were seen; its upper bound went from 4 to 15 s. 7cf9d117b, green 52792527581. The old version also passed 3 of 3 in my baseline, so the cause is the likely one, not a proven one.
- console_child, debugger_stop...: the inherited setting of app bug 5. db90e9de5, green 52792527581.
Run 52792523711 is red as a whole and 52792527581 too, because of the flaky tests and the library test below, which later commits fixed.

FLAKY TESTS FOUND ON THE WAY, FIXED
- fish_answers_for_the_typed_line: two tests shared a terminal. 45511ba3f, macOS 52798408166, 5 of 5.
- results_follow_the_edits...: replaced before the host had the text. 7af1313eb, Windows 52798411133.
- stop_ends_the_opencode_children...: cancelled before the user was told. 35d5119e6, Windows 52801603704.

LINUX CHECKS
fmt and clippy --workspace --all-targets -D warnings pass; clippy ran again on the four crates changed last. Full suites of ide-run, ide-dap, ide-terminal, ide-agent and ide-host: only the three failures the brief lists for this kind of container. For ide-gpui I ran only the test files near the changes, not the whole crate.

OPEN
- the_interpreter_settings_of_the_packages_open_the_settings_file (python.rs) is flaky on Linux under load, 3 of 40. The Packages panel seems to load twice and shows no button in between. Not fixed.
- a_marked_jvm_object_shows_its_label... (debug.rs) failed once under load, then passed 3 of 3 alone. Not looked into.
- Three lldb tests fail in my container; all three are in linux-test-skips.txt.
- Never run on macOS yet: ide-vcs blame_cache, blame_ignore, block_history, lfs_image, lfs_pull, log_lock, log_projection, log_shape, submodule_update, and the doctests of the last eight packages. Whether 240 minutes are enough is also unproven.
- Run 52471736989 ("green before") ran only chosen targets, so it is no baseline.
- For your runs: a target list over roughly 400 characters makes the dispatch fail at once without a job, and a macOS job can end as "cancelled" because no runner was free (52792515504).

TO TRY BY HAND, WINDOWS
1. Debug a console program, press Stop: it ends cleanly and its Ctrl+C handler runs. Also with the IDE started from a terminal.
2. Run console: open a Java project and at once hover a logged class such as "INFO c.a.OrderService"; it becomes a link and a click opens the class.
3. Find Usages, type a new line in the preview, press F4 at once: the caret is on the same line in the tab.
4. Search Everywhere, Files with non-project items: open a library file and look at the path shown.
5. Android project: Build APK uses gradlew.bat and the notification names the APK.
6. Settings, Commit: add a model provider, choose it, generate a commit message.
7. Replace in Files right after editing one of the files.

TO TRY BY HAND, MAC
1. Django or Jinja template: type something, then Cmd+B at once on a template name, a url name, a macro. Also Ruby and Cucumber.
2. Python: type the start of a class of the project, Ctrl+Space twice quickly: the class is listed and its import is added. macOS may use Ctrl+Space for switching the input source.
3. Items 2, 3 and 7 of the Windows list.
4. Terminal with fish: completion of paths and branches.
5. Plugin settings with a folder: Cmd+A, type another folder, Apply: it asks before the plugin may read it.
6. Open a project through a symlinked folder, then try completion and Cmd+B.

CHANGELOG LINES
- Go to Declaration works right after typing in Django, Jinja, Ruby and Cucumber files.
- Python: a quick second Ctrl+Space lists the project's names.
- F4 in the usages preview keeps the caret's line.
- Logged classes become links in the run console also while the project is still being indexed.
- Windows: Stop in the debugger reaches console programs also when the IDE was started with Ctrl+C disabled.

PR TITLE AND DESCRIPTION, in case you still want them
Title: fix: repair the Windows and macOS test failures and the app bugs behind them
What and why: The nightly tests on Windows and macOS were red since #673. Six causes were bugs in the app, most of them races right after typing; the rest were tests that assumed Linux keys and paths, or waited with a stopped clock.
How it was verified: new tests that fail without the fix for Go to Declaration, Python completion and F4; the runs named above on real Windows and macOS runners. No visible change to layout or colours.
Review focus: lsp.rs (Provider::definitions, completing_at) and search.rs (open_from_preview).
