use super::*;
use crate::documents::Documents;
#[cfg(unix)]
use crate::documents::workspace_edit::paths::{Written, file_identity, linked_file};
use crate::documents::workspace_edit::restore::cleanup_abandoned;
#[cfg(unix)]
use crate::documents::workspace_edit::restore::{IN_PLACE_HOOK, restore_in_place};
#[cfg(unix)]
use ide_core::DocId;
use ide_core::error::ErrorKind;
use ide_core::{ChangeSet, Pos, Range, TextChange, TextEdit};
use ide_core::{FileEdit, IdeError, IdeEvent, NullSink, WorkspaceEdit};
use parking_lot::Mutex;
use std::fs;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

#[test]
fn snapshot_size_age_and_exit_cleanup_release_files() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("file.txt");
    fs::write(&path, "old").unwrap();
    let docs = Documents::new(Arc::new(NullSink), Box::new(|_, _| ide_core::LanguageId::plain_text()));
    let mut first = docs.backup(std::slice::from_ref(&path)).unwrap();
    let old_dir = first.directory.path().to_owned();
    let second = docs.backup(std::slice::from_ref(&path)).unwrap();
    let new_dir = second.directory.path().to_owned();
    let max_bytes = second.bytes;
    first.created = SystemTime::now() - MAX_HISTORY_AGE;
    let mut history = docs.workspace_edits.lock();
    history.records.push_back((1, first));
    history.records.push_back((2, second));
    history.prune(SystemTime::now(), MAX_HISTORY_BYTES, MAX_HISTORY_AGE);
    assert!(!old_dir.exists(), "expired snapshots are deleted, not just unindexed");
    assert!(new_dir.exists());
    let third = docs.backup(std::slice::from_ref(&path)).unwrap();
    let last_dir = third.directory.path().to_owned();
    history.records.push_back((3, third));
    history.prune(SystemTime::now(), max_bytes, MAX_HISTORY_AGE);
    assert!(!new_dir.exists(), "the byte budget evicts the oldest record");
    assert!(last_dir.exists());
    drop(history);
    docs.clear_workspace_edit_history();
    assert!(!last_dir.exists(), "normal exit explicitly releases snapshots");
}

#[test]
fn oversized_snapshot_is_refused_before_mutating_any_file() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("huge.bin");
    fs::File::create(&path).unwrap().set_len(MAX_HISTORY_BYTES + 1).unwrap();
    let docs = Documents::new(Arc::new(NullSink), Box::new(|_, _| ide_core::LanguageId::plain_text()));
    let error = docs
        .apply_workspace_edit(&WorkspaceEdit {
            files: vec![FileEdit::Delete { path: path.clone().into(), recursive: false }],
            ..Default::default()
        })
        .unwrap_err();
    assert!(error.message.contains("256 MiB"));
    assert_eq!(fs::metadata(path).unwrap().len(), MAX_HISTORY_BYTES + 1);
}

#[test]
fn snapshot_crash_child() {
    let Some(root) = std::env::var_os("OPENIDEA_SNAPSHOT_CRASH_FIXTURE") else { return };
    let root = PathBuf::from(root);
    for (name, recovery) in [("undo", false), ("recovery", true)] {
        let directory = tempfile::Builder::new().prefix(SNAPSHOT_PREFIX).tempdir_in(&root).unwrap();
        let owner = fs::OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(directory.path().join("owner.lock"))
            .unwrap();
        owner.lock().unwrap();
        fs::write(directory.path().join("paths.json"), b"[]").unwrap();
        if recovery {
            fs::write(directory.path().join("recovery"), b"rollback required").unwrap();
        }
        fs::write(root.join(name), directory.path().to_string_lossy().as_bytes()).unwrap();
        // Simulate process death: neither TempDir nor the owner lock is dropped.
        std::mem::forget(owner);
        std::mem::forget(directory);
    }
    std::process::exit(0);
}

#[test]
fn startup_cleanup_after_crash_keeps_live_and_recovery_snapshots() {
    let root = tempfile::tempdir().unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "documents::workspace_edit::tests::snapshot_crash_child"])
        .env("OPENIDEA_SNAPSHOT_CRASH_FIXTURE", root.path())
        .status()
        .unwrap();
    assert!(status.success());
    let undo = PathBuf::from(fs::read_to_string(root.path().join("undo")).unwrap());
    let recovery = PathBuf::from(fs::read_to_string(root.path().join("recovery")).unwrap());
    assert!(undo.exists());
    let live = tempfile::Builder::new().prefix(SNAPSHOT_PREFIX).tempdir_in(root.path()).unwrap();
    let owner =
        fs::OpenOptions::new().create_new(true).read(true).write(true).open(live.path().join("owner.lock")).unwrap();
    owner.lock().unwrap();
    let unknown = root.path().join(format!("{SNAPSHOT_PREFIX}legacy-recovery"));
    fs::create_dir(&unknown).unwrap();
    cleanup_abandoned(root.path());
    assert!(!undo.exists());
    assert!(recovery.exists(), "crash recovery files are never expired or size-evicted");
    assert!(live.path().exists(), "another live app's owner lock protects its snapshots");
    assert!(unknown.exists(), "legacy recovery files have no safe deletion marker");
    drop(owner);
    cleanup_abandoned(root.path());
    assert!(!live.path().exists());
}

