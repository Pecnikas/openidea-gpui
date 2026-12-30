FINAL REPORT: databases, SQL, plugins, plugin API

Branch `w6/data-plugins`, head 7187f109b3010ce7188efa7e8133332f22339b6d. It contains origin/main 74423a290a, is pushed, and the working tree is clean. A trial merge (git merge-tree) shows no text conflicts with release/0.4.0, w5/save-and-tree or ui/polish as they were at about 18:42 UTC. The merged results were not compiled.
Ready to integrate. ui.read-key does not hang (the test had to activate its window), so it stays in, and the plugin API is 1.28.0.

## DONE (32 of the 50, plus 1 left over)
Databases
- f2e1c560bc: OceanBase servers that reject SET NAMES connect.
- 410aa87d86: Manual mode stays on after a typed COMMIT or ROLLBACK.
- 7fbd7ba334: ROLLBACK TO SAVEPOINT is sent after a failed ALTER.
- 8334be53a8: long ClickHouse rows are read in linear time.
- e2752d134b, 57c86b37a1: SQL Server triggers, routines and table DDL.
- 64dbfc00b5: PostgreSQL DDL keeps collation, INHERITS, column grants and generated columns.
- b6985ea36c, 28aadb37f6, 10650d943a: PostgreSQL foreign tables are their own kind (DROP FOREIGN TABLE); separate icons for tables, views and foreign tables; database logos.
- a0deea486d: Expand Column List works on a table with a modifier clause.
- 3fda60640f: virtual foreign keys work in related rows and diagrams. They are declared in `.openidea/data-sources.toml`. There is no JOIN completion here.
- b44d0f7ce8, 7c7a8079cf: export to an Excel workbook.
- d2cb870364: View Options menu: group by prefix, natural order, table sizes.
- bcdb9e4e7f: quotes are escaped when pasting into a SQL string.
- ffee089608: stack overflow in a PostgreSQL test (test only).
Plugins
- b0d2086f65, 0c713cece7: download progress with Cancel, when the marketplace list was read, Rescan.
- edeff17f5a: a slow marketplace no longer holds up plugin events.
- c58bef39fa: icon tags are closed as they were opened.
- ec00da25a0: no document snapshots when no provider matches the language.
- 9575df1ca2: oversized completions are left out instead of cut.
Plugin API 1.28
- 5007e2de41: project.read-files.
- 41a641ef52: editor-context-changed.
- 88e65aad59: JSON argument for Find/Replace in Files.
- a94de4a120: a plugin can choose which of its MCP tools are listed.
- 581fe3919c: ui.read-key.
- 4ada7875ac: streaming file edits and Save As.
- 7db77b9f8e: action buttons on settings pages.
- fb625678c6: semantic queries reach java-analyzer library classes.
- 62fbfaa5eb: Report to Author after a plugin failure.
Left over: 7dd7701bc: options for announcing plugin updates and downloading them ahead.
Not from upstream:
- Go to DDL in the Database tree, needed to see the ported DDL fixes.
- 7187f109b3 fixes a race in my own port that could wipe "Update failed" after a Rescan.

## ALREADY HERE (5)
- c1fa4e207a: the native list already returns the picked item.
- 9250fda1e1: a self reference is already listed once each way.
- d956ad5c69: FOR already ends the FROM list (I added a test).
- 3f698a45f9: expanding a failed source already reconnects.
- bac1475678: our MySQL key query has no join.

## SKIPPED (13)
- 443ed1e59d: web test. 600d22e129: TypeScript bindings. dc919e5b54: docs catalogue. fafa81bb27: web error banner.
- 2b86ffc748: no manual-transaction UI here. 35b9235bdc: no embedded SQL in strings. 35b5662738: no SQL completion. a71b11377b: no such SQL colouring in the console. 37b05479bf: consoles are tabs, not files. 953fbbc211: data-source folders are not shown.
- 960800f92c, e69d59d7a1, f154934cb9: plugin dialogs, overlays and frames are web pages and this app has no web view. So views.reveal-at, overlay coordinates and view geometry are NOT in our API 1.28. docs/plugins/versioning says so.

## UNFINISHED
None of the listed commits.

## DECISIONS NEEDED
1. Natural order of tables (item2 before item10) is off here, on upstream. Recommend: turn it on.
2. "Announce plugin updates" is on. It is a new notice, but uses the marketplace read that already happens, so there is no extra traffic. Automatic download is off. Recommend: keep both.
3. Export… in a table now opens a CSV/Excel menu, so CSV takes one more click. Recommend: keep.
4. New shortcut Ctrl/Cmd+B (Go to DDL) in the Database tree. Recommend: keep.

