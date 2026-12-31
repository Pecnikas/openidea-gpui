# Two tests that fail now and then (main 77230da8e1)

`load.sh <seconds> <at a time> <display> <test binary> <test name>` repeats one test under load (adapt the paths). The
failures show when several copies run and something writes to the disk with fsync at the same time.

## diff2 `the_strip_follows_folded_imports_and_wrapped_lines`

Failed on Linux CI (run 52985938313, a branch that does not touch the diff) and here with main's test: 5 of 59 under load.
The row is exactly at line times height: the import block is not folded. Waiting longer does not help: with the fold
condition in the wait, 5 of 241 runs still had it unfolded after 6 seconds, others hung for the full 120 seconds. So the
fold is lost, not late, and a user would see it as a file or diff that opens with its imports unfolded.

Where to look: `DocView::render` in `crates/ide-gpui/src/editor.rs` (`fold_open`) calls `actions::fold_imports` once, as
soon as there are fold candidates. For a run of single-line imports, which is no syntax node, that function adds a
candidate of its own through `apply_highlighter_fold_candidates`. A guess, not checked: a parse that ends afterwards
replaces the candidates, and the fold goes with the added one.

## save_clean `an_automatic_save_does_not_disturb_typing`

"nothing is unsaved again after the save": 2 of 165 on main under load, never without load. The helper `written` waits
until the document is not dirty. Likely cause: the last save of the test starts on a file without unsaved changes, whose
spaces are then cleaned, so the wait ends at once and 200 ms later the save can still be running. A fault of the test only.

`draft.patch` has a first try for both tests. Its `saved` helper (waits for `DocEvent::Saved`) passed 62 of 62 for that
test, but `save_all_cleans_every_unsaved_file` hangs with it: no event arrives at the subscriptions; not explained yet.
The diff2 part of the patch only moves the check into the wait and does not solve it.