#[test]
fn java_mid_apply_failure_rolls_back_declaration_and_closed_usage() {
    let tmp = tempfile::tempdir().unwrap();
    let declaration = tmp.path().join("Main.java");
    let usage = tmp.path().join("Use.java");
    fs::write(&declaration, "class Original {}\n").unwrap();
    fs::write(&usage, "class Use { Original value; }\n").unwrap();
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    let docs =
        Documents::new(Arc::new(move |e| sink.lock().push(e)), Box::new(|_, _| ide_core::LanguageId::new("java")));
    let info = docs.open(&declaration).unwrap();
    let edit = WorkspaceEdit {
        files: vec![(declaration.clone(), 6, Some(info.version as i32)), (usage.clone(), 12, None)]
            .into_iter()
            .map(|(path, col, version)| FileEdit::Edit {
                path: path.into(),
                version,
                edits: vec![TextEdit {
                    range: Range::new(Pos::new(0, col), Pos::new(0, col + 8)),
                    new_text: "Renamed".into(),
                }],
            })
            .collect(),
        ..Default::default()
    };
    let error = docs
        .apply_workspace_edit_inner(&edit, true, &mut |index| {
            if index == 1 { Err(IdeError::internal("injected Java usage write failure")) } else { Ok(()) }
        })
        .unwrap_err();
    assert!(error.message.contains("injected Java"));
    assert_eq!(fs::read_to_string(&declaration).unwrap(), "class Original {}\n");
    assert_eq!(fs::read_to_string(&usage).unwrap(), "class Use { Original value; }\n");
    assert_eq!(docs.snapshot(info.id).unwrap().text, "class Original {}\n");
    assert!(!docs.snapshot(info.id).unwrap().dirty);
    assert!(
        events
            .lock()
            .iter()
            .filter_map(|e| match e {
                IdeEvent::DocPatched { workspace_edit, .. } => Some(workspace_edit),
                _ => None,
            })
            .all(|grouped| *grouped)
    );
}

#[test]
fn failed_second_write_rolls_back_disk_and_dirty_buffers() {
    let tmp = tempfile::tempdir().unwrap();
    let a = tmp.path().join("a.txt");
    let b = tmp.path().join("b.txt");
    fs::write(&a, "old\r\n").unwrap();
    fs::write(&b, "two\n").unwrap();
    let docs = Documents::new(Arc::new(NullSink), Box::new(|_, _| ide_core::LanguageId::plain_text()));
    let info = docs.open(&a).unwrap();
    docs.edit(info.id, 0, ChangeSet { changes: vec![TextChange { from: 0, to: 3, insert: "own".into() }] }).unwrap();
    let edit = WorkspaceEdit {
        files: [&a, &b]
            .into_iter()
            .map(|path| FileEdit::Edit {
                path: path.clone().into(),
                version: None,
                edits: vec![TextEdit { range: Range::new(Pos::new(0, 0), Pos::new(0, 3)), new_text: "new".into() }],
            })
            .collect(),
        ..Default::default()
    };
    let error = docs
        .apply_workspace_edit_inner(&edit, true, &mut |index| {
            if index == 1 { Err(IdeError::new(ErrorKind::Io, "injected write failure")) } else { Ok(()) }
        })
        .unwrap_err();
    assert!(error.message.contains("injected"));
    assert_eq!(fs::read(&a).unwrap(), b"old\r\n");
    assert_eq!(fs::read(&b).unwrap(), b"two\n");
    let after = docs.snapshot(info.id).unwrap();
    assert_eq!(after.text, "own\n");
    assert!(after.dirty);
    assert!(after.version > info.version);
    assert!(docs.workspace_edits.lock().records.is_empty());
}

#[test]
fn failed_commit_restores_encoded_files_and_resource_operations() {
    let tmp = tempfile::tempdir().unwrap();
    let first = tmp.path().join("first.txt");
    let created = tmp.path().join("new/deep/file.txt");
    let source = tmp.path().join("source.bin");
    let renamed = tmp.path().join("renamed.bin");
    let deleted = tmp.path().join("deleted.bin");
    ide_vfs::save_text(&first, "old\r\n", "utf-16le", true).unwrap();
    let bytes = fs::read(&first).unwrap();
    fs::write(&source, [0, 255, 128]).unwrap();
    fs::write(&deleted, [255, 1, 128]).unwrap();
    let docs = Documents::new(Arc::new(NullSink), Box::new(|_, _| ide_core::LanguageId::plain_text()));
    let info = docs.open(&first).unwrap();
    let edit = WorkspaceEdit {
        files: vec![
            FileEdit::Edit {
                path: first.clone().into(),
                version: Some(info.version as i32),
                edits: vec![TextEdit { range: Range::new(Pos::new(0, 0), Pos::new(0, 3)), new_text: "new".into() }],
            },
            FileEdit::Create { path: created.clone().into(), overwrite: false },
            FileEdit::Rename { from: source.clone().into(), to: renamed.clone().into() },
            FileEdit::Delete { path: deleted.clone().into(), recursive: false },
            FileEdit::Create { path: tmp.path().join("last").into(), overwrite: false },
        ],
        ..Default::default()
    };
    let error = docs
        .apply_workspace_edit_inner(&edit, true, &mut |index| {
            if index == 4 { Err(IdeError::new(ErrorKind::Io, "injected commit failure")) } else { Ok(()) }
        })
        .unwrap_err();
    assert_eq!(error.message, "injected commit failure");
    assert_eq!(fs::read(&first).unwrap(), bytes);
    assert_eq!(fs::read(&source).unwrap(), [0, 255, 128]);
    assert_eq!(fs::read(&deleted).unwrap(), [255, 1, 128]);
    assert!(!renamed.exists());
    assert!(!tmp.path().join("new").exists());
    let after = docs.snapshot(info.id).unwrap();
    assert_eq!(after.text, "old\n");
    assert_eq!(after.encoding, info.encoding);
    assert_eq!(after.line_ending, info.line_ending);
    assert!(!after.dirty);
}

