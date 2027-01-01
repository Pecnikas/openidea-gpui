//! Apply Patch, Create Patch from Local Changes and shelves exported or imported as patches, against real repositories.

use crate::common;

use common::{Rig, git_cli, rig, rig_prepared};
use gpui_kit::component::WindowExt as _;
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::vcs::git::{ApplyPatchDialog, Git, RepoState};
use std::path::PathBuf;

fn wait(rig: &mut Rig, git: &Entity<Git>, what: &str, mut done: impl FnMut(&Git) -> bool) {
    let git = git.clone();
    rig.until(what, |cx| git.read_with(cx, |g, _| g.busy.is_none() && done(g)));
}

/// A trusted repository with `a.txt` committed.
fn repo(rig: &mut Rig) -> (Entity<Git>, PathBuf) {
    let dir = rig.project();
    git_cli(&dir, &["init", "-b", "main"]);
    for args in [["config", "user.name", "Tester"], ["config", "user.email", "t@example.com"]] {
        git_cli(&dir, &args);
    }
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    git_cli(&dir, &["add", "-A"]);
    git_cli(&dir, &["commit", "-m", "first"]);
    rig.trust();
    let git = rig.ws.read_with(&rig.cx, |w, cx| w.git(cx));
    let probe = git.clone();
    rig.until("the repository", |cx| {
        probe.update(cx, |g, cx| g.sync(cx));
        probe.update(cx, |g, cx| {
            if g.repo != RepoState::Repo && g.busy.is_none() {
                g.refresh(cx)
            }
        });
        probe.read_with(cx, |g, _| g.repo == RepoState::Repo)
    });
    (git, dir)
}

fn previewed(rig: &mut Rig, dialog: &Entity<ApplyPatchDialog>) {
    let dialog = dialog.clone();
    rig.until("the preview", |cx| {
        dialog.read_with(cx, |d, _| !d.loading() && (!d.files().is_empty() || d.error().is_some()))
    });
}

fn changed(git: &Entity<Git>, rig: &Rig) -> Vec<String> {
    git.read_with(&rig.cx, |g, _| g.changes.iter().map(|c| c.rel_path.clone()).collect())
}

#[gpui_kit::test]
fn apply_patch_from_a_file_previews_it_and_shows_the_changes_in_local_changes(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("a.txt"), "a\nb\n").unwrap();
    let patch = git_cli(&dir, &["diff"]);
    git_cli(&dir, &["checkout", "--", "a.txt"]);
    let file = dir.parent().unwrap().join("b.patch");
    std::fs::write(&file, patch).unwrap();
    git.update(&mut rig.cx, |g, cx| g.refresh(cx));
    wait(&mut rig, &git, "a clean tree", |g| g.changes.is_empty());

    let dialog = rig.cx.update(|window, cx| ide_gpui::vcs::git::open_apply_patch(git.clone(), None, window, cx));
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.set_path(&file.to_string_lossy(), window, cx)));
    previewed(&mut rig, &dialog);
    let files = dialog.read_with(&rig.cx, |d, _| {
        d.files().iter().map(|f| (f.path.clone(), d.state(f), f.added, f.removed)).collect::<Vec<_>>()
    });
    assert_eq!(files, [("a.txt".to_owned(), "Applies", 1, 0)]);
    assert!(dialog.read_with(&rig.cx, |d, _| d.failing().is_empty()));

    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.apply(window, cx)));
    rig.until("the patched file", |_| std::fs::read_to_string(dir.join("a.txt")).is_ok_and(|t| t == "a\nb\n"));
    wait(&mut rig, &git, "the applied patch", |g| g.changes.iter().any(|c| c.rel_path == "a.txt"));
}

#[gpui_kit::test]
fn a_patch_that_does_not_apply_shows_its_hunks_and_changes_nothing(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let patch = "diff --git a/a.txt b/a.txt\nindex 1111111..2222222 100644\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-zzz\n+yyy\n";
    let dialog =
        rig.cx.update(|window, cx| ide_gpui::vcs::git::open_apply_patch(git.clone(), Some(patch.into()), window, cx));
    previewed(&mut rig, &dialog);
    let (states, hunks) = dialog.read_with(&rig.cx, |d, _| {
        (
            d.files().iter().map(|f| d.state(f)).collect::<Vec<_>>(),
            d.failing().iter().map(|f| (f.path.clone(), f.hunks.clone())).collect::<Vec<_>>(),
        )
    });
    assert_eq!(states, ["Does not apply"]);
    assert_eq!(hunks.len(), 1);
    assert_eq!(hunks[0].0, "a.txt");
    assert!(hunks[0].1.contains("-zzz") && hunks[0].1.contains("+yyy"), "{}", hunks[0].1);

    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.apply(window, cx)));
    assert!(!dialog.read_with(&rig.cx, |d, _| d.applying()), "nothing to apply");
    rig.cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "a\n");
    assert!(changed(&git, &rig).is_empty());
}

