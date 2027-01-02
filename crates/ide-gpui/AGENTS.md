# The app: rules for what users see

Read `DESIGN.md` (colours, type, layout, components) and `PRODUCT.md` (users, principles, accessibility) at the root
before a visible change. It must look and behave like the rest of the IDE.

- Build from the existing views and the `gpui-kit` widgets. No one-off control, colour or spacing where one exists.
- Colours and metrics come from `src/ui/theme.rs`, icons from `src/ui/icons`. No literals in views, no emoji.
- Everything a user can invoke is an action with a stable id (`src/edit/actions.rs`); default shortcuts are in `src/shell/keymap.rs`.
- The same action has the same name, place and shortcut in every view. Follow what users of this kind of IDE know.
- All of it works from the keyboard. Focus is visible and lands somewhere sensible when a popup or dialog closes.
  Icon-only buttons have a tooltip.
- Check both themes, Islands Light and Islands Dark, and narrow sizes: the Commit tool window at its default width, a
  small window.
- Features for agents and MCP are restrained, predictable and reversible.
- A window can show a project on another machine, which has no `Project` here: call a command of `ide_host::ops`, take
  the folder from `Host::project_root`, and hide what cannot work there or say so (`backend::project_here`). Nor is its
  disk this one's: a feature for such windows gets a line in `a_project_at_a_path_that_only_the_other_machine_has`
  (`tests/tools/remote.rs`); the tests beside it cannot see a wrong read.
- A new layout or navigation, or a changed default, needs a maintainer's decision first (`needs-decision`).

The unit tests of this crate need about 11 GB to compile. Build them by themselves (`cargo test -p ide-gpui --lib`): a plain
`cargo test -p ide-gpui` compiles the library and its unit tests at the same time. Prefer a test in `tests/`. Each
folder there is one test binary, its `main.rs` names the files, and `tests/areas.txt` says which folders of `src/` it is
for. Run one file, or one test of it:
`xvfb-run cargo nextest run -p ide-gpui --test <folder> <file>::<name>` (without `xvfb-run` on macOS and Windows). Not
with `cargo test`: the tests of a binary need a process each.

Two shapes cost minutes of build time here and in `ide-host`. A state struct that many futures hold keeps its fields
behind `Sealed` (`crates/ide-host/src/sealed.rs` says why and how to measure it). A generic function that spawns boxes
the future first and spawns it from a function that isn't generic, as `Backend::call` does.

## Where a module goes

`src/` has one folder per feature area; `src/<area>.rs` says what the area holds and lists its modules. A new module
goes into the folder of its feature, not into `src/` itself, and a folder that grows past about 15 files gets a
sub-folder. A path is `crate::<area>[::<group>]::<module>`.

- `app`: the process and its project session (locale, session, recovery, single instance, start-up). `backend.rs`,
  the bridge to the host, lies in `src/` itself.
- `ui`: what every feature shares: theme, icons, dialogs, prompts, popups, pick lists.
- `shell`: the window around the editors: workspace, menus, keymap, title bar, status bar.
- `config`: settings, their pages and sync.
- `edit`: the editor tab and editing commands; `typing` (smart keys), `snippets` (templates), `paint` (highlighting
  and decorations).
- `code`: code intelligence for all languages: LSP client, hints, documentation; `analysis` (inspections, context
  actions), `refactor`.
- `navigate`: Search Everywhere, Find in Files, hierarchy, structure, bookmarks, TODO.
- `project`: the Project view, module roots, new files and projects.
- `vcs`: Git, the diff viewer, GitHub and GitLab.
- `exec`: run configurations, gutter targets, launch, build, console links, coverage, profiler.
- `testing`: the test results tree, comparison, import and export.
- `debugger`: debug sessions and breakpoints.
- `terminal`, `database`, `http` (HTTP Client, Endpoints), `infra` (remote projects, deployment, Docker).
- `ai`: the agent tool window and MCP confirmations. `plugins`: the plugin host and its views.
- `lang/<ecosystem>`: what serves one language or ecosystem: `rust`, `go`, `py`, `jvm` (`java`, `kotlin`, `build`),
  `mobile`, `dotnet`, `web`, `native`, `ruby`, `php`, `config`, `json`, `markup`.