#[test]
fn failed_rollback_keeps_recovery_files_and_marks_the_restored_buffer_dirty() {
    let tmp = tempfile::tempdir().unwrap();
    let parent = tmp.path().join("subdir");
    fs::create_dir(&parent).unwrap();
    let first = parent.join("first.txt");
    let second = tmp.path().join("second.txt");
    fs::write(&first, "old\n").unwrap();
    fs::write(&second, "two\n").unwrap();
    let docs = Documents::new(Arc::new(NullSink), Box::new(|_, _| ide_core::LanguageId::plain_text()));
    let info = docs.open(&first).unwrap();
    let edit = WorkspaceEdit {
        files: [&first, &second]
            .into_iter()
            .map(|path| FileEdit::Edit {
                path: path.clone().into(),
                version: None,
                edits: vec![TextEdit { range: Range::new(Pos::new(0, 0), Pos::new(0, 3)), new_text: "new".into() }],
            })
            .collect(),
        ..Default::default()
    };
    let error = docs
        .apply_workspace_edit_inner(&edit, true, &mut |index| {
            if index != 1 {
                return Ok(());
            }
            fs::remove_file(&first)?;
            fs::remove_dir(&parent)?;
            fs::write(&parent, "blocks restoration")?;
            Err(IdeError::new(ErrorKind::Io, "injected commit failure"))
        })
        .unwrap_err();
    assert!(error.message.contains("rollback failed"));
    let recovery = PathBuf::from(error.message.split("Recovery files: ").last().unwrap());
    let manifest: Vec<(ide_core::IpcPath, Option<ide_core::IpcPath>)> =
        serde_json::from_slice(&fs::read(recovery.join("paths.json")).unwrap()).unwrap();
    let backup = manifest
        .iter()
        .find(|(path, _)| path.file_name().is_some_and(|name| name == "first.txt"))
        .unwrap()
        .1
        .as_ref()
        .unwrap();
    assert_eq!(fs::read(backup).unwrap(), b"old\n");
    let after = docs.snapshot(info.id).unwrap();
    assert_eq!(after.text, "old\n");
    assert!(after.dirty, "a buffer whose disk restoration failed must not look saved");
    fs::remove_dir_all(recovery).unwrap();
}