#[gpui_kit::test]
fn a_shelf_exported_as_a_patch_and_imported_back_restores_the_same_changes(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("a.txt"), "a\nshelved\n").unwrap();
    git.update(&mut rig.cx, |g, cx| g.shelve("work".into(), vec![dir.join("a.txt")], cx));
    wait(&mut rig, &git, "the shelf", |g| g.shelves.len() == 1);
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "a\n");

    let id = git.read_with(&rig.cx, |g, _| g.shelves[0].id.clone());
    let file = dir.parent().unwrap().join("work.patch");
    git.update(&mut rig.cx, |g, cx| g.export_shelf(id.clone(), Some(file.clone()), cx));
    wait(&mut rig, &git, "the exported patch", |_| file.exists());
    assert!(std::fs::read_to_string(&file).unwrap().contains("+shelved"));

    git.update(&mut rig.cx, |g, cx| g.export_shelf(id.clone(), None, cx));
    wait(&mut rig, &git, "the clipboard", |_| true);
    let clip = rig.cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text())).unwrap_or_default();
    assert!(clip.contains("+shelved"), "{clip}");

    let shelf_dir = ide_core::project_dir::path(&dir, "shelf");
    std::fs::remove_dir_all(&shelf_dir).ok();
    git.update(&mut rig.cx, |g, cx| g.refresh(cx));
    wait(&mut rig, &git, "no shelf", |g| g.shelves.is_empty());

    git.update(&mut rig.cx, |g, cx| g.import_shelf(file.clone(), cx));
    wait(&mut rig, &git, "the imported shelf", |g| g.shelves.len() == 1);
    let (id, name) = git.read_with(&rig.cx, |g, _| (g.shelves[0].id.clone(), g.shelves[0].name.clone()));
    assert_eq!(name, "work");
    git.update(&mut rig.cx, |g, cx| g.unshelve(id, true, cx));
    wait(&mut rig, &git, "the unshelved changes", |g| g.shelves.is_empty() && !g.changes.is_empty());
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "a\nshelved\n");
}

#[gpui_kit::test]
fn create_patch_from_local_changes_writes_the_checked_files(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("a.txt"), "a\nlocal\n").unwrap();
    std::fs::write(dir.join("b.txt"), "other\n").unwrap();
    git_cli(&dir, &["add", "b.txt"]);
    let file = dir.parent().unwrap().join("local.patch");
    git.update(&mut rig.cx, |g, cx| g.create_changes_patch(vec![dir.join("a.txt")], Some(file.clone()), cx));
    wait(&mut rig, &git, "the patch", |_| file.exists());
    let patch = std::fs::read_to_string(&file).unwrap();
    assert!(patch.contains("+local") && !patch.contains("other"), "{patch}");
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "a\nlocal\n", "the changes stay");
}

#[gpui_kit::test]
fn a_patch_that_needs_a_merge_leaves_the_conflict_for_the_commit_window(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("a.txt"), "a\nfrom the patch\n").unwrap();
    let patch = git_cli(&dir, &["diff", "--full-index"]);
    std::fs::write(dir.join("a.txt"), "a\nlocal\n").unwrap();
    git_cli(&dir, &["commit", "-qam", "local"]);
    git.update(&mut rig.cx, |g, cx| g.refresh(cx));
    wait(&mut rig, &git, "a clean tree", |g| g.changes.is_empty());

    let dialog = rig.cx.update(|window, cx| ide_gpui::vcs::git::open_apply_patch(git.clone(), Some(patch), window, cx));
    previewed(&mut rig, &dialog);
    assert_eq!(
        dialog.read_with(&rig.cx, |d, _| d.files().iter().map(|f| d.state(f)).collect::<Vec<_>>()),
        ["Needs merge"]
    );
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.apply(window, cx)));
    wait(&mut rig, &git, "the conflict", |g| {
        g.changes.iter().any(|c| c.rel_path == "a.txt" && c.unstaged == Some(ide_vcs::ChangeKind::Conflicted))
    });
    let text = std::fs::read_to_string(dir.join("a.txt")).unwrap();
    assert!(text.contains("<<<<<<<") && text.contains("from the patch") && text.contains("local"), "{text}");
}

