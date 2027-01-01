//! Change lists and the commit messages used before, both kept per repository in files of the IDE.

use crate::vcs::git::*;

impl Git {
    pub(super) fn remember(&mut self, message: String) {
        let key = self.key.clone();
        self.remember_for(key.as_deref(), message);
    }

    /// Puts `message` first in the message history of the project `key`.
    pub(super) fn remember_for(&mut self, key: Option<&Path>, message: String) {
        let own = self.key.as_deref() == key;
        let mut history = if own { std::mem::take(&mut self.history) } else { key_history(&self.backend, key) };
        let message = message.trim().to_owned();
        history.retain(|m| *m != message);
        history.insert(0, message);
        history.truncate(50);
        save_history(&self.backend, key, &history);
        if own {
            self.history = history;
        }
    }

    /// Changes the change lists; files not yet assigned are pinned to the active list first so a
    /// new active list does not take them over.
    pub fn edit_lists(&mut self, edit: impl FnOnce(&mut ChangelistState), cx: &mut Context<Self>) {
        let rels: Vec<String> = self.changes.iter().map(|c| c.rel_path.clone()).collect();
        for rel in rels {
            let id = list_of(&self.lists, &rel).to_owned();
            self.lists.files.insert(rel, id);
        }
        edit(&mut self.lists);
        self.lists_edits += 1;
        // Written before returning so saves land in order, and never into another project than the one shown.
        let saved = (|| {
            let (host, window) = (&self.backend.host, &self.backend.window);
            host.require_trust(window)?;
            if self.key.as_deref() != Some(host.project_root(window)?.as_path()) {
                return Err(ide_core::IdeError::new(
                    ErrorKind::Unavailable,
                    "The project changed: the changelists were not saved",
                ));
            }
            vcs::vcs_changelists_save(host, window, self.lists.clone())
        })();
        if let Err(e) = saved {
            self.fail(e.message, cx);
        }
        cx.notify();
    }

    /// Puts `paths` into the list `name`, adding it unless it exists; only a list added here is remembered for removal.
    pub(in crate::vcs::git) fn list_paths(&mut self, name: &str, paths: &[String], cx: &mut Context<Self>) {
        let mut created = None;
        self.edit_lists(
            |state| {
                let id = match state.lists.iter().find(|l| l.name == name) {
                    Some(list) => list.id.clone(),
                    None => {
                        let id = add_list(state, name);
                        created = Some(id.clone());
                        id
                    }
                };
                move_files(state, paths, &id);
            },
            cx,
        );
        if let Some(id) = created {
            self.auto_list = Some((id, name.to_owned()));
        }
    }

    /// Removes the automatic list once no Cherry-pick or Revert is in progress and none of its files is changed;
    /// a list the user made active, renamed or filled with files that are still changed stays.
    pub(in crate::vcs::git) fn drop_auto_list(&mut self, auto: &(String, String), cx: &mut Context<Self>) {
        if self.auto_list.as_ref() != Some(auto) || stopped_operation(self.info.as_ref()) {
            return;
        }
        let (id, name) = auto;
        let kept =
            self.lists.lists.iter().find(|l| &l.id == id).is_some_and(|l| &l.name == name) && self.lists.active != *id;
        if kept && self.changes.iter().any(|c| list_of(&self.lists, &c.rel_path) == id) {
            return;
        }
        self.auto_list = None;
        if kept {
            self.edit_lists(|state| _ = remove_list(state, id), cx);
        }
    }
}

/// The change list a file belongs to: its own, or the active one.
pub fn list_of<'a>(state: &'a ChangelistState, rel: &str) -> &'a str {
    state.files.get(rel).filter(|id| state.lists.iter().any(|l| &l.id == *id)).unwrap_or(&state.active)
}

pub fn move_files(state: &mut ChangelistState, rels: &[String], id: &str) {
    if state.lists.iter().any(|l| l.id == id) {
        for rel in rels {
            state.files.insert(rel.clone(), id.to_owned());
        }
    }
}