#[test]
fn undoing_a_case_only_rename_restores_the_original_case() {
    for (old, new) in [("Old", "old"), ("old", "Old")] {
        let tmp = tempfile::tempdir().unwrap();
        let from = tmp.path().join(format!("{old}.java"));
        let to = tmp.path().join(format!("{new}.java"));
        fs::write(&from, format!("class {old} {{}}\n")).unwrap();
        if fs::symlink_metadata(&to).is_err() {
            return ide_core::needs::skipped(
                "case-insensitive-disk",
                "the temporary folder is on a case-sensitive disk",
            );
        }
        let names = || -> Vec<String> {
            fs::read_dir(tmp.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect()
        };
        let docs = Documents::new(Arc::new(NullSink), Box::new(|_, _| ide_core::LanguageId::plain_text()));
        docs.apply_workspace_edit(&WorkspaceEdit {
            files: vec![
                FileEdit::Rename { from: from.clone().into(), to: to.clone().into() },
                // Language servers rename the type in the moved file too.
                FileEdit::Edit {
                    path: to.clone().into(),
                    version: None,
                    edits: vec![TextEdit { range: Range::new(Pos::new(0, 6), Pos::new(0, 9)), new_text: new.into() }],
                },
            ],
            ..Default::default()
        })
        .unwrap();
        let id = docs.workspace_edits.lock().next;
        for (step, name) in [(None, new), (Some(false), old), (Some(true), new), (Some(false), old)] {
            match step {
                Some(false) => docs.undo_workspace_edit(id).unwrap(),
                Some(true) => docs.redo_workspace_edit(id).unwrap(),
                None => {}
            }
            assert_eq!(names(), [format!("{name}.java")], "{old} -> {new}, step {step:?}");
            assert_eq!(
                fs::read_to_string(tmp.path().join(format!("{name}.java"))).unwrap(),
                format!("class {name} {{}}\n")
            );
        }
    }
}

/// A hard-linked file edited to "new", whose undo writes it in place.
#[cfg(unix)]
fn linked_edit(open_first: bool) -> (tempfile::TempDir, Documents, u32, PathBuf, PathBuf, DocId) {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("a.txt");
    let link = tmp.path().join("b.txt");
    fs::write(&file, "old\n").unwrap();
    fs::hard_link(&file, &link).unwrap();
    let docs = Documents::new(Arc::new(NullSink), Box::new(|_, _| ide_core::LanguageId::plain_text()));
    let opened = open_first.then(|| docs.open(&file).unwrap().id);
    docs.apply_workspace_edit(&WorkspaceEdit {
        files: vec![FileEdit::Edit {
            path: file.clone().into(),
            version: None,
            edits: vec![TextEdit { range: Range::new(Pos::new(0, 0), Pos::new(0, 3)), new_text: "new".into() }],
        }],
        ..Default::default()
    })
    .unwrap();
    let id = docs.workspace_edits.lock().next;
    let doc = opened.unwrap_or_else(|| docs.open(&file).unwrap().id);
    (tmp, docs, id, file, link, doc)
}

#[cfg(unix)]
fn set_in_place_hook(hook: impl FnMut(&str, &Path) -> std::io::Result<()> + 'static) {
    IN_PLACE_HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
}

/// Another file moved onto the path once undo has checked it, before or right after it opens
/// the path, before it truncates the file or once it has written it: undo reports it and
/// leaves that file, rollback included, and the buffer is not autosaved over it.
#[cfg(unix)]
#[test]
fn undo_leaves_a_file_that_replaced_the_path_during_it() {
    for stage in ["open", "opened", "copied", "written"] {
        let (tmp, docs, id, file, link, doc) = linked_edit(false);
        let other = tmp.path().join("other.txt");
        fs::write(&other, "other\n").unwrap();
        let moved = (other.clone(), file.clone());
        set_in_place_hook(move |at, _| {
            if at == stage {
                fs::rename(&moved.0, &moved.1)?;
            }
            Ok(())
        });
        let error = docs.undo_workspace_edit(id).unwrap_err();
        set_in_place_hook(|_, _| Ok(()));
        assert!(error.message.contains("was replaced while it was being restored"), "{stage}: {}", error.message);
        assert_eq!(error.kind, ErrorKind::OutOfSync, "{stage}");
        assert!(!error.message.contains("rollback failed"), "{stage}: {}", error.message);
        assert_eq!(fs::read_to_string(&file).unwrap(), "other\n", "{stage}");
        assert_eq!(fs::read_to_string(&link).unwrap(), "new\n", "{stage}");
        let buffer = docs.snapshot(doc).unwrap();
        assert_eq!(buffer.text, "new\n", "{stage}");
        assert!(buffer.dirty, "{stage}: the buffer differs from the file left at the path");
        assert!(docs.with_doc(doc, |state| Ok(state.disk_conflict)).unwrap(), "{stage}: autosave stops");
    }
}

/// A hard-linked file whose write fails is reported and put back.
#[cfg(unix)]
#[test]
fn a_failed_in_place_undo_puts_the_file_back() {
    for (stage, open_first) in [("open", false), ("truncated", false), ("open", true), ("truncated", true)] {
        let (_tmp, docs, id, file, link, doc) = linked_edit(open_first);
        let (shared, mut calls) = (link.clone(), 0);
        set_in_place_hook(move |at, scratch| {
            calls += usize::from(at == stage);
            if at != stage || calls > 1 {
                return Ok(());
            }
            if at == "open" {
                return Err(std::io::Error::other("injected write failure"));
            }
            assert!(fs::read(&shared).unwrap().is_empty(), "the shared file is truncated");
            assert!(scratch.join("recovery").exists());
            let copies: Vec<_> = fs::read_dir(scratch)?
                .flatten()
                .filter(|entry| entry.file_name().to_string_lossy().starts_with("in-place-"))
                .map(|entry| fs::read(entry.path()).unwrap())
                .collect();
            assert_eq!(copies, [b"new\n".to_vec()]);
            Err(std::io::Error::other("injected write failure"))
        });
        let error = docs.undo_workspace_edit(id).unwrap_err();
        set_in_place_hook(|_, _| Ok(()));
        assert!(error.message.contains("injected write failure"), "{}", error.message);
        assert!(!error.message.contains("rollback failed"), "{}", error.message);
        assert_eq!(fs::read_to_string(&file).unwrap(), "new\n");
        assert_eq!(fs::read_to_string(&link).unwrap(), "new\n");
        let buffer = docs.snapshot(doc).unwrap();
        assert_eq!(buffer.text, "new\n", "{stage}");
        assert!(!buffer.dirty, "{stage}: the file was put back");

        docs.undo_workspace_edit(id).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "old\n");
        assert_eq!(fs::read_to_string(&link).unwrap(), "old\n");
    }
}