#[gpui_kit::test]
fn create_patch_asks_before_replacing_an_existing_file(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("a.txt"), "a\nlocal\n").unwrap();
    git.update(&mut rig.cx, |g, cx| g.refresh(cx));
    wait(&mut rig, &git, "a change", |g| g.changes.len() == 1);
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let ask = |rig: &mut Rig| {
        rig.cx.update(|window, cx| git.update(cx, |g, cx| g.ask_changes_patch(vec![dir.join("a.txt")], window, cx)));
    };
    ask(&mut rig);
    let input = overlay.read_with(&rig.cx, |o, _| o.input().cloned()).expect("the file field");
    let file = PathBuf::from(input.read_with(&rig.cx, |s, _| s.value().to_string()));
    std::fs::write(&file, "the only copy\n").unwrap();

    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Create", window, cx)));
    rig.cx.run_until_parked();
    overlay.read_with(&rig.cx, |o, _| assert_eq!(o.labels(), ["Replace", "Cancel"]));
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Cancel", window, cx)));
    rig.cx.run_until_parked();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "the only copy\n");

    ask(&mut rig);
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Create", window, cx)));
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Replace", window, cx)));
    wait(&mut rig, &git, "the new patch", |_| std::fs::read_to_string(&file).is_ok_and(|t| t.contains("+local")));
}

#[gpui_kit::test]
fn editing_the_file_field_disables_apply_for_the_loaded_patch(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("a.txt"), "a\nb\n").unwrap();
    let patch = git_cli(&dir, &["diff"]);
    git_cli(&dir, &["checkout", "--", "a.txt"]);
    let file = dir.parent().unwrap().join("loaded.patch");
    std::fs::write(&file, patch).unwrap();

    let dialog = rig.cx.update(|window, cx| ide_gpui::vcs::git::open_apply_patch(git.clone(), None, window, cx));
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.set_path(&file.to_string_lossy(), window, cx)));
    previewed(&mut rig, &dialog);
    assert_eq!(dialog.read_with(&rig.cx, |d, _| d.files().len()), 1);

    rig.cx.run_until_parked();
    rig.cx.simulate_input("x");
    assert!(dialog.read_with(&rig.cx, |d, _| d.files().is_empty()), "the preview is of another file");
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.apply(window, cx)));
    assert!(!dialog.read_with(&rig.cx, |d, _| d.applying()));
    assert_eq!(std::fs::read_to_string(dir.join("a.txt")).unwrap(), "a\n");
}

#[gpui_kit::test]
fn apply_uses_the_mappings_of_the_preview_for_a_moved_file(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::create_dir_all(dir.join("lib")).unwrap();
    std::fs::write(dir.join("lib/moved.txt"), "one\n").unwrap();
    git_cli(&dir, &["add", "-A"]);
    git_cli(&dir, &["commit", "-qm", "lib"]);
    let patch = "diff --git a/src/moved.txt b/src/moved.txt\n--- a/src/moved.txt\n+++ b/src/moved.txt\n@@ -1 +1 @@\n-one\n+two\n";
    let dialog =
        rig.cx.update(|window, cx| ide_gpui::vcs::git::open_apply_patch(git.clone(), Some(patch.into()), window, cx));
    let (probe, text) = (dialog.clone(), patch.to_owned());
    rig.until("the mapping, once the index is ready", |cx| {
        probe.update(cx, |d, cx| {
            if !d.loading() && d.files().iter().all(|f| d.state(f) != "Applies") {
                d.load_text(text.clone(), cx);
            }
        });
        probe.read_with(cx, |d, _| !d.loading() && d.files().iter().any(|f| d.state(f) == "Applies"))
    });
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.apply(window, cx)));
    // The file first: a status from before its commit lists it too.
    let moved = dir.join("lib/moved.txt");
    rig.until("the patched file", |_| std::fs::read_to_string(&moved).is_ok_and(|t| t == "two\n"));
    wait(&mut rig, &git, "the applied patch", |g| g.changes.iter().any(|c| c.rel_path == "lib/moved.txt"));
}

