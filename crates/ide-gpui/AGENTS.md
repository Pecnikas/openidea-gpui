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
- A new layout or navigation, or a changed default, needs a maintainer's decision first (`needs-decision`).

The unit tests of this crate need over 8 GB to compile. Prefer a test in `tests/`, and run one file:
`xvfb-run cargo test -p ide-gpui --test <file> <name>` (without `xvfb-run` on macOS and Windows).

## Where a module goes

`src/` has one folder per feature area (`edit`, `code`, `navigate`, `vcs`, `exec`, `debugger`, `lang/<ecosystem>`, …);
`src/<area>.rs` says in a line what the area holds and lists its modules. A new module goes into the folder of its
feature, not into `src/` itself, and a folder that grows past about 15 files gets a sub-folder.