/// The rollback of a failed refactoring is the last pass: a file it finds replaced is left in
/// place, and its open buffer stops autosave.
#[cfg(unix)]
#[test]
fn rollback_leaves_a_file_that_replaced_the_path_and_stops_autosave() {
    // The document may also be open through a link to the file: its path then never names it.
    for (replacement, alias) in ["file", "symlink", "none"].into_iter().flat_map(|r| [(r, false), (r, true)]) {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("a.txt");
        let link = tmp.path().join("b.txt");
        let second = tmp.path().join("c.txt");
        let other = tmp.path().join("other.txt");
        fs::write(&file, "old\n").unwrap();
        fs::hard_link(&file, &link).unwrap();
        fs::write(&second, "two\n").unwrap();
        fs::write(&other, "other\n").unwrap();
        let docs = Documents::new(Arc::new(NullSink), Box::new(|_, _| ide_core::LanguageId::plain_text()));
        let opened = if alias { tmp.path().join("alias.txt") } else { file.clone() };
        if alias {
            std::os::unix::fs::symlink(&file, &opened).unwrap();
        }
        let doc = docs.open(&opened).unwrap().id;
        let edit = WorkspaceEdit {
            files: [&file, &second]
                .into_iter()
                .map(|path| FileEdit::Edit {
                    path: path.clone().into(),
                    version: None,
                    edits: vec![TextEdit { range: Range::new(Pos::new(0, 0), Pos::new(0, 3)), new_text: "new".into() }],
                })
                .collect(),
            ..Default::default()
        };
        let moved = (other.clone(), file.clone());
        set_in_place_hook(move |at, _| match (at, replacement) {
            ("open", "file") => fs::rename(&moved.0, &moved.1),
            ("open", "symlink") => {
                fs::remove_file(&moved.1)?;
                std::os::unix::fs::symlink(&moved.0, &moved.1)
            }
            ("open", _) => Err(std::io::Error::other("injected open failure")),
            _ => Ok(()),
        });
        let error = docs
            .apply_workspace_edit_inner(&edit, true, &mut |index| {
                if index == 1 { Err(IdeError::new(ErrorKind::Io, "injected commit failure")) } else { Ok(()) }
            })
            .unwrap_err();
        set_in_place_hook(|_, _| Ok(()));
        let replaced = replacement != "none";
        assert_eq!(error.message.contains("was replaced while it was being restored"), replaced, "{}", error.message);
        let at_path = if replaced { "other\n" } else { "new\n" };
        assert_eq!(fs::read_to_string(&file).unwrap(), at_path, "{replacement} alias={alias}");
        assert_eq!(fs::read_to_string(&link).unwrap(), "new\n", "{replacement} alias={alias}");
        assert!(docs.snapshot(doc).unwrap().dirty, "{replacement} alias={alias}");
        // Only another file at the path stops autosave; a file left as it was gets the buffer.
        let conflict = docs.with_doc(doc, |state| Ok(state.disk_conflict)).unwrap();
        assert_eq!(conflict, replaced, "{replacement} alias={alias}");
        if let Some(recovery) = error.message.split("Recovery files: ").nth(1) {
            fs::remove_dir_all(recovery).unwrap();
        }
    }
}

fn replace_old(paths: &[&Path]) -> WorkspaceEdit {
    WorkspaceEdit {
        files: paths
            .iter()
            .map(|path| FileEdit::Edit {
                path: path.to_path_buf().into(),
                version: None,
                edits: vec![TextEdit { range: Range::new(Pos::new(0, 0), Pos::new(0, 3)), new_text: "new".into() }],
            })
            .collect(),
        ..Default::default()
    }
}

mod edit_origin;

/// An observer hears before undo, redo or a rollback writes, and which text each file got after.
#[test]
fn observers_hear_before_and_after_files_are_put_back() {
    type Texts = Vec<(PathBuf, String)>;
    #[derive(Default)]
    struct Heard(Mutex<Vec<(bool, Texts)>>);
    let text = |path: &Path| fs::read_to_string(path).unwrap();
    impl crate::documents::DocumentObserver for Heard {
        fn restoring(&self, roots: &[PathBuf]) {
            let now = roots.iter().map(|p| (p.clone(), fs::read_to_string(p).unwrap())).collect();
            self.0.lock().push((false, now));
        }

        fn restored(&self, files: &[(PathBuf, PathBuf)]) {
            let copies = files.iter().map(|(p, copy)| (p.clone(), fs::read_to_string(copy).unwrap())).collect();
            self.0.lock().push((true, copies));
        }
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    let (a, b) = (root.join("a.txt"), root.join("b.txt"));
    for path in [&a, &b] {
        fs::write(path, "old\n").unwrap();
    }
    let docs = Documents::new(Arc::new(NullSink), Box::new(|_, _| ide_core::LanguageId::plain_text()));
    let heard = Arc::new(Heard::default());
    docs.add_observer(heard.clone());
    let expect = |before: [&str; 2], after: [&str; 2]| {
        let files = |texts: [&str; 2]| vec![(a.clone(), texts[0].to_owned()), (b.clone(), texts[1].to_owned())];
        assert_eq!(std::mem::take(&mut *heard.0.lock()), [(false, files(before)), (true, files(after))]);
        assert_eq!([text(&a), text(&b)], after);
    };
    let edit = replace_old(&[&a, &b]);
    docs.apply_workspace_edit(&edit).unwrap();
    assert!(heard.0.lock().is_empty());
    let id = docs.workspace_edits.lock().next;
    docs.undo_workspace_edit(id).unwrap();
    expect(["new\n"; 2], ["old\n"; 2]);
    docs.redo_workspace_edit(id).unwrap();
    expect(["old\n"; 2], ["new\n"; 2]);
    docs.undo_workspace_edit(id).unwrap();
    heard.0.lock().clear();
    docs.apply_workspace_edit_inner(&edit, true, &mut |index| {
        if index == 1 { Err(IdeError::new(ErrorKind::Io, "injected failure")) } else { Ok(()) }
    })
    .unwrap_err();
    expect(["new\n", "old\n"], ["old\n"; 2]);
}

/// Another program writing the file through another link after undo checked it, before or
/// after the copy, keeps its bytes there: undo replaces the path as main does.
#[cfg(unix)]
#[test]
fn undo_leaves_a_file_written_through_another_link_during_it_to_that_link() {
    for stage in ["checked", "copied"] {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("a.txt");
        let link = tmp.path().join("b.txt");
        fs::write(&file, "old\n").unwrap();
        fs::hard_link(&file, &link).unwrap();
        let docs = Documents::new(Arc::new(NullSink), Box::new(|_, _| ide_core::LanguageId::plain_text()));
        docs.apply_workspace_edit(&replace_old(&[&file])).unwrap();
        let id = docs.workspace_edits.lock().next;
        let other = link.clone();
        set_in_place_hook(move |at, _| if at == stage { fs::write(&other, "external\n") } else { Ok(()) });
        let undone = docs.undo_workspace_edit(id);
        set_in_place_hook(|_, _| Ok(()));
        undone.unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "old\n", "{stage}");
        assert_eq!(fs::read_to_string(&link).unwrap(), "external\n", "{stage}");
    }
}