#[gpui_kit::test]
fn create_patch_never_overwrites_a_file_that_was_not_confirmed(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("a.txt"), "a\nlocal\n").unwrap();
    let file = dir.parent().unwrap().join("taken.patch");
    std::fs::write(&file, "the only copy\n").unwrap();
    git.update(&mut rig.cx, |g, cx| g.create_changes_patch(vec![dir.join("a.txt")], Some(file.clone()), cx));
    wait(&mut rig, &git, "the refusal", |g| g.output.contains("already exists"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "the only copy\n");
}

#[gpui_kit::test]
fn create_patch_of_a_project_inside_a_repository_keeps_the_folder_prefix(cx: &mut TestAppContext) {
    let mut rig = rig_prepared(cx, &[], false, |project| {
        let outer = project.parent().unwrap();
        git_cli(outer, &["init", "-q", "-b", "main"]);
        for args in [["config", "user.name", "Tester"], ["config", "user.email", "t@example.com"]] {
            git_cli(outer, &args);
        }
        std::fs::write(project.join("a.txt"), "a\n").unwrap();
        git_cli(outer, &["add", "-A"]);
        git_cli(outer, &["commit", "-qm", "first"]);
    });
    let dir = rig.project();
    rig.trust();
    let git = rig.ws.read_with(&rig.cx, |w, cx| w.git(cx));
    let probe = git.clone();
    rig.until("the repository", |cx| {
        probe.update(cx, |g, cx| g.sync(cx));
        probe.update(cx, |g, cx| {
            if g.repo != RepoState::Repo && g.busy.is_none() {
                g.refresh(cx)
            }
        });
        probe.read_with(cx, |g, _| g.repo == RepoState::Repo)
    });
    std::fs::write(dir.join("a.txt"), "a\nlocal\n").unwrap();
    let file = dir.parent().unwrap().join("inside.patch");
    git.update(&mut rig.cx, |g, cx| g.create_changes_patch(vec![dir.join("a.txt")], Some(file.clone()), cx));
    wait(&mut rig, &git, "the patch", |_| file.exists());
    let patch = std::fs::read_to_string(&file).unwrap();
    assert!(patch.contains("diff --git a/project/a.txt b/project/a.txt") && patch.contains("+local"), "{patch}");
}

const TWO_NEW: &str = "diff --git a/one.txt b/one.txt\nnew file mode 100644\n--- /dev/null\n+++ b/one.txt\n@@ -0,0 +1 @@\n+patch\ndiff --git a/sub/two.txt b/sub/two.txt\nnew file mode 100644\n--- /dev/null\n+++ b/sub/two.txt\n@@ -0,0 +1 @@\n+patch\n";

fn click(rig: &mut Rig, selector: &'static str) {
    rig.cx.run_until_parked();
    rig.cx.update(|window, cx| window.draw(cx).clear(cx));
    let bounds = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is shown"));
    rig.cx.simulate_click(bounds.origin + gpui_kit::point(gpui_kit::px(16.), gpui_kit::px(10.)), Default::default());
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn a_file_the_patch_creates_is_overwritten_only_when_chosen(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("one.txt"), "mine one\n").unwrap();
    std::fs::create_dir(dir.join("sub")).unwrap();
    std::fs::write(dir.join("sub/two.txt"), "mine two\n").unwrap();
    let read = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap();
    let dialog =
        rig.cx.update(|window, cx| ide_gpui::vcs::git::open_apply_patch(git.clone(), Some(TWO_NEW.into()), window, cx));
    previewed(&mut rig, &dialog);
    dialog.read_with(&rig.cx, |d, _| {
        assert!(d.files().iter().all(|f| d.state(f) == "Already exists"));
        assert!(d.failing().is_empty());
    });

    // Apply only asks.
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.apply(window, cx)));
    rig.cx.run_until_parked();
    assert!(!dialog.read_with(&rig.cx, |d, _| d.applying()));
    assert_eq!((read("one.txt").as_str(), read("sub/two.txt").as_str()), ("mine one\n", "mine two\n"));

    // Neither does Enter in the question.
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    assert!(!dialog.read_with(&rig.cx, |d, _| d.applying()));
    assert_eq!((read("one.txt").as_str(), read("sub/two.txt").as_str()), ("mine one\n", "mine two\n"));

    // The first file is cleared: only the second one is overwritten.
    click(&mut rig, "overwrite-file-0");
    click(&mut rig, "overwrite-apply");
    rig.until("the overwritten file", |_| {
        // The file is away for a moment while the patch creates it.
        std::fs::read_to_string(dir.join("sub/two.txt")).is_ok_and(|t| t == "patch\n")
    });
    rig.until("the end", |cx| !dialog.read_with(cx, |d, _| d.applying()));
    assert_eq!(dialog.read_with(&rig.cx, |d, _| d.error().map(str::to_owned)), None);
    assert_eq!(read("one.txt"), "mine one\n");
}