/// Adds a list named `name` and returns its id.
pub fn add_list(state: &mut ChangelistState, name: &str) -> String {
    let n = state.lists.iter().filter_map(|l| l.id.strip_prefix("list-")?.parse::<u32>().ok()).max().unwrap_or(0) + 1;
    let id = format!("list-{n}");
    state.lists.push(ide_vcs::Changelist {
        id: id.clone(),
        name: name.trim().to_owned(),
        comment: String::new(),
        applied_commit: None,
    });
    id
}

/// Moves `rels` to the list named `name` (in any case), adding it when there is none.
pub fn move_to_named(state: &mut ChangelistState, rels: &[String], name: &str) {
    if rels.is_empty() {
        return;
    }
    let known = state.lists.iter().find(|l| l.name.to_lowercase() == name.trim().to_lowercase()).map(|l| l.id.clone());
    let id = known.unwrap_or_else(|| add_list(state, name));
    move_files(state, rels, &id);
}

/// Removes a list that is not the active one; its files go back to the active list.
pub fn remove_list(state: &mut ChangelistState, id: &str) -> bool {
    if id == state.active || !state.lists.iter().any(|l| l.id == id) {
        return false;
    }
    state.lists.retain(|l| l.id != id);
    state.files.retain(|_, v| v != id);
    true
}

fn history_file(backend: &Backend, root: &Path) -> PathBuf {
    keyed_file(backend, root, "commit-messages")
}

pub(in crate::vcs::git) fn load_json<T: serde::de::DeserializeOwned>(file: &Path) -> Option<T> {
    std::fs::read(file).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok())
}

pub(in crate::vcs::git) fn keyed_file(backend: &Backend, root: &Path, dir: &str) -> PathBuf {
    let hash = root
        .to_string_lossy()
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
    backend.dirs.data.join(dir).join(format!("{hash:016x}.json"))
}

pub(in crate::vcs::git) fn key_history(backend: &Backend, root: Option<&Path>) -> Vec<String> {
    root.and_then(|r| std::fs::read(history_file(backend, r)).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn save_history(backend: &Backend, root: Option<&Path>, history: &[String]) {
    let Some(root) = root else { return };
    let file = history_file(backend, root);
    if let Err(e) = save_json(&file, &history.to_vec()) {
        tracing::warn!("commit message history {}: {}", file.display(), e.message);
    }
}

/// Writes what [`load_json`] reads; a file it could not load is kept beside the new one.
pub(in crate::vcs::git) fn save_json<T: serde::Serialize + serde::de::DeserializeOwned>(
    file: &Path,
    value: &T,
) -> IdeResult<()> {
    ide_core::user_file::keep_damaged::<T>(file)?;
    file.parent().map_or(Ok(()), std::fs::create_dir_all)?;
    Ok(std::fs::write(file, serde_json::to_vec(value).unwrap_or_default())?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_damaged_list_is_kept_beside_the_new_one() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("commit-messages/p.json");
        save_json(&file, &vec!["first".to_owned()]).unwrap();
        std::fs::write(&file, "[\"fix: ").unwrap();
        save_json(&file, &vec!["second".to_owned()]).unwrap();
        assert_eq!(load_json::<Vec<String>>(&file).unwrap(), ["second"]);
        assert_eq!(std::fs::read_to_string(dir.path().join("commit-messages/p.json.damaged")).unwrap(), "[\"fix: ");
    }

    #[test]
    fn change_lists_assign_add_and_remove() {
        let mut state = ChangelistState::initial();
        assert_eq!(list_of(&state, "a.txt"), "default");
        let id = add_list(&mut state, " Work ");
        assert_eq!(state.lists[1].name, "Work");
        move_files(&mut state, &["a.txt".into()], &id);
        move_files(&mut state, &["b.txt".into()], "nope");
        assert_eq!((list_of(&state, "a.txt"), list_of(&state, "b.txt")), (id.as_str(), "default"));
        assert!(!remove_list(&mut state, "default"));
        assert!(remove_list(&mut state, &id));
        assert_eq!(list_of(&state, "a.txt"), "default");
    }
}
