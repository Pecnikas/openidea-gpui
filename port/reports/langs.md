REPORT, lane langs (PHP, Composer, JS, Vue, web, YAML, XML, Rust, Go, LSP client)

BRANCH: `w6/langs`, head `4b33ac6999`, pushed, tree clean. Contains origin/main 74423a290a (merged without conflicts). Ready to merge.
51 upstream commits = 37 done + 3 already here + 11 skipped + 0 unfinished.

## Done (37)
PHP
- 7a688d3813 value returned from a `void` function: inspection and fixes (off by default, as upstream)
- accee5142d `switch` becomes `match`
- cc5c4f8108 calls newer PHP spells shorter (e.g. strpos to str_contains)
- 924e7a3f7f `::class`, type casts, combined assignments
- 4f85d44eba function aliases, short ternaries, redundant casts
- 3355c7b8d0 static closure, nullsafe, first-class callable, implode order
- 45c27532cc context actions for else-if, nested if, comparisons
- 541da0edf8 context actions for braces, splitting a declaration, strict_types
- ec5e82c62b Add PHPDoc / Update PHPDoc
- e0f3400691 `/**` + Space above a variable gives `/** @var */`
- f9b144eff0 the whole destructuring is converted from a nested list
JavaScript, Vue, Angular
- 43a313eca6 duplicate branches in regular expressions
- 06d3c502ba renaming one side of an object shorthand leaves the other
- f6e8aec703 Angular rename reaches template usages the server leaves out
- a28226f90c Vue's TypeScript plugin is found beside the selected Node.js
- 65e0ab3d72 template types work on Auto with an older TypeScript
- 630bedfb08 template handlers stay typed when setup spreads toRefs
- ae4fc714d7 JSDoc tags coloured in component scripts (the script colours were already here)
Rust, Go, XML, YAML, JSON
- 0427e8fc6d features of Cargo dependencies complete and open
- 4ad3ae65c2 Go External Libraries follow the project's toolchain
- 3d92cb0306 Liquibase changelogs checked against a bundled schema
- 4c9d203cf9 JSONL/NDJSON are line-delimited JSON
- f2ffefe334 document markers quoted when expanding root mappings
- fe4eaae935 doubled apostrophes in keys decoded
- 22f07f2ed1 escapes in double-quoted keys decoded
- 7d85f37f22 trailing colons in recursive alias names kept
Language server client
- 178946602b documents refreshed on save and window focus (Godot)
- 7f24114ce9 a stopped server can exit by itself
- 074e27809f a hung server is treated as a crash and restarted
- 7dd55c60f6 ESLint checks committed text under the file's own path
- 98d3e8c1d7, 5bdd2ea1ba, e224d919be, 56229d599a, bb9ce58ae9, 7d702324a1, 5d8a665b17 less work for completion, injections, semantic tokens, URIs, requests, diagnostics, notebooks. No before/after numbers were measured.
Own additions: a preview with a checkbox per change for renames that may be incomplete; Maven/Gradle builds inside a `src` folder are found (your `nested_builds` finding).

## Already here (3)
- ae78739023 the import popup does not parse the file
- 1905e0293d inspection counts are kept, not recounted
- 624a197fee the light bulb has no diagnostics scan per fix

## Skipped (11)
- 18294a8abe, c0c7d9c17d reconnecting in the browser version; there is none here
- 80edac3ea3 no list of installed browsers here
- a0e7ddec47 that scan only runs after `{` in a Python string here
- e870217a2b, f2a8c00716 the composer is plain text; the code fence is visible and typeable
- 9b7c8bc958, 3024eec53d they fix pasting dotted YAML keys, a feature never ported (7057f67e6c); decision 2
- 36e206b0bb web-ls; decision 1
- e60dfa5d02, 1f91d06a46 upstream end-to-end tests only

## Unfinished
None.

## Decisions
1. web-ls as a second server for web languages needs a page to choose and install built-in servers. Recommend: leave out until such a page exists.
2. Pasting `a.b.c: x` into YAML as nested keys changes what paste does. Recommend: add later with a setting, together with 9b7c8bc958 and 3024eec53d.
3. CHANGED DEFAULT, already on the branch: a rename that may be incomplete now opens a preview; before, it was applied at once and noted afterwards. Recommend: keep, because an incomplete list must not pass for a complete one. To take it out, revert 149221aa07 plus its test in e20e42af2c (I have not tried that revert).

Deliberate differences from upstream: closures calling `parent::`/`self::` are not offered as static; braces stay where an outer `else` would bind to the inner `if`; a chained assignment whose first target has side effects is not split; multi-line strings are kept rather than refused; PHP `/**` + Enter also writes a stub.

