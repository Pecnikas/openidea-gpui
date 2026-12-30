# Lane w6/run: report

**Branch `w6/run`, head `a3056a3d49`**, 21 commits, pushed, no PR. origin/main has 5 newer commits; a trial merge has no conflicts, but I did not build or test the merged result.
65 commits: 31 done, 4 already here, 28 skipped, 1 unfinished, 1 decision.

## Done
Fixes
- e6adc587f8: Stop works when the IDE was started with SIGINT ignored.
- 93f971fd2a, 48435f6e13: a stopped run stays until everything it started has ended, including the app in a Gradle daemon. Runs through Gradle `run`/`bootRun` now get an init script that marks the app's JVM.
- cdf3a7497d, 04188e4474: Stop in Debug also ends the Maven/Gradle run, shows "Stopping…", a second Stop kills; Debug again waits for the previous program; Maven test JVMs are attached once they listen; inline watches follow their lines in files that are not open.
- d91455cfd9, 97db074709: a dead remote link is noticed in about 30 s; interactive reads have a 60 s limit.
- 4551de26d0: a proxy variable set for a program replaces the manual proxy in upper and lower case. Adapted: without the local forwarder.
- 3c0af341cb: Ctrl+C reaches Windows terminal runs.
- 46be634069: Java exception breakpoints with java-analyzer.
- 853f7065d1: Maven package tests include subpackages.
- 8a3bad854b, 72676bb95c, ac86c97273: terminal links broken across rows; Git Bash busy marks; black in Windows 10 PowerShell.
- 72c768bc61: check for the lcov exporter.
- 8337cf872d, 7db143f220: Kotlin mirror path on Windows; hot swap JDK note.
- Own finding: Application configurations had no class icon.

Features
- 9b5fde4de3: warning before overwriting a remote file that changed (off by default).
- 02429ff8c5, b9ef2fe529, 03f3ff744f, bc81e538b7, d97407b61c: Go package labels; jump to a passed JVM test; `<Click to see difference>` in test output; module suffix for same-named configurations; tool icons for test configurations.
- 1e3fc05e48: main class suggestions.
- 3d33bb55bd: PowerShell completion.
- 9b69f27cb6, 91d2646eae: Flask/FastAPI factories and Poetry scripts.
- d4102a4730: Podman.
- 2bd016ccde: build id in `openidea-server --version`, inside the existing line, because upstream's second line would break this app's protocol check.
- 0a996afefe, 74c4dc2ccb: remembers debugpy; perf output is streamed.

## Already here
327978efb3, aa1c5f6d9f, 824407781d, d38c2b02e6

## Skipped
- The part it changes is not in this app: 9ae34e3c0e (registry UI), 1e763b408d (conda activation), 59f6e4d6e2 (plugin log tabs), 7457bf0859 0463e00c2c 292344f4c7 (Tomcat configurations), 5795b10f28 c23946b2ac (run configurations/ports in Services), 0385f21a8b (JS event/request breakpoints), 0c2b98615e (PHP debugging), 34e3f74b0c (string View popup).
- b13586c301: elevated runs, not wanted. c74dea7e82: interpreter search already runs in the background; a 5 s cache would be optional.
- 95ff017278 (upstream e2e test), eb4ec5d946 (phone app docs), e0e2156a17 (web-view IME).
- React/web rendering and performance: 37dd2de15d 73d37b0101 b2d17ada63 0733fee16a 4a97443a07 6a9a243702 99454c6bbf b36bc765d3 57ecd7da64 1178243b54 44ec6227f5 70464f1c3f.

## Unfinished
- ffbc08487c, global and project deployment servers together. It changes saved settings and which server automatic upload goes to. Recommendation: its own session, with migration tests.

## Decision needed
- **d9a5a149b0, local proxy forwarder: not ported.** Upstream runs an HTTP proxy without a password on a random 127.0.0.1 port. It starts with the first child process when the proxy is Auto and macOS has a PAC file, and stays until the app closes. Any local process or other user of that machine could use it, and it is on by default. Recommendation: port only as an opt-in setting, or with a per-run credential, reviewed on a Mac.