/// One refactoring edits two names of a file with a third link. Undo puts the first back in
/// place; another program then writes through the third, and the second is replaced instead
/// of being written over those bytes. Without that write all three follow.
#[cfg(unix)]
#[test]
fn undo_of_two_names_of_one_file_keeps_a_write_through_a_third() {
    for external in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let [a, b, c] = ["a.txt", "b.txt", "c.txt"].map(|name| tmp.path().join(name));
        fs::write(&a, "old\n").unwrap();
        fs::hard_link(&a, &b).unwrap();
        fs::hard_link(&a, &c).unwrap();
        let docs = Documents::new(Arc::new(NullSink), Box::new(|_, _| ide_core::LanguageId::plain_text()));
        docs.apply_workspace_edit(&replace_old(&[&a, &b])).unwrap();
        assert_eq!(fs::read_to_string(&c).unwrap(), "new\n");
        let id = docs.workspace_edits.lock().next;
        let (third, done) = (c.clone(), std::cell::Cell::new(false));
        set_in_place_hook(move |at, _| {
            if external && at == "written" && !done.replace(true) {
                fs::write(&third, "external\n")?;
            }
            Ok(())
        });
        let undone = docs.undo_workspace_edit(id);
        set_in_place_hook(|_, _| Ok(()));
        undone.unwrap();
        let read = |path: &Path| fs::read_to_string(path).unwrap();
        if external {
            assert_eq!(read(&c), "external\n", "the write through the third link survives");
            assert_eq!(read(&b), "old\n");
            assert_eq!(read(&a), "old\n", "the name restored first is replaced too");
        } else {
            assert_eq!([read(&a), read(&b), read(&c)], ["old\n", "old\n", "old\n"]);
        }
    }
}

/// A refactoring that fails before it writes a file does not write that file in place on
/// rollback: a write another program made through its other link after the snapshot stays.
#[cfg(unix)]
#[test]
fn rollback_does_not_write_a_file_the_refactoring_never_wrote_in_place() {
    let tmp = tempfile::tempdir().unwrap();
    let [first, second, link] = ["a.txt", "b.txt", "c.txt"].map(|name| tmp.path().join(name));
    fs::write(&first, "old\n").unwrap();
    fs::write(&second, "old\n").unwrap();
    fs::hard_link(&second, &link).unwrap();
    let docs = Documents::new(Arc::new(NullSink), Box::new(|_, _| ide_core::LanguageId::plain_text()));
    let error = docs
        .apply_workspace_edit_inner(&replace_old(&[&first, &second]), true, &mut |index| {
            if index == 1 {
                fs::write(&link, "external\n")?;
                return Err(IdeError::new(ErrorKind::Io, "injected commit failure"));
            }
            Ok(())
        })
        .unwrap_err();
    assert!(error.message.contains("injected commit failure"), "{}", error.message);
    assert_eq!(fs::read_to_string(&first).unwrap(), "old\n");
    assert_eq!(fs::read_to_string(&link).unwrap(), "external\n");
}

/// Undo whose write and put-back both fail leaves the file to the rollback, which writes the
/// refactored bytes back in place so the other link is not left cut short. When that fails
/// too, or another program wrote through the link meanwhile, the copy is kept and named.
#[cfg(unix)]
#[test]
fn a_file_cut_short_by_undo_is_put_back_in_place_by_its_rollback() {
    // `locked`: the rollback can't open the file for writing, so it is replaced, not repaired.
    for (failures, external, locked) in
        [(2, false, false), (usize::MAX, false, false), (2, true, false), (2, false, true)]
    {
        let tmp = tempfile::tempdir().unwrap();
        if locked {
            use std::os::unix::fs::PermissionsExt;
            let probe = tmp.path().join("probe");
            fs::write(&probe, "").unwrap();
            fs::set_permissions(&probe, fs::Permissions::from_mode(0o444)).unwrap();
            if fs::OpenOptions::new().write(true).open(&probe).is_ok() {
                return ide_core::needs::skipped("not-root", "root ignores file permissions");
            }
        }
        let file = tmp.path().join("a.txt");
        let link = tmp.path().join("b.txt");
        fs::write(&file, "old\n").unwrap();
        fs::hard_link(&file, &link).unwrap();
        let docs = Documents::new(Arc::new(NullSink), Box::new(|_, _| ide_core::LanguageId::plain_text()));
        docs.apply_workspace_edit(&replace_old(&[&file])).unwrap();
        let id = docs.workspace_edits.lock().next;
        let (count, other) = (std::cell::Cell::new(0), link.clone());
        set_in_place_hook(move |at, _| {
            if at != "truncated" {
                return Ok(());
            }
            let n = count.replace(count.get() + 1);
            if external && n == 1 {
                fs::write(&other, "external\n")?;
            }
            if locked && n == 1 {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&other, fs::Permissions::from_mode(0o444))?;
            }
            if n < failures { Err(std::io::Error::other("injected write failure")) } else { Ok(()) }
        });
        let error = docs.undo_workspace_edit(id).unwrap_err();
        set_in_place_hook(|_, _| Ok(()));
        let recovery = error.message.split("Recovery files: ").nth(1);
        if failures == 2 && !external && !locked {
            assert!(recovery.is_none(), "{}", error.message);
            assert_eq!(fs::read_to_string(&file).unwrap(), "new\n");
            assert_eq!(fs::read_to_string(&link).unwrap(), "new\n", "the link is whole again");
            continue;
        }
        if external {
            assert_eq!(fs::read_to_string(&link).unwrap(), "external\n", "the other program's write stays");
        }
        let recovery = recovery.expect("the copy is kept");
        let kept = fs::read_dir(recovery)
            .unwrap()
            .filter_map(|entry| fs::read_to_string(entry.unwrap().path()).ok())
            .any(|text| text == "new\n");
        assert!(kept, "{}", error.message);
        fs::remove_dir_all(recovery).unwrap();
    }
}