## CHECKS
On the final head:
- cargo fmt --all --check: ok.
- cargo clippy --locked --workspace --all-targets -- -D warnings: exit 0.
- ide-gpui --lib: 2301 passed, 2 failed, 1 ignored. The two are keeps_old_when_the_rename_fails and the_gradle_jvms_get_the_agent_alone, both on your container-only list.
- ide-gpui --test: plugins 14 passed; plugin_window 61 passed; database 43 passed; 0 failed.
- The race: the plugins test failed once in a full run. With the fix it passed 30 of 30 under load; the added assertion fails without the fix.
On ac560f09d8, one commit earlier (the last commit changes only ide-gpui's downloads.rs and its test):
- cargo-test-each.sh ide-host: exit 1; 2681 passed, 2 failed, 178 ignored. The two are vcs_remotes_clipboard_and_open_url and go_vet cancelling_kills_the_running_go…, both on your list.
- ide-gpui --test, 0 failed in each: database_servers 2 (real PostgreSQL and MariaDB), plugin_completion 1, plugin_providers 9, statusbar 16, vim 12, keymap_contexts 11, settings_pages 29, settings_window 14, settings_keymap 12, settings_sync 3, settings_watch 8, find 17, findfiles 26, importpaste 6, edit 32, completion 11.
- plugins/build.sh --check: exit 0.
- cargo-deny 0.18.4, check bans licenses sources: ok. Cargo.lock gains no new package.
Before origin/main was merged in, not repeated since:
- cargo-test-each.sh ide-mcp ide-extension ide-core ide-vfs ide-db ide-plugin: all passed except one api_compat test with a stale component; after the rebuild, api_compat 13 passed.
- ide-db: 382 unit tests passed; postgres.rs 28 passed on PostgreSQL 16; mysql.rs 15 passed on MariaDB.
- ide-db cancelling_with_every_pool_slot_held_returns_promptly (an existing test) failed once in a full run, then passed 6 of 6 alone and in the next full run. Cause not found.
- SDK cargo test: exit 0.
Looked at in the running app, 1280x800, with a real PostgreSQL: Database tree with View Options, DDL tab and marketplace list in light and dark; Export menu, table menu and Updates settings in light only; download with Cancel and the install question in dark only.

## NOT VERIFIED
- Real servers: MySQL proper, OceanBase, SQL Server, Oracle, ClickHouse, Snowflake, MongoDB, PostgreSQL 18 (virtual generated columns).
- The other ide-gpui test files were not run, nor `everything`.
- cargo deny advisories: the advisory database could not be fetched here.
- Windows and macOS: nothing was run. The streaming file writes have code of their own for Windows.
- An exported workbook was not opened in Excel, and the save dialog was not used.
- Report to Author, key capture and an update installed at restart were exercised only by tests.
- No screenshots are attached.
Known limits: ui.read-key cannot tell auto-repeat from a new press. Editor saves now take an in-process lock per target file (ide-vfs/src/encoding.rs), so try saving again after w5/save-and-tree is merged.

## TRY BY HAND ON WINDOWS AND MACOS
1. Save a file normally, then a read-only one, one open in another program, and a symlink; undo and save again.
2. Database: connect, View Options (all three), Ctrl/Cmd+B on a table, Export… to Excel with dates, long numbers and non-Latin text; open it in Excel or Numbers.
3. Paste text with quotes into a SQL string in a .sql file and in a console.
4. Plugins > Marketplace: install a large plugin, press Cancel, install again; go offline and press Rescan: the list stays and "Update failed" shows.
5. Turn on "Download plugin updates automatically" with an outdated plugin, restart, and check that it updated.
6. A plugin that writes files (Save As, a large file), Windows above all: over an existing file, and while that file is open elsewhere.

## CHANGELOG LINES
Added
- Database: export a table or result to an Excel workbook.
- Database: View Options group tables by prefix, sort names in natural order and show table sizes.
- Database: Go to DDL shows the definition of a table or view (Ctrl/Cmd+B).
- Database: PostgreSQL foreign tables are listed as their own kind; tables, views and databases have their own icons.
- Database: related rows and diagrams follow virtual foreign keys declared in the project.
- SQL: quotes are escaped when you paste into a string.
- Plugins: downloads show progress and can be cancelled; the marketplace shows when it was read and can be read again.
- Plugins: choose whether to be told about updates and whether to download them ahead.
- Plugins: report a plugin's failure to its author.
- Plugin API 1.28: read many files at once, stream file edits, Save As, capture a key press, follow the caret's context, choose which MCP tools are listed.
Fixed
- Database: OceanBase connections, Manual mode after a typed COMMIT, rollback after a failed ALTER, SQL Server triggers and routines, details missing from PostgreSQL DDL.
- Database: long ClickHouse rows load much faster.
- Plugins: a slow marketplace no longer delays plugin events; oversized completions are left out instead of cut.
