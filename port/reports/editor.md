# Editor lane: final report

**Branch `w6/editor`, head `03303d23dd`**, pushed. Contains `main` at 74423a290a. Nothing is half done.
All 70 commits of the list are below exactly once: 33 done, 10 already here, 27 skipped, 0 unfinished.

## For the release merge
- **`ui/polish` (ffab7d9e19): conflict in `editor.rs`, two places** (`git merge-tree`):
  1. Key contexts in `render`: keep my `.key_context(self.key_context())`, and add `"http" => context.add("HttpEditor")` to the `match` in `fn key_context`. Otherwise polish's Ctrl+Enter for HTTP requests is lost.
  2. Escape handler: drop the `has_card` / `moving` lines as polish does, keep my `let closed = this.close_hints();`.
  - Same behaviour: polish preselects the first row of the Surround popup. My JSON surround uses the same popup. None of its tests were run with polish merged; run `templates` after the merge.
- **PR 681 (`w5/save-and-tree`, 9740ed2168): no text conflict.** Shared files: ru.json, editor.rs, lib.rs, fake_ls.py, tests/templates.rs, docs editor.mdx, vendor/README.md, gpui-base state.rs. I do not touch the save steps. Nearest behaviour: 3f5e2c9d09 changes how `.properties` files are encoded on save (ide-vfs); try saving one with Strip Trailing Spaces on.
- I checked each branch against mine only, by text; neither merge was built.

## Done (upstream -> commit here)
- eeb017dfa1 -> 3f5e2c9d09: saving a .properties file no longer loses escaped spaces, `=`, `:`, `#`, `!`, backslashes
- 6dd199ce0e, a9c113f731, d53ccb798e, 09ad31e442, 66636b9818, f4cebb24ee -> 100dcebb12: less repeated work in parsing, file detection, folding, spelling
- 29e78b5416 -> b600cb8b00: a closing tag typed in full is not doubled (HTML, JSX, Javadoc, Svelte blocks; the Svelte test expects the natural result again)
- 80c0bf0314 -> 92bce5c9df: Jinja2 block tags get their end tag
- e305591e4b, b4f8499780 -> 0a5981a0e0: braces in Rust/Python/C# format strings and LaTeX math delimiters are paired
- 1df22735de -> ab9f99eb59: Enter in Go indents as gofmt does
- 45109edc4a -> 9c1327aeb7: MONTH, DAY, HOUR etc. in templates; dates are local, were UTC
- cb3ee4ae37 -> 3994b6fe32: a fully typed `.if` / `.for` postfix comes first
- 6af7f33fe5 -> 13b549ceba: Surround With for JSON values and properties
- cba89c818e -> b223c46455: completion opens on the server's trigger characters, and on `->` in C, C++, Objective-C, PHP
- ddc6eb1624 -> b8131247fe: switch overloads in Parameter Info (Ctrl+Up/Down, macOS Option+Up/Down, only while several are shown)
- cca1b36644 -> 35cdb37586: Page Up/Down are assignable actions; Shift+Page Up/Down select
- 457b2aca25 -> 497fad097d: option to fold method bodies, off by default; the imports option is now shown and honoured (default as before: folded)
- a864faec7a -> 380b9a8e80: EJS templates
- ae1f434c28 -> 2c85606de7: Go to Declaration on a shorthand property goes to the variable
- 2f214c62e8 -> 0ce4f5ede8: Unwrap keeps Swift code valid
- 1671e67282 -> c688aaf613: Escape closes Quick Documentation in Vim mode
- f8f81ae600, 583fe62376, 0978cc7a17 -> 4204c14011: Code Vision rows stay while scrolling; Java/Kotlin fields and constants show usages
- a22f773e08 -> 98cfc17268: inheritors are asked again once the project is indexed
- 9723a3e815 -> d1dae936c9: inspection codes follow their server's switch. Only this part: the new-projects scope and the tree of codes do not exist here
- 11777dac28, 8b28a2ce78 -> 4a65b2fc4a: Structure is not rebuilt on every caret move
- a731affcd5 -> 05853406f6: Inspect Code groups results only when they change
- 27b406ef3f, 14a214634f -> 03eac4c31b: analogous, not the same code: the text is copied on a typed key only when needed