## Tests
On the final merged head:
- `cargo fmt --all --check`: ok
- `cargo clippy --locked --workspace --all-targets -- -D warnings`: exit 0
- `cargo-test-each.sh ide-language ide-jsonrpc ide-lsp ide-syntax ide-sdk ide-host`: 181 × "test result: ok", exit 1 from 2 failures, both on your container list: go_vet `cancelling_kills_the_running_go…` (8 passed, 1 failed) and plugins `vcs_remotes_clipboard_and_open_url` (269 passed, 1 failed). Largest: ide-host unit 1501 passed, ide-language 786, ide-sdk 532, ide-lsp unit 397, mock_server 375.
- ide-gpui, alone, 3 times each: django 12 passed, agent_review 8 passed, debug `attach_to_process` 2 passed.
Before the merge, on c79a47a044 (the merge changes no file in crates/ide-gpui, but does change ide-build/ide-host/ide-run Java code):
- `cargo-test-each.sh … ide-gpui`, every suite except `everything`: 234 × ok, exit 1 from 6 failing tests in 5 targets:
  - `keeps_old_when_the_rename_fails`, `the_gradle_jvms_get_the_agent_alone`: your container list (lib: 2294 passed, 2 failed).
  - `gradle_init_scripts`: Maven Central answers 429. Failed again 3 of 3 on the merged head, so it has NOT passed here.
  - debug `attach_to_process_lists…`: passed when rerun without CARGO_PROFILE_DEV_DEBUG=0 in the environment; the vcs lane saw the same.
  - agent_review `the_changed_words_follow_the_theme`: failed once, then passed 3 of 3 alone and 24 of 24 under load. Cause not found.
  - django `a_flask_endpoint_completes…`: flaky. Under load it failed 6 of 160 here and 2 of 160 on plain origin/main, so it also fails without this branch; the runs are too few to say whether the rate differs. Cause not found. It may turn CI red now and then.
- Real servers (`language_smoke`), before the merge: typescript, typescript_shorthand_rename, javascript, javascript_modules_and_jsx, php, rust, go: ok.
- App under Xvfb, light and dark: rename preview with the real TypeScript server and PHP problem underlines look right.

## Not verified
`ide-gpui --test everything`; macOS and Windows; real Angular, Godot and web servers; the Vue changes (older TypeScript, toRefs) and Liquibase in a real project in the app; the Alt+Enter list by eye (window tests cover it).

## To try by hand on Windows or macOS
1. TypeScript: `const name = 1; const o = { name }`, rename the variable: the property keeps its name.
2. Angular project: rename a component member used in a template. If a preview opens, untick one change, apply, and check that only that one stayed.
3. PHP 8 project: Alt+Enter on `strpos($a, $b) !== false`, on a `switch` that only returns values, and on a function (Add PHPDoc). Also in a file with CRLF line endings (Windows).
4. Vue project with Node.js chosen in settings, not on PATH (Windows: nvm-windows; macOS: Homebrew or nvm): types and completion in the template.
5. Close a project, and quit the app: no language server processes left behind (Windows Task Manager, macOS Activity Monitor).
6. Cargo.toml: completion and Go to Declaration inside `features = ["…"]` of a path dependency and a downloaded crate.
7. Go project with a `toolchain` line: External Libraries shows that version.
8. Godot, if installed: edit a script, save, switch away and back: problems refresh.

## Proposed changelog lines
- PHP: inspections with fixes for code that newer PHP spells shorter, `switch` to `match`, and values returned from `void` functions.
- PHP: context actions for else-if, nested if, comparisons, braces, declarations and strict_types; Add PHPDoc and Update PHPDoc; `/** @var` above a variable; nested `list()` converts as a whole.
- JavaScript and TypeScript: duplicate branches in regular expressions are reported; renaming one side of an object shorthand leaves the other; JSDoc tags are coloured in component scripts.
- Rename shows a preview when some usages may be missing.
- Angular: rename reaches template usages the language server leaves out.
- Vue: the TypeScript plugin is found beside the selected Node.js; template types work with older TypeScript and with `toRefs`.
- Rust: features of path, workspace, Git and downloaded dependencies complete and open in Cargo.toml.
- Go: External Libraries follow the project's toolchain.
- XML: Liquibase changelogs are checked against a bundled schema.
- YAML: keys are compared by what they say, recursive aliases work as keys, and document markers are quoted when a mapping is expanded.
- JSONL and NDJSON files are read as line-delimited JSON.
- Language servers: a hung server is restarted, a stopped one can exit by itself, Godot's problems refresh on save and focus, and ESLint checks committed text under the file's own path.
- Java: Maven and Gradle builds inside a `src` folder are found.
