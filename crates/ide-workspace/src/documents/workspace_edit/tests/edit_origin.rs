
use super::*;
use crate::documents::Documents;
use crate::documents::{DocumentObserver, EditOrigin};
use ide_core::error::ErrorKind;
use ide_core::{ChangeSet, DocId, IdeError, NullSink, TextChange};
use parking_lot::Mutex;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Default)]
struct Changes(Mutex<Vec<(PathBuf, EditOrigin, String, String)>>);

impl DocumentObserver for Changes {
    fn observes_text(&self, _: &Path) -> bool {
        true
    }

    fn text_changed(&self, path: &Path, origin: EditOrigin, before: &str, after: &str) {
        self.0.lock().push((path.to_owned(), origin, before.into(), after.into()));
    }
}

impl Changes {
    fn expect(&self, path: &Path, expected: &[(EditOrigin, &str, &str)]) {
        let expected: Vec<_> = expected
            .iter()
            .map(|&(origin, before, after)| (path.to_owned(), origin, before.to_owned(), after.to_owned()))
            .collect();
        assert_eq!(std::mem::take(&mut *self.0.lock()), expected);
    }
}

fn observe(dir: &Path) -> (Documents, PathBuf, DocId, Arc<Changes>) {
    let path = dir.canonicalize().unwrap().join("a.txt");
    fs::write(&path, "old\n").unwrap();
    let docs = Documents::new(Arc::new(NullSink), Box::new(|_, _| ide_core::LanguageId::plain_text()));
    let info = docs.open(&path).unwrap();
    let changes = Arc::new(Changes::default());
    docs.add_observer(changes.clone());
    (docs, path, info.id, changes)
}

fn type_text(docs: &Documents, id: DocId) {
    docs.edit(id, 0, ChangeSet { changes: vec![TextChange { from: 0, to: 3, insert: "own".into() }] }).unwrap();
}

#[test]
fn typing() {
    let tmp = tempfile::tempdir().unwrap();
    let (docs, path, id, changes) = observe(tmp.path());
    type_text(&docs, id);
    changes.expect(&path, &[(EditOrigin::User, "old\n", "own\n")]);
}

#[test]
fn disk_reload() {
    let tmp = tempfile::tempdir().unwrap();
    let (docs, path, _, changes) = observe(tmp.path());
    fs::write(&path, "disk\r\n").unwrap();
    docs.on_disk_changed(std::slice::from_ref(&path));
    changes.expect(&path, &[(EditOrigin::Disk, "old\n", "disk\n")]);
}

#[test]
fn disk_conflict_only_changes_text_on_reload() {
    let tmp = tempfile::tempdir().unwrap();
    let (docs, path, id, changes) = observe(tmp.path());
    type_text(&docs, id);
    fs::write(&path, "disk\n").unwrap();
    docs.on_disk_changed(std::slice::from_ref(&path));
    assert!(docs.with_doc(id, |st| Ok(st.disk_conflict)).unwrap());
    assert_eq!(docs.snapshot(id).unwrap().text, "own\n");
    changes.expect(&path, &[(EditOrigin::User, "old\n", "own\n")]);
    docs.discard_and_reload(id).unwrap();
    changes.expect(&path, &[(EditOrigin::Disk, "own\n", "disk\n")]);
}

#[test]
fn agent_workspace_edit_and_ide_undo() {
    let tmp = tempfile::tempdir().unwrap();
    let (docs, path, _, changes) = observe(tmp.path());
    docs.apply_agent_workspace_edit(&replace_old(&[&path])).unwrap();
    let id = docs.workspace_edits.lock().next;
    docs.undo_workspace_edit(id).unwrap();
    changes.expect(&path, &[(EditOrigin::AgentTool, "old\n", "new\n"), (EditOrigin::Ide, "new\n", "old\n")]);
}

#[test]
fn failed_workspace_edit_rolls_back_as_an_ide_operation() {
    let tmp = tempfile::tempdir().unwrap();
    let (docs, path, _, changes) = observe(tmp.path());
    let other = path.with_file_name("b.txt");
    fs::write(&other, "old\n").unwrap();
    let error = docs
        .apply_workspace_edit_inner(&replace_old(&[&path, &other]), true, &mut |index| {
            if index == 1 { Err(IdeError::new(ErrorKind::Io, "injected failure")) } else { Ok(()) }
        })
        .unwrap_err();
    assert!(error.message.contains("injected failure"));
    changes.expect(&path, &[(EditOrigin::Ide, "old\n", "new\n"), (EditOrigin::Ide, "new\n", "old\n")]);
}