## Already here or not needed
- f0fb08d7a8, e1e4c628ba, 9ffa18bf6a: tree-sitter parses these Go loops correctly; test added in eeb2627459
- 9eafcaa824: a 270,000-character line draws in 8 ms wrapped, 11 ms unwrapped (debug build)
- By reading the code only: 6bdcf6aa5c (style blocks are always CSS), 64f53e1989 (Enter keeps the indent), 464d23f13b (no such message), 9da31947dc (a submenu here), 92be95d4d6 (hover and definition requests are separate), bdeceb3aeb (the gutter's answer feeds the lens)

## Skipped
- No Markdown preview: 037355c4f4, 1f8a1b4239, a10f71d461, 0c15e3b7df
- Need a decision, see below: 9ced62b54b, 8ca9599a97
- No such feature or problem here: c9e279b3e3 (no separate editor/diff windows), d0aae54fbe (Code Cleanup is one file), 571957f9c4 (usages have no text filter), 2693e5e03f (tree has no problem decorations), ae9d233c64 (Python checks do not re-run on other files' saves), 1e838326f8 (implementations are not asked again on file changes), 1653f4a5f3 (no ide-pair), 0aec14f2ea (native save prompt has no filters), feb9799118 (breadcrumbs cannot be hidden)
- Web view / CodeMirror only: 378e9cf654, 2a0aa3b492, 6493e39f5c, 3540d10200, 4227ed428b, 4cf1fc8a79, b45678eae2, b66058fdbd, 6f6d07c69b, 24604e0879, 4cecf21dda, a0d591e291 (last two: tokens are already converted in the background; applying them was not measured)

## Unfinished
None.

## Decisions
1. Breadcrumb placement menu (9ced62b54b): changes layout. Recommend: not in this release, own `needs-decision` issue.
2. Position setting for Inheritors in Code Vision (8ca9599a97): no Code Vision part has a position here. Recommend: later, for all parts at once.

## Checks
On the merged head `03303d23dd`:
- `cargo fmt --all --check`: clean
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: finished, exit 0
- ide-gpui, 19 suites with the Linux skips: lib 2313 passed, 2 failed; lens 13 passed, 1 failed; debug 56 passed, 2 failed; the other 16 passed: indent 10, smartkeys 33, templates 22, completion 13, edit 34, quickdoc 8, decor 26, vim 12, settings_pages 29, settings_keymap 12, keymap_contexts 11, editor_actions 9, structure 9, inspect 3, django 12, agent_review 8
- ide-host lib 1499 passed, java_build 5 passed; ide-language lib 767 passed

On `eeb2627459`, before the merge (main brought only Maven/java-build changes); not repeated after it:
- all of ide-gpui except `everything`: 4436 passed, 19 failed
- all of ide-host: 2628 passed, 2 failed (`vcs_remotes_clipboard_and_open_url`, go_vet `cancelling_kills…`, both on the brief's list)

On the final code of these crates, before the merge: ide-core 261 + 6; ide-vfs 139, 4, 32; ide-lsp 380, 361, 4, 4, 1; ide-workspace documents 135, workspace_edits 43, file_operations 4, write_load_invariant 1, lib 397 passed, 1 failed (`a_file_cut_short_by_undo…`, root only).

The 19 ide-gpui failures:
- 2 in lib, on the brief's list
- 12 need rust-analyzer, which does not work in this container: intel 2, lens 1, platform_cases 1, rust_generate 3, rust_linter 3, rust_macros 1, semantic 1
- `gradle_init_scripts`: Maven Central answered 429
- 4 in agent_review 1, debug 2, django 1: intermittent, compared below

**Intermittent tests, also on `main`.** I repeated these suites, three at a time:

| suite | `main` green | this branch green |
|---|---|---|
| agent_review | 25 of 40 | 15 of 20 |
| django | 8 of 10 | 4 of 5 |
| debug (2 tests) | 0 of 10 | 3 of 5 |

- `the_edits_follow_the_users_typing`, `undo_waits_while_an_agent_works`, `a_flask_endpoint…`, `a_constant_of_the_settings…`, `a_marked_jvm_object…`, `attach_to_process_lists…` failed on both sides.
- `the_changed_words_follow_the_theme` failed 12 of 40 on `main`, and here in 2 of 3 separate runs.
- Seen only here, once each, both waiting for the agent's edit queue: `an_agents_edits_are_marked…` and, in an earlier run, `the_bar_and_the_keys_walk…`. Probably the same cause, not proven.
- I did not look for the causes. Expect these to turn a release CI run red at random; they need their own fix.

## Not verified
- macOS and Windows: nothing
- Real language servers (gopls, TypeScript, Java, Kotlin, clangd, rust-analyzer): overloads, trigger characters, shorthand property, inheritors and Code Vision were tested against the scripted fake server only
- In the running app I looked only at EJS colours and the overload popup (light and dark) and JSON surround (light only)
- Speed: only the Inspect Code grouping was measured (39 ms for 20,000 problems per progress event, debug build). 100dcebb12, 4a65b2fc4a and 03eac4c31b have no before/after numbers

## Try by hand
- **macOS:** Option+Up/Down switch overloads while Parameter Info shows several, and do their usual job otherwise; Shift+Page Up/Down select; `$` and `\(` in LaTeX and `{` in an f-string on a non-US layout
- **Windows:** Ctrl+Up/Down likewise; a file template with `${HOUR}` and `${DAY}` shows local time; save a .properties file with CRLF and `\u0020` or `\:`
- **Both:** type `</div>` by hand after `<div>` in HTML and JSX; Enter in a Go `switch`; scroll a Java file with Code Vision on (rows must not jump); Escape in Vim mode with Quick Documentation open; Surround With in JSON, in the dark theme too

## Proposed changelog lines
Added
- Parameter Info switches between the overloads of a call.
- EJS templates are supported.
- Surround With works on JSON values and properties.
- Jinja2 block tags get their end tag, and format-string braces and LaTeX math delimiters are paired.
- Completion opens on the trigger characters of the language server, and on `->` in C, C++, Objective-C and PHP.
- An option folds method bodies when a file opens, and folding imports can be turned off.
- Page Up and Page Down can be assigned to other keys; with Shift they select.
- Code Vision shows usages of Java and Kotlin fields and constants.
- File templates know the month, day and time.

Changed
- Enter in Go indents as gofmt does.
- A fully typed postfix keyword such as `.if` comes first in completion.
- Structure and Inspect Code do less repeated work.

Fixed
- Saving a .properties file no longer loses escaped characters.
- A closing tag typed in full is no longer doubled.
- Dates in templates are local instead of UTC.
- Code Vision rows no longer disappear and come back while scrolling, and inheritors appear once the project is indexed.
- Go to Declaration on a shorthand property goes to its variable.
- Unwrap keeps Swift code valid.
- Escape closes Quick Documentation in Vim mode.
- Turning on one inspection code of a language server no longer turns on the others.
