# OpenIDEA GPUI: guide for contributors and coding agents

A desktop IDE in Rust. The app is `crates/ide-gpui` (binary `openidea-gpui`), drawn with GPUI; the other `crates/ide-*`
are the backend, one domain each.

## Start

1. Run `.githooks/setup.sh` once per clone: it sets the Git hooks and the author of your commits.
2. Read the issue with its comments. Reproduce the problem, or write the failing test, before you change code.
3. Find code with a search, not from a list of paths: files move. A module says what it is for at its top.
4. Before you change `crates/ide-gpui`, read [`crates/ide-gpui/AGENTS.md`](crates/ide-gpui/AGENTS.md).
5. Before you open or update a pull request, follow [`.agents/skills/pr/SKILL.md`](.agents/skills/pr/SKILL.md).

## Where things are

- `crates/ide-core` has the shared types. Crates use each other's public API, never internals.
- `crates/ide-host` has the operations that the app and the remote server (`openidea-server`) share, and the
  `openidea-plugin` CLI.
- `languages/<id>.toml` defines a language: detection, comments, language server, debugger.
- `sdk/`, `wit/`, `plugins/`: plugin SDK, interfaces, plugins. Start at `plugins/README.md`.
- `toolkits/<language>/<module>`: helpers checked in as built jars. The module's README or `build.py` rebuilds them.
  `toolkits/unity/editor` is the source of the Unity package that the IDE puts into projects.
- `fixtures/`: sample projects for tests. `testenv/`: containers for the tests that need real tools.
- `docs/en/contribute/`: architecture, code style and testing in depth.
- `vendor/`, `fixtures/`, `docs/zh/` and generated files: leave them alone unless they are the task.

## Build and test

Memory and disk are the limits. rustc needs about 11 GB for the unit tests of `ide-gpui` and 5.5 GB for those of
`ide-host`. One linked test binary is about 1 GB, and there are about 200.

- Build what you need: `cargo check -p <crate>`, then `cargo test -p <crate> --test <file> <name>` or `--lib <name>`.
- The tests of `ide-gpui` and `ide-host` are one binary for each folder of `tests/`, and a file is a module of it:
  `cargo nextest run -p <crate> --test <folder> <file>::<name>`. Always with nextest, which gives each test a process:
  under `cargo test` they change each other's environment. `.github/scripts/install-nextest.sh` installs it.
- No `--workspace` tests with less than 32 GB of memory or 400 GB of free disk. Test the crates you touched and those
  that use what you changed.
- With 16 GB: `-j1` for `ide-gpui --lib`, `-j2` for `ide-host`, and one heavy build at a time.
- Keep the same `-p` set between calls: another set changes the features and rebuilds the dependencies.
- A cold build takes many minutes. Run it in the background or with a long timeout, one command per call.
- Tests that open windows need a display: `xvfb-run` on Linux.
- Run the app with `cargo run -p ide-gpui --bin openidea-gpui`. Stop only processes you started, by process id.
- Parallel work: one `git worktree` per task, each with its own `target/`.

## Code rules

- Positions are 0-based lines and **UTF-16** columns (`ide-core::text`).
- Operations return `IdeResult<T>`. Convert other errors at the edge of the crate.
- Declare a host operation once: `#[command(trust = …)]` in `ide-host::ops` and the `domain!` list of its module.
- Long work never blocks the UI thread: `spawn_blocking`, rayon or a background task, with a `CancellationToken` or a
  `RequestId`. The backend tells the UI through `EventSink`.
- No `unwrap` outside tests where input, files, the network, a child process, a lock or a race can reach it. Return the
  error, take a right default, or `let … else` with a log line. Use `expect("why it holds")` for a real invariant.
  Slicing text by a computed offset is the same kind of bug.
- Comments say why: a protocol, a limit, an issue number. Not what the code does, nor what it used to do.
- An address, limit, timeout, version or name that appears twice, or that somebody may want to change, is one named
  constant, setting or data file.
- Group modules by feature, about 15 files to a folder. Use `pub(crate)` or narrower unless another crate needs it.
- Reuse what exists before you add a helper or a dependency. Fix the cause, not the symptom.
- Moving code and changing what it does are separate commits.

## Before opening a PR

1. `cargo fmt --all --check`
2. `cargo clippy -p <crate> --all-targets -- -D warnings` for each crate you touched, once, at the end
3. The tests of those crates. After changing a `pub` item: also the crates that use it
4. UI or runtime behaviour: run the app and collect the evidence

CI checks neither formatting nor Clippy, and does not run on pull requests into `release/*`. What you ran is the evidence.

## Issues & PRs

- `CONTRIBUTING.md` has the rules; the Git hooks check them. Never skip the hooks with `--no-verify`.
- **English only** in the repository and on GitHub, whatever language you are spoken to in.
- **Commits are by the person you work for**, not by the agent. Titles are Conventional Commits: `fix(editor): …`.
- One problem per pull request. **How it was verified** holds the commands you ran and their result lines; the `pr`
  skill lists the evidence for each kind of change. Say what you did not check.
- A new layout, a changed default or an unclear requirement needs a maintainer: ask in the issue, label it
  `needs-decision`, stop.
- This project is independent of the one it was forked from: no ported changes, no links to it.
- Others work at the same time. Push to your own branch only and never force-push a shared one.

## Tools

- Context7 (MCP) has current documentation of libraries. Queries leave the machine: no code, names or secrets in them.
- The plugins `superpowers` and `ponytail` are offered, pinned. These rules come before theirs: skip brainstorming and
  written plans when the issue already says what to build, and use this repository's `pr` skill for pull requests.
