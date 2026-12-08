# Changelog

Each release's section here becomes its notes on the GitHub Releases page (`.github/workflows/release.yml` takes the section whose heading names the tag's version). Versions are those of `crates/ide-gpui/Cargo.toml`.

## [Unreleased]

## [0.2.0] - 2026-12-08

Language support, Git and GitLab, Settings, mobile and C/C++ tooling for the native app. This release also removes the old Tauri app and web frontend from the repository.

### Languages

- Rust and Cargo: Rust expressions under lldb-dap, rebuild over a running debuggee, a Cargo run form, nextest, doctests and benches (#186).
- Go: test and benchmark gutter, go.mod actions, Delve goroutines, remote and core-dump debugging, gopls assists (#203).
- Kotlin and Gradle: Gradle tool window, dependency analyzer, build script assists, Go to Test, Kotest, Kotlin Multiplatform and exception breakpoints (#204).
- Python: interpreter in the status bar, runs and tests, debugpy, environments, packages, console, plots, intentions and New Python Project (#205).
- TypeScript: TSX, code intelligence through vtsls, `tsc` project errors and running `.ts` files (#208).
- YAML: schemas, navigation, Structure, Helm and a schema widget (#210).
- Ruby: code intelligence, tests, debugging, Bundler, Rails navigation and the IRB console (#312).
- Swift packages: sourcekit-lsp, gutter runs and test tree, debugging, build, dependencies, SwiftLint and coverage (#313).

### Git and GitLab

- Git and GitHub: remotes, tags, annotate, accounts, clone, share, worktrees, patches, rebase plan, submodules, directory and image diff, Actions and pull requests (#131).
- GitLab: accounts, clone, share, merge requests, pipelines, references and snippets (#209).

### Settings

- A Settings window (Cmd+, / Ctrl+Alt+S) with a page tree, search, Global and This project scopes, and Reset, Cancel, Apply and OK (#207).

### Workbench

- New themes (Solarized Light and Dark, High Contrast, red-green vision adjustment), rainbow brackets, memory indicator, background image, view modes, toolbar dialog and Vim support (#211).
- Rerun while a configuration is starting, single instance per data directory, recovered files that are gone from disk, Problems and double Shift (#206).

### Integrations

- Project trust, What's New, Run Anything, scratch files, HTTP client, database, Docker, MCP, templates, deployment, notebooks and plugins (#202).

### AI agents

- The Agent window gains a conversation view and a task list (#311).
- Automations and session schedules in the Agent window (#351).

### Mobile

- Logcat tool window, Android emulators, run and debug on a device, and the iOS Simulator log (#315).

### C and C++

- CMake, Make and Meson projects, clangd, tests, debugging and memory checks (#356).

### Fixes

- Go, YAML, TypeScript, Python, Kotlin and Gradle: fixed crashes on non-ASCII text, wrong targets for dependency updates, Go to Test, golangci-lint and pprof, run and debug configurations with program arguments and working directories, the Python console, intentions and packages, ktlint, inspections and the thread dump (#338, #339, #340, #341, #352, #353, #354, #355).
- Rust: Debug from the Cargo window and gutter, Cargo window reload, completion sources, debugging nextest and toolchain test configs, the stop-running-binary prompt, RUST_BACKTRACE, debugger views per session, native watchpoints, JVM attach and late auto-imports (#366, #373, #375).
- Git, GitHub and GitLab: Share, remotes, push, directory compare, image diff, pull requests, Create and Apply Patch, rebase plan, rebase and merge abort, Apply Suggestion, accounts and merge request titles (#362, #365, #367).
- Settings and Workbench: settings sync, project scope, keymap, list fields, editor font size, Vim engine, Presentation mode, toolbar dialog and dialogs in Zen modes (#359, #363).
- Integrations: database, MCP and trust dialogs, deployment secrets, plugin consent, workspace, notebooks, Run Anything and Remote Host (#357, #358).
- Single instance, recovered files, Save As, encodings and macOS signing entitlements (#364).
- Swift: with Swift 6.3 and later, Build no longer lists the build tool's "failed with a nonzero exit code" and "Build failed" lines as errors of their own next to the compiler's errors.

### Removed

- The old Tauri desktop app, its web frontend and the crates only it used. The native GPUI app is the only app this repository ships (#377).

### Build and release

- Releases are built by GitHub Actions instead of on a local machine: the macOS arm64 DMG as before, and a Linux x86_64 tarball (binary, desktop entry, icon and an `install.sh` for `~/.local`), each with a `.sha256` file (#314).
- The app builds on Linux. On Linux it keeps its settings in `~/.config/io.github.pecnikas.openidea-gpui` and its data in `~/.local/share/io.github.pecnikas.openidea-gpui` (or under `$XDG_CONFIG_HOME` and `$XDG_DATA_HOME`), and its windows carry the app id `io.github.pecnikas.openidea-gpui`, so desktops match them to the desktop entry. The Linux build is compiled and its tests run in CI; it has not been tried on a Linux desktop yet (#314).
- CI moves to `macos-15`, runs the Subversion and remaining workspace tests, and a release reuses an existing draft (#317).
- GitHub Actions dependencies updated (#316).

## [0.1.1] - 2026-12-07

Small follow-up to 0.1.0.

### Changed

- The app now names itself OpenIDEA GPUI on the welcome screen, in window titles and in the macOS app menu.
- New app identity `io.github.pecnikas.openidea-gpui` (bundle id and settings folder). On the first start, 0.1.1 moves the 0.1.0 folder `~/Library/Application Support/ai.l0ng.openidea.gpui` to `~/Library/Application Support/io.github.pecnikas.openidea-gpui`, so settings, recent projects, local history and bookmarks carry over. The official OpenIDEA app's folder is never touched.
- Python tools installed into the old folder (ruff, the Python language servers) are reinstalled on demand, because their venvs pointed at the old path.

### Upgrading from 0.1.0

- Quit 0.1.0 before the first start of 0.1.1.
- macOS sees 0.1.1 as a new app: privacy prompts and saved window state start fresh, and the first start reads the login shell PATH once more.

Tested on macOS 27.2.1 (Apple Silicon).

## [0.1.0] - 2026-12-07

First release of OpenIDEA GPUI, an unofficial native front end for OpenIDEA, drawn with GPUI instead of a WebView. It reuses OpenIDEA's Rust backend crates, with some changes for Java, Kotlin and Gradle, so editing, language servers, debugging, git and search come from the official app. This is not a release of the OpenIDEA project.

### Highlights

- Native window, no WebView: GPU-drawn editor, tool windows, popups and dialogs.
- Rust, Go, Kotlin and Java support, including Gradle multi-module projects.
- Side-by-side diff viewer with hunk staging, Commit window with Shelf and Stash, Git Log, inline blame.
- Debugger with breakpoints dialog and session tabs, run configurations, test tree, terminal with splits and find.
- Search Everywhere, Find in Files, Structure, Bookmarks, TODO, Problems.
- Several project windows in one process; unsaved files are recovered after a crash.
- Own settings folder (`~/Library/Application Support/ai.l0ng.openidea.gpui`), so it runs next to the official OpenIDEA without sharing its state.

### Parity with the WebView version

Tracked in a matrix of 171 rows, each one a visible element or behaviour of the WebView app.

- Core rows (134): 128 seen working on screen in the release build.
- All rows (171): 163 done, 8 partial.
- The other 6 core rows are partial: they need a check by hand and have not had one yet: multiple carets with held modifiers (Alt+Shift+click, rectangular selection by mouse), tab-list type-ahead, mouse buttons 4/5 and swipe for Back/Forward, double Shift, speed search in the tree, GitHub checks in Git Log.

### Known limits

- Tested on macOS 27.2.1 (Apple Silicon) only.
- Not notarized, ad-hoc signed.
- Rust debugging through lldb-dap uses C syntax for conditions and expressions.
- Run on a running configuration opens a second tab.
- No settings window, plugins, databases, Docker, notebooks or remote development in this version.
- Refactorings beyond rename and Local History are included but were outside the parity matrix and are not checked on screen.

### Credits

Based on OpenIDEA by l0ng-ai (Apache-2.0), built on GPUI from Zed and gpui-component by Longbridge (both Apache-2.0). Not affiliated with or endorsed by the OpenIDEA authors. See NOTICE and THIRD_PARTY_LICENSES.md.

[Unreleased]: https://github.com/Pecnikas/openidea-gpui/compare/v0.2.0...HEAD
[0.2.0]: https://github.com/Pecnikas/openidea-gpui/releases/tag/v0.2.0
[0.1.1]: https://github.com/Pecnikas/openidea-gpui/releases/tag/v0.1.1
[0.1.0]: https://github.com/Pecnikas/openidea-gpui/releases/tag/v0.1.0