#[gpui_kit::test]
fn a_file_that_came_after_the_preview_is_asked_about(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    std::fs::write(dir.join("one.txt"), "mine one\n").unwrap();
    let read = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap();
    let dialog =
        rig.cx.update(|window, cx| ide_gpui::vcs::git::open_apply_patch(git.clone(), Some(TWO_NEW.into()), window, cx));
    previewed(&mut rig, &dialog);
    let states = |rig: &Rig| dialog.read_with(&rig.cx, |d, _| d.files().iter().map(|f| f.exists).collect::<Vec<_>>());
    assert_eq!(states(&rig), [true, false]);

    // The question names the first file only; the second one comes while it is open.
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.apply(window, cx)));
    rig.cx.run_until_parked();
    std::fs::create_dir(dir.join("sub")).unwrap();
    std::fs::write(dir.join("sub/two.txt"), "mine two\n").unwrap();
    click(&mut rig, "overwrite-apply");
    rig.until("the file is noticed", |cx| {
        dialog.read_with(cx, |d, _| !d.applying() && d.files().iter().all(|f| f.exists))
    });
    assert_eq!((read("one.txt").as_str(), read("sub/two.txt").as_str()), ("mine one\n", "mine two\n"));

    // It asks again, now about both.
    click(&mut rig, "overwrite-file-1");
    click(&mut rig, "overwrite-apply");
    rig.until("the overwritten file", |_| std::fs::read_to_string(dir.join("one.txt")).is_ok_and(|t| t == "patch\n"));
    rig.until("the end", |cx| !dialog.read_with(cx, |d, _| d.applying()));
    assert_eq!(read("sub/two.txt"), "mine two\n");
}

#[gpui_kit::test]
fn a_directory_of_the_patch_is_left_out_with_its_files(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let dialog =
        rig.cx.update(|window, cx| ide_gpui::vcs::git::open_apply_patch(git.clone(), Some(TWO_NEW.into()), window, cx));
    previewed(&mut rig, &dialog);
    assert!(!dialog.read_with(&rig.cx, |d, _| d.by_directory()), "flat by default");
    click(&mut rig, "patch-by-directory");
    click(&mut rig, "patch-dir-1");
    dialog.read_with(&rig.cx, |d, _| {
        assert_eq!(d.files().iter().map(|f| d.included(f)).collect::<Vec<_>>(), [true, false]);
    });
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.apply(window, cx)));
    rig.until("the patched file", |_| dir.join("one.txt").is_file());
    rig.until("the end", |cx| !dialog.read_with(cx, |d, _| d.applying()));
    assert!(!dir.join("sub").exists());

    // The next dialog remembers the grouping.
    let next =
        rig.cx.update(|window, cx| ide_gpui::vcs::git::open_apply_patch(git.clone(), Some(TWO_NEW.into()), window, cx));
    assert!(next.read_with(&rig.cx, |d, _| d.by_directory()));
}

#[gpui_kit::test]
fn enter_in_the_file_field_reads_the_patch(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let file = dir.parent().unwrap().join("new.patch");
    std::fs::write(&file, TWO_NEW).unwrap();
    let dialog = rig.cx.update(|window, cx| ide_gpui::vcs::git::open_apply_patch(git.clone(), None, window, cx));
    rig.cx.run_until_parked();
    rig.cx.simulate_input(&file.to_string_lossy());
    rig.cx.simulate_keystrokes("enter");
    previewed(&mut rig, &dialog);
    assert_eq!(dialog.read_with(&rig.cx, |d, _| d.files().len()), 2);
    assert!(rig.cx.update(|window, cx| window.has_active_dialog(cx)), "the dialog stays");
}
