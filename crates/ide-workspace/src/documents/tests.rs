use super::*;
use ide_core::LanguageId;
use ide_core::NullSink;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

type CanonicalizeHook = Box<dyn FnMut(&Path)>;

thread_local! {
    static BEFORE_CANONICALIZE: std::cell::RefCell<Option<CanonicalizeHook>> =
        const { std::cell::RefCell::new(None) };
}

pub(super) fn before_canonicalize(path: &Path) {
    BEFORE_CANONICALIZE.with(|hook| {
        if let Some(hook) = hook.borrow_mut().as_mut() {
            hook(path);
        }
    });
}

#[cfg(unix)]
fn set_before_canonicalize(hook: impl FnMut(&Path) + 'static) {
    BEFORE_CANONICALIZE.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
}

#[cfg(unix)]
fn clear_before_canonicalize() {
    BEFORE_CANONICALIZE.with(|slot| *slot.borrow_mut() = None);
}

#[test]
fn has_unsaved_changes_locks_slots_after_releasing_the_registry() {
    let docs = Arc::new(Documents::new(Arc::new(NullSink), Box::new(|_, _| LanguageId::plain_text())));
    let info = docs.open_untitled(None).unwrap();
    assert!(!docs.has_unsaved_changes());
    let slot = docs.registry.lock().docs.get(&info.id).unwrap().slot.clone();
    slot.lock().dirty = true;
    assert!(docs.has_unsaved_changes());

    // `save_as` holds the slot, then locks the registry. Hold both here so the checker
    // blocks inside `has_unsaved_changes` (on the registry) before it can touch the slot.
    let registry_guard = docs.registry.lock();
    let slot_guard = slot.lock();
    let docs_for_check = Arc::clone(&docs);
    let (tx, rx) = mpsc::channel();
    let checker = thread::spawn(move || {
        tx.send(docs_for_check.has_unsaved_changes()).unwrap();
    });
    drop(registry_guard);

    let wait_until = Instant::now() + Duration::from_millis(200);
    while Instant::now() < wait_until && !docs.registry.is_locked() {
        thread::sleep(Duration::from_millis(5));
    }
    assert!(
        matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)),
        "has_unsaved_changes returned while its document slot was still locked"
    );
    // Must make progress while the slot stays locked. The old order keeps the registry
    // and blocks here; releasing the slot afterwards lets the checker finish either way.
    let acquired = docs.registry.try_lock_for(Duration::from_millis(500));
    let acquired_registry = acquired.is_some();
    drop(acquired);
    drop(slot_guard);
    let reported = rx.recv_timeout(Duration::from_secs(2));
    checker.join().unwrap();
    assert!(acquired_registry, "has_unsaved_changes held the registry while waiting for a document slot");
    assert!(reported.expect("has_unsaved_changes did not return"));
}

fn test_docs() -> Documents {
    Documents::new(Arc::new(NullSink), Box::new(|_, _| LanguageId::plain_text()))
}

#[test]
fn by_path_finds_open_documents_including_canonicalized_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let docs = test_docs();
    let path = root.join("open.txt");
    std::fs::write(&path, "buffer\n").unwrap();
    let info = docs.open(&path).unwrap();

    assert_eq!(docs.by_path(&path), Some(info.id));
    assert_eq!(docs.text_of(&path).as_deref(), Some("buffer\n"));
    assert_eq!(docs.search_text_of(&path).as_deref(), Some("buffer\n"));

    let closed = root.join("closed.txt");
    std::fs::write(&closed, "disk\n").unwrap();
    assert_eq!(docs.by_path(&closed), None);
    assert_eq!(docs.text_of(&closed), None);

    #[cfg(unix)]
    {
        let link = root.join("link.txt");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert_ne!(link, path);
        assert_eq!(docs.by_path(&link), Some(info.id), "symlink path must resolve to the open document");
        assert_eq!(docs.text_of(&link).as_deref(), Some("buffer\n"));
        assert_eq!(docs.search_text_of(&link).as_deref(), Some("buffer\n"));
    }
}

#[cfg(unix)]
#[test]
fn by_path_releases_registry_before_canonicalize() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let docs = Arc::new(test_docs());
    let path = root.join("open.txt");
    std::fs::write(&path, "x\n").unwrap();
    let info = docs.open(&path).unwrap();
    let link = root.join("link.txt");
    std::os::unix::fs::symlink(&path, &link).unwrap();

    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let docs_for_lookup = Arc::clone(&docs);
    let link_for_lookup = link.clone();
    let lookup = thread::spawn(move || {
        set_before_canonicalize(move |_| {
            started_tx.send(()).unwrap();
            release_rx.recv_timeout(Duration::from_secs(2)).expect("canonicalize hook was not released");
        });
        let found = docs_for_lookup.by_path(&link_for_lookup);
        clear_before_canonicalize();
        found
    });

    started_rx.recv_timeout(Duration::from_secs(2)).expect("by_path did not canonicalize the symlink");
    // If by_path still holds the registry across canonicalize, this times out.
    let acquired = docs.registry.try_lock_for(Duration::from_millis(500));
    let acquired_registry = acquired.is_some();
    drop(acquired);
    release_tx.send(()).unwrap();
    let found = lookup.join().unwrap();
    assert!(acquired_registry, "by_path held the document registry across canonicalize");
    assert_eq!(found, Some(info.id));
}
