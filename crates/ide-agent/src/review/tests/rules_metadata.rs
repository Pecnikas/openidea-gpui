use crate::review::baseline::{before_turns, original};
use crate::review::checkouts::Checkouts;
use crate::review::*;
use crate::worktree;
use std::collections::BTreeMap;
use std::sync::{Arc, Weak};
use std::time::Duration;

#[test]
fn a_file_any_turn_saw_existing_is_not_the_agents_to_delete() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    assert!(std::process::Command::new("git").args(["init", "-q"]).current_dir(&root).status().unwrap().success());
    let turn = |name: &str, order| {
        let dir = root.join(name);
        Turn::new(Weak::new(), &root, Arc::new(worktree::start_turn(&root, &dir).unwrap()), dir, true, order)
    };
    let older = turn("older", 1);
    std::fs::write(root.join("note"), "the user's\n").unwrap();
    let newer = turn("newer", 2);
    std::fs::write(root.join("made"), "agent\n").unwrap();
    let turns: BTreeMap<_, _> = [("a".to_owned(), older), ("b".to_owned(), newer)].into();
    assert_eq!(before_turns(&turns, &root.join("note"), &mut Checkouts::default()), Some(Some("the user's\n".into())));
    assert_eq!(before_turns(&turns, &root.join("made"), &mut Checkouts::default()), Some(None));
}

#[test]
fn a_turn_starting_beside_another_takes_nothing_for_seen() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    assert!(std::process::Command::new("git").args(["init", "-q"]).current_dir(&root).status().unwrap().success());
    let turn = |name: &str, order| {
        let dir = root.join(name);
        Turn::new(Weak::new(), &root, Arc::new(worktree::start_turn(&root, &dir).unwrap()), dir, true, order)
    };
    let mut state = State::default();
    state.turns.insert("older".into(), turn("older", 1));
    state.turns.insert("new".into(), turn("new", 2));
    // The older agent writes while the new turn starts.
    std::fs::write(root.join("made"), "agent\n").unwrap();
    state.take_as_before_prompt("new", ["made".to_owned()].into());
    assert!(state.turns["new"].seen.is_empty());
}

#[test]
fn a_change_on_disk_before_the_prompt_is_not_the_agents() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    assert!(std::process::Command::new("git").args(["init", "-q"]).current_dir(&root).status().unwrap().success());
    let dir = root.join("copies");
    let start = Arc::new(worktree::start_turn(&root, &dir).unwrap());
    let mut turn = Turn::new(Weak::new(), &root, start, dir, true, 1);
    turn.starting = true;
    let mut state = State::default();
    state.turns.insert("turn".into(), turn);
    // Watched all the same, or what the user does now would be missed.
    assert!(state.active() && !state.mid_turn());
    let path = root.join("note");
    let write = |state: &mut State, before: &str, after: &str| {
        std::fs::write(&path, after).unwrap();
        let (before, after) = (before.to_owned(), after.to_owned());
        state.edit(Edit { path: path.clone(), origin: Origin::Disk, absent: false, before, after });
    };
    write(&mut state, "old\n", "the user's\n");
    assert!(state.pending.is_empty() && state.files.is_empty());
    state.turns.get_mut("turn").unwrap().starting = false;
    write(&mut state, "the user's\n", "someone's\n");
    assert_eq!(state.pending.len(), 1);
}

#[test]
fn an_older_text_is_not_used_when_the_later_turn_has_no_copy() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    assert!(std::process::Command::new("git").args(["init", "-q"]).current_dir(&root).status().unwrap().success());
    let turn = |name: &str, order: u64, copied: bool| {
        let dir = root.join(name);
        let mut start = worktree::start_turn(&root, &dir).unwrap();
        if !copied {
            // Past the copy limits: the file is listed with its stamp, without a copy.
            start.saved.clear();
        }
        Turn::new(Weak::new(), &root, Arc::new(start), dir, true, order)
    };
    std::fs::write(root.join("note"), "first\n").unwrap();
    let older = turn("older", 1, true);
    std::fs::write(root.join("note"), "the user's later work\n").unwrap();
    let newer = turn("newer", 2, false);
    let turns: BTreeMap<_, _> = [("a".to_owned(), older), ("b".to_owned(), newer)].into();
    assert_eq!(before_turns(&turns, &root.join("note"), &mut Checkouts::default()), None);
}

#[test]
fn unavailable_stamp_survives_checkpoint_and_is_never_a_new_file() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap();
    assert!(std::process::Command::new("git").args(["init", "-q"]).current_dir(&root).status().unwrap().success());
    let path = root.join("note");
    let file = std::fs::File::create(&path).unwrap();
    file.set_modified(std::time::UNIX_EPOCH - Duration::from_secs(60)).unwrap();
    let dir = root.join("copies");
    let start = worktree::start_turn(&root, &dir).unwrap();
    assert!(start.unknown.contains("note"));
    let start = serde_json::from_value(serde_json::to_value(start).unwrap()).unwrap();
    let turn = Turn::new(Weak::new(), &root, Arc::new(start), dir, true, 1);
    std::fs::write(&path, "edited").unwrap();
    assert_eq!(original(&turn, &path, &mut Checkouts::default()), Some(None));
    let mut state = State::default();
    state.change(path.clone(), Some("buffer"), "edited".into(), Author::Agent);
    assert_eq!(state.files[&path].base.as_deref(), Some("buffer"));
}
