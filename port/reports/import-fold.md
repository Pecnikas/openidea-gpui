# Lost import folding and the save test

Both tests are fixed and pushed to `fix/import-fold-and-save-test` (head `7aec64bf`), in two commits. There is no PR, and I touched no other branch. The import fold was partly a real app fault; the save problem was only in the test.

## 1. Import block does not stay folded: `59f84621`

**Cause:** there were two separate problems.
- **App fault:** a run of single-line imports is not a syntax node, so `fold_imports` added its own entry to the highlighter's fold list. The next background parse replaced that list, and the fold and its gutter arrow were gone. This happens:
  - on every edit of a file over 256 KB;
  - whenever a parse runs past its 2 ms budget;
  - on every `refresh()`.

  So the README's guess is right for the app, but it is not why the test failed.
- **Test fault:** in the failing diff2 runs, the first parse ran past 2 ms and continued behind a 150 ms timer. The test never advanced its clock, so that parse never ran. In the app the block folds about 150 ms late.

**Fix:** the editor now keeps fold entries added by the app separate from the highlighter's (`add_fold_candidate`, a small patch to vendored `gpui-base`, listed in `vendor/README.md`). They move with edits and go away when an edit touches their lines. The diff2 test now runs the clock and waits for the fold; its assertion is unchanged. Three older tests in `edit.rs` had the same clock weakness and now wait too.

**New tests in `edit.rs`:**

| Test covers | On the old code |
|---|---|
| Imports stay folded after a later parse | failed 3 of 3 |
| Imports the user unfolded stay unfolded and can be folded again | failed 3 of 3 |
| TypeScript, Java, Kotlin and Python imports fold, and survive a refresh | failed 3 of 3 |
| The fold moves with lines added above it | failed 3 of 3 |
| The setting that turns import folding off still works | passes, as it should |

Blocks that are one syntax node (`use {…}`, `import {…}`) still fold. The "moves with lines" test had a mistake in its sample text, which I corrected after those old-code runs. The old code failed at an earlier assertion, on the lost fold itself.

## 2. Save helper returns too early: `7aec64bf`

**Cause:** the test only. Saving a file without unsaved changes can still clean it. "Not dirty" was therefore true before the save had started its work, and on a slow disk the file was unsaved again 200 ms later.

**Fix:** the helpers wait for `DocEvent::Saved` and fail at once if a save fails or is refused.

**Why `save_all_cleans_every_unsaved_file` hung with the draft:** Save All is fine. Opening `b.txt` had already saved `a.txt` through save on tab switch, so only one event could arrive while the draft waited for two. The old test therefore only ever checked Save All with one file. It now edits both files after both are open.

## Before and after

These runs used 8 copies at once with two fsync writers.

| Test | Before | After |
|---|---|---|
| `the_strip_follows_folded_imports_and_wrapped_lines` | 131 ok, 7 failed | 312 ok, 0 failed (two runs) |
| `an_automatic_save_does_not_disturb_typing` | 775 ok, 0 failed | 1302 ok, 0 failed (two runs) |
| The same save test with `fsync` slowed by 400 ms | 0 ok, 5 failed | 5 ok, 0 failed |
| `save_all_cleans_every_unsaved_file` | not measured | 484 ok, 0 failed |

I could not reproduce the save failure by load alone, even with 24 copies (527 ok on the old test). Slowing `fsync` gave the README's exact message every time. The new `edit` tests had no failures under load; I did not load-test the setting-off one.

## Checks

- `cargo fmt --all --check`: exit 0.
- `cargo clippy --locked -p ide-gpui --all-targets -- -D warnings`: `Finished`, exit 0, on the pushed commit.
- Whole test files, each `test result: ok`, 0 failed:
  - on the pushed commit: `edit` 39, `diff2` 34, `save_clean` 14;
  - on the same app code, before the last change to `edit.rs`: `indent` 10, `decor` 26, `viewopts` 7, `find` 17, `database` 43.

## Not verified

- I did not look at the running app; everything ran under Xvfb on Linux, not on macOS or Windows.
- The rest of the `ide-gpui` tests and the other crates were not run.
- Losing the fold right as a small file opens, when only the injection step runs past its budget, follows from the code but I did not reproduce it.
- Cargo cannot run `gpui-base` unit tests from this workspace. I ran the `fold_map.rs` tests standalone with a stub (3 passed), but CI will not run them.

**Also noticed, not changed:** every single `//!` line in Rust counts as a fold of its own, because the grammar ends the comment on the next row.