/// A failed rollback must report the error without separating the links.
#[cfg(unix)]
#[test]
fn rollback_keeps_a_linked_file_it_cannot_open_for_writing() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let [first, link, second] = ["a.txt", "b.txt", "c.txt"].map(|name| tmp.path().join(name));
    fs::write(&first, "old\n").unwrap();
    fs::hard_link(&first, &link).unwrap();
    fs::write(&second, "old\n").unwrap();
    let docs = Documents::new(Arc::new(NullSink), Box::new(|_, _| ide_core::LanguageId::plain_text()));
    let error = docs
        .apply_workspace_edit_inner(&replace_old(&[&first, &second]), true, &mut |index| {
            if index == 1 {
                fs::set_permissions(&first, fs::Permissions::from_mode(0o444))?;
                return Err(IdeError::new(ErrorKind::Io, "injected commit failure"));
            }
            Ok(())
        })
        .unwrap_err();
    if fs::OpenOptions::new().write(true).open(&link).is_ok() {
        // A privileged process may still write a read-only file.
        assert_eq!(fs::read_to_string(&link).unwrap(), "old\n");
        ide_core::needs::skipped("not-root", "root ignores file permissions");
        return;
    }
    assert!(error.message.contains("rollback failed"), "{}", error.message);
    assert_eq!(linked_file(&first).unwrap(), file_identity(&link).unwrap());
    assert_eq!(fs::read_to_string(&first).unwrap(), "new\n");
    assert_eq!(fs::read_to_string(&second).unwrap(), "old\n");
    let recovery = error.message.split_once("Recovery files: ").unwrap().1;
    fs::remove_dir_all(recovery).unwrap();
}

#[cfg(unix)]
#[test]
fn undo_refuses_to_replace_a_linked_file_if_the_recovery_copy_fails() {
    let (tmp, _docs, _, file, link, _) = linked_edit(false);
    let backup = tmp.path().join("before");
    fs::write(&backup, "old\n").unwrap();
    let id = linked_file(&file).unwrap();
    let mut written = Written::from([(id, blake3::hash(b"new\n"))]);
    // A regular file in place of the scratch directory makes creating the copy fail.
    assert!(restore_in_place(&file, id, &backup, &backup, 0, &mut written).is_err());
    assert_eq!(linked_file(&file), Some(id));
    assert_eq!(fs::read_to_string(link).unwrap(), "new\n");
}

/// Undo and then redo both write a hard-linked file in place, so its other link follows both.
#[cfg(unix)]
#[test]
fn redo_writes_a_hard_linked_file_in_place_after_undo() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("a.txt");
    let link = tmp.path().join("b.txt");
    fs::write(&file, "old\n").unwrap();
    fs::hard_link(&file, &link).unwrap();
    let docs = Documents::new(Arc::new(NullSink), Box::new(|_, _| ide_core::LanguageId::plain_text()));
    docs.apply_workspace_edit(&replace_old(&[&file])).unwrap();
    let id = docs.workspace_edits.lock().next;
    docs.undo_workspace_edit(id).unwrap();
    assert_eq!(fs::read_to_string(&link).unwrap(), "old\n");
    docs.redo_workspace_edit(id).unwrap();
    assert_eq!(fs::read_to_string(&link).unwrap(), "new\n");
    docs.undo_workspace_edit(id).unwrap();
    assert_eq!(fs::read_to_string(&link).unwrap(), "old\n");
}