## Tests (Linux)
- `cargo fmt --all --check`: ok, at the head. `cargo clippy --locked --workspace --all-targets -- -D warnings`: exit 0 at `b3b789d73e`; the only later change is one line in `ru.json`.
- `cargo-test-each.sh ide-core ide-jvm-attach ide-run ide-terminal ide-dap ide-docker ide-ssh ide-remote ide-coverage ide-profiler ide-http`: exit 1, 85 "test result: ok", 2 failures: `openssh_agent_stops_at_partial_success_and_requests_the_password` (no ssh-agent here) and `missing_non_directory_and_unwritable_targets_are_clear` (runs as root). Neither is on the brief's list; the causes are my reading, I did not run them on main.
- `cargo-test-each.sh ide-host`: exit 1, 159 ok, 2 failures, both on the brief's list: `cancelling_kills_the_running_go…`, `vcs_remotes_clipboard_and_open_url`.
- `cargo-test-each.sh --alone ide-gpui:everything --skips .github/linux-test-skips.txt ide-gpui`: **did not finish as one run.** It hit my 2 h limit at `svn`, with 198 ok. I ran `svn` and the 29 targets after it one by one with the same skips: all exit 0. `everything` was left out as instructed.
- ide-gpui failures in the first part:
  - `catalog_is_complete_for_message_parameters` ("2296 passed; 2 failed"): **my bug**, the Russian text for "Stopping…" was never found. Fixed in `a3056a3d49`; reran only `locale::`: "6 passed; 0 failed". The full `--lib` was not rerun.
  - `keeps_old_when_the_rename_fails`: on the brief's list (root).
  - `attach_to_process_lists_filters_and_stops…`: my build settings turned off debug info for the program it compiles. With them unset: "2 passed; 0 failed".
  - 11 others in intel, lens, platform_cases, rust_generate, rust_linter, rust_macros, semantic: need rust-analyzer, not installed here.
- `env_files_of_mixed_formats…` (ide-run) failed once under heavy load, then passed 3 of 3 alone and in the full run. Possibly flaky; cause not found.
- Real Gradle 8.14.9 by hand: the app's JVM carries the marker and outlived the interrupted client by about 3 s, so the bug is real.
- Looked at in the app, light and dark: configuration chooser, Go test tree, Run/Debug Configurations with class suggestions, Deployment Configuration.

## Not verified
- Nothing ran on Windows or macOS. That covers Ctrl+C in terminal runs, Git Bash marks, PowerShell colour and completion, and the Kotlin path.
- Not tried with the real thing: Podman, a dead SSH host, SFTP (the docker tests skip themselves), java-analyzer/jdtls.
- `<Click to see difference>` only by test; the class icon fix was not looked at in the app.
- The 10 lldb-dap debug tests on the Linux skip list fail here, so they need the macOS job.

## Proposed changelog lines
Added
- Podman works in place of Docker.
- Main class suggestions in Application configurations.
- Command completion in PowerShell terminals.
- Run configurations for Flask and FastAPI app factories and Poetry scripts.
- Optional warning before an upload overwrites a remote file that has changed.
- `<Click to see difference>` in test output, jump to a passed JVM test, clearer names and icons for test configurations.

Fixed
- Stop ends everything a run started, including apps started through Gradle and Maven, in Run and in Debug.
- A lost remote connection is noticed in about 30 seconds instead of hanging the window.
- Inline watches follow their lines in files that are not open.
- Proxy variables set for a program take the place of the manual proxy.
- Java exception breakpoints with java-analyzer.
- Maven package tests include subpackages.
- Terminal links that wrap over several rows open correctly.
- Windows: Ctrl+C in terminal runs, Git Bash busy state, black text in PowerShell on Windows 10.
