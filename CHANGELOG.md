# Changelog

Each release's section here becomes its notes on the GitHub Releases page (`.github/workflows/release.yml` takes the section whose heading names the tag's version). Versions are those of `crates/ide-gpui/Cargo.toml`.

## [Unreleased]

### Added

- Releases are built by GitHub Actions instead of on a local machine: the macOS arm64 DMG as before, and a Linux x86_64 tarball (binary, desktop entry, icon and an `install.sh` for `~/.local`), each with a `.sha256` file.
- The app builds on Linux. On Linux it keeps its settings in `~/.config/io.github.pecnikas.openidea-gpui` and its data in `~/.local/share/io.github.pecnikas.openidea-gpui` (or under `$XDG_CONFIG_HOME` and `$XDG_DATA_HOME`), and its windows carry the app id `io.github.pecnikas.openidea-gpui`, so desktops match them to the desktop entry. The Linux build is compiled and its tests run in CI; it has not been tried on a Linux desktop yet.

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

[Unreleased]: https://github.com/Pecnikas/openidea-gpui/compare/v0.1.1...HEAD
[0.1.1]: https://github.com/Pecnikas/openidea-gpui/releases/tag/v0.1.1
[0.1.0]: https://github.com/Pecnikas/openidea-gpui/releases/tag/v0.1.0