/// A snapshot taken while another file was briefly moved onto the path holds that file's bytes:
/// undo must not write them into the hard-linked file, whose other links keep their text.
#[cfg(unix)]
#[test]
fn a_snapshot_of_another_file_is_not_written_in_place() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("a.txt");
    let link = tmp.path().join("b.txt");
    let other = tmp.path().join("other.txt");
    let aside = tmp.path().join("aside.txt");
    fs::write(&file, "old\n").unwrap();
    fs::hard_link(&file, &link).unwrap();
    fs::write(&other, "other\n").unwrap();
    let docs = Documents::new(Arc::new(NullSink), Box::new(|_, _| ide_core::LanguageId::plain_text()));
    let paths = (file.clone(), other.clone(), aside.clone());
    set_in_place_hook(move |at, _| {
        let (file, other, aside) = &paths;
        match at {
            "backing up" if other.exists() => fs::rename(file, aside).and_then(|()| fs::rename(other, file)),
            "backed up" if aside.exists() => fs::rename(file, other).and_then(|()| fs::rename(aside, file)),
            _ => Ok(()),
        }
    });
    docs.apply_workspace_edit(&WorkspaceEdit {
        files: vec![FileEdit::Edit {
            path: file.clone().into(),
            version: None,
            edits: vec![TextEdit { range: Range::new(Pos::new(0, 0), Pos::new(0, 3)), new_text: "new".into() }],
        }],
        ..Default::default()
    })
    .unwrap();
    set_in_place_hook(|_, _| Ok(()));
    let id = docs.workspace_edits.lock().next;
    assert_eq!(fs::read_to_string(&link).unwrap(), "new\n");
    docs.undo_workspace_edit(id).unwrap();
    assert_eq!(fs::read_to_string(&link).unwrap(), "new\n", "the other file's bytes did not reach the link");
}

/// Another file swapped onto the path while undo reads the file, and back before the truncate,
/// does not change what a failed write puts back: those bytes come from the opened file.
#[cfg(unix)]
#[test]
fn a_failed_in_place_undo_puts_back_the_opened_file_after_a_swap() {
    let (tmp, docs, id, file, link, _) = linked_edit(false);
    let (other, aside) = (tmp.path().join("other.txt"), tmp.path().join("aside.txt"));
    fs::write(&other, "other\n").unwrap();
    let (paths, mut failed) = ((file.clone(), other.clone(), aside), false);
    set_in_place_hook(move |at, _| {
        let (file, other, aside) = &paths;
        match at {
            "checked" => fs::rename(file, aside).and_then(|()| fs::rename(other, file)),
            "copied" => fs::rename(file, other).and_then(|()| fs::rename(aside, file)),
            "truncated" if !failed => {
                failed = true;
                Err(std::io::Error::other("injected write failure"))
            }
            _ => Ok(()),
        }
    });
    let error = docs.undo_workspace_edit(id).unwrap_err();
    set_in_place_hook(|_, _| Ok(()));
    assert!(error.message.contains("injected write failure"), "{}", error.message);
    assert_eq!(fs::read_to_string(&file).unwrap(), "new\n");
    assert_eq!(fs::read_to_string(&link).unwrap(), "new\n");
    assert_eq!(fs::read_to_string(&other).unwrap(), "other\n");
}

/// A file moved onto the path during the write is left alone even when putting the opened
/// file's bytes back fails too; those bytes stay in a kept folder that the error names.
#[cfg(unix)]
#[test]
fn a_replacement_is_kept_when_the_opened_file_cannot_be_put_back() {
    let (tmp, docs, id, file, link, _) = linked_edit(false);
    let other = tmp.path().join("other.txt");
    fs::write(&other, "other\n").unwrap();
    let (moved, mut truncations) = ((other.clone(), file.clone()), 0);
    set_in_place_hook(move |at, _| match at {
        "written" => fs::rename(&moved.0, &moved.1),
        "truncated" => {
            truncations += 1;
            if truncations == 2 { Err(std::io::Error::other("injected put-back failure")) } else { Ok(()) }
        }
        _ => Ok(()),
    });
    let error = docs.undo_workspace_edit(id).unwrap_err();
    set_in_place_hook(|_, _| Ok(()));
    assert!(error.message.contains("was replaced while it was being restored"), "{}", error.message);
    assert_eq!(fs::read_to_string(&file).unwrap(), "other\n", "the replacement is not deleted");
    let recovery = PathBuf::from(error.message.split("Recovery files: ").nth(1).expect("the folder is named"));
    let copies: Vec<_> = fs::read_dir(&recovery)
        .unwrap()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("in-place-"))
        .map(|entry| fs::read(entry.path()).unwrap())
        .collect();
    assert_eq!(copies, [b"new\n".to_vec()], "the opened file's bytes are kept");
    assert!(fs::read(&link).unwrap().is_empty(), "the opened file is left truncated");
    fs::remove_dir_all(recovery).unwrap();
}

/// An editor takes the refactoring for over once its text is put back, and an undo pressed meanwhile for nothing.
#[test]
fn what_a_failed_refactoring_puts_back_belongs_to_none() {
    let tmp = tempfile::tempdir().unwrap();
    let [first, second] = ["a.txt", "b.txt"].map(|name| tmp.path().join(name));
    fs::write(&first, "old\n").unwrap();
    fs::write(&second, "old\n").unwrap();
    let events = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let sink = events.clone();
    let docs = Documents::new(
        Arc::new(move |event| sink.lock().push(event)),
        Box::new(|_, _| ide_core::LanguageId::plain_text()),
    );
    docs.open(&first).unwrap();
    docs.apply_workspace_edit_inner(&replace_old(&[&first, &second]), true, &mut |index| {
        if index == 1 { Err(IdeError::new(ErrorKind::Io, "injected commit failure")) } else { Ok(()) }
    })
    .unwrap_err();
    let patches: Vec<bool> = events
        .lock()
        .iter()
        .filter_map(|event| match event {
            IdeEvent::DocPatched { refactoring, .. } => Some(refactoring.is_some()),
            _ => None,
        })
        .collect();
    assert_eq!(patches, [true, false]);
    assert_eq!(fs::read_to_string(&first).unwrap(), "old\n");
}
