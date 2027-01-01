//! `editor` and `invocation`: open editors, their text and the place a call came from.

use crate::wit_host::*;

impl editor::Host for StoreData {
    fn refresh_line_markers(&mut self, project: Resource<ProjectRes>, path: Option<String>) -> Fallible<()> {
        if let Err(e) = self.host.require_api("editor.refresh-line-markers", 24) {
            return Ok(Err(to_wit(e)));
        }
        let root = &self.table.get(&project)?.root;
        // This signal needs no read grant. Don't probe the filesystem, even for missing files.
        let path = match refresh_path(root, path) {
            Ok(path) => path,
            Err(e) => return Ok(Err(e)),
        };
        Ok(self.host.refresh_line_markers(root, path.as_deref()).map_err(to_wit))
    }

    fn refresh_tab_titles(&mut self, project: Resource<ProjectRes>, path: Option<String>) -> Fallible<()> {
        if let Err(e) = self.host.require_api("editor.refresh-tab-titles", 26) {
            return Ok(Err(to_wit(e)));
        }
        let root = &self.table.get(&project)?.root;
        // Like refresh-line-markers: the signal needs no read grant and probes no files.
        let path = match refresh_path(root, path) {
            Ok(path) => path,
            Err(e) => return Ok(Err(e)),
        };
        Ok(self.host.refresh_tab_titles(root, path.as_deref()).map_err(to_wit))
    }

    fn refresh_inlay_hints(&mut self, project: Resource<ProjectRes>, path: Option<String>) -> Fallible<()> {
        if let Err(e) = self.host.require_api("editor.refresh-inlay-hints", 27) {
            return Ok(Err(to_wit(e)));
        }
        let root = &self.table.get(&project)?.root;
        // Like refresh-line-markers: the signal needs no read grant and probes no files.
        let path = match refresh_path(root, path) {
            Ok(path) => path,
            Err(e) => return Ok(Err(e)),
        };
        Ok(self.host.refresh_inlay_hints(root, path.as_deref()).map_err(to_wit))
    }

    fn document_at(&mut self, project: Resource<ProjectRes>, path: String) -> Fallible<editor::Document> {
        if let Err(error) = self.require(Capability::ProjectRead).and_then(|_| self.require(Capability::EditorRead)) {
            return Ok(Err(error));
        }
        let root = self.table.get(&project)?.root.clone();
        let path = match self.resolve_in_project(&root, &path) {
            Ok(path) => path,
            Err(error) => return Ok(Err(wit::Error::Invalid(error))),
        };
        Ok(match self.host.document(&path) {
            Some((version, text)) => Ok(editor::Document { version, text }),
            None => Err(wit::Error::NotFound(format!("{} is not open", path.display()))),
        })
    }

    fn apply_edits_at(
        &mut self,
        project: Resource<ProjectRes>,
        path: String,
        version: u64,
        edits: Vec<wit::TextEdit>,
    ) -> Fallible<u64> {
        if let Err(error) = self.require(Capability::ProjectRead).and_then(|_| self.require(Capability::EditorWrite)) {
            return Ok(Err(error));
        }
        if edits.len() > MAX_EDITS {
            return Ok(Err(wit::Error::Invalid(format!("more than {MAX_EDITS} edits"))));
        }
        if edits.iter().map(|edit| edit.text.len()).sum::<usize>() > crate::runtime::MAX_TEXT * 8 {
            return Ok(Err(wit::Error::Invalid("edits too large".into())));
        }
        let root = self.table.get(&project)?.root.clone();
        let path = match self.resolve_background_document_in_project(&root, &path) {
            Ok(path) => path,
            Err(error) => return Ok(Err(wit::Error::Invalid(error))),
        };
        let edits = edits
            .into_iter()
            .map(|edit| ide_core::TextEdit {
                range: ide_core::Range::new(pos(edit.range.start), pos(edit.range.end)),
                new_text: edit.text,
            })
            .collect();
        Ok(self.host.apply_edits(None, &path, version, edits).map_err(to_wit))
    }

    fn open_editors(&mut self) -> Fallible<Vec<editor::OpenEditor>> {
        if let Err(e) = self.require(Capability::EditorRead).and_then(|_| self.require_window()) {
            return Ok(Err(e));
        }
        Ok(self
            .host
            .open_editors(self.window()?)
            .map(|items| {
                items
                    .into_iter()
                    .map(|e| editor::OpenEditor {
                        path: e.path,
                        language: e.language,
                        dirty: e.dirty,
                        active: e.active,
                    })
                    .collect()
            })
            .map_err(to_wit))
    }
    fn open(&mut self, path: String, selection: Option<wit::Range>) -> Fallible<()> {
        self.open_editor(path, selection, false)
    }
    fn open_as_text(&mut self, path: String, selection: Option<wit::Range>) -> Fallible<()> {
        self.open_editor(path, selection, true)
    }
}

impl editor::HostTextEditor for StoreData {
    fn set_selections(&mut self, this: Resource<EditorRes>, selections: Vec<wit::Range>) -> Fallible<()> {
        if let Err(e) = self.require_window() {
            return Ok(Err(e));
        }
        if selections.is_empty() || selections.len() > 1000 {
            return Ok(Err(wit::Error::Invalid("requires 1-1000 selections".into())));
        }
        let path = &self.table.get(&this)?.ctx.path;
        Ok(self
            .host
            .editor_ranges(self.window()?, path, selections.into_iter().map(core_range).collect(), false)
            .map_err(to_wit))
    }
    fn reveal(&mut self, this: Resource<EditorRes>, range: wit::Range) -> Fallible<()> {
        if let Err(e) = self.require_window() {
            return Ok(Err(e));
        }
        let path = &self.table.get(&this)?.ctx.path;
        Ok(self.host.editor_ranges(self.window()?, path, vec![core_range(range)], true).map_err(to_wit))
    }

    fn path(&mut self, this: Resource<EditorRes>) -> wasmtime::Result<String> {
        Ok(to_ipc(&self.table.get(&this)?.ctx.path))
    }

    fn language(&mut self, this: Resource<EditorRes>) -> wasmtime::Result<String> {
        Ok(self.table.get(&this)?.ctx.language.clone())
    }

    fn document(&mut self, this: Resource<EditorRes>) -> Fallible<editor::Document> {
        if let Err(e) = self.require(Capability::EditorRead) {
            return Ok(Err(e));
        }
        let path = self.table.get(&this)?.ctx.path.clone();
        Ok(match self.host.document(&path) {
            Some((version, text)) => Ok(editor::Document { version, text }),
            None => Err(wit::Error::NotFound(format!("{} is not open", path.display()))),
        })
    }

    fn selections(&mut self, this: Resource<EditorRes>) -> Fallible<Vec<wit::Range>> {
        if let Err(e) = self.require(Capability::EditorRead) {
            return Ok(Err(e));
        }
        Ok(Ok(self.table.get(&this)?.ctx.selections.iter().map(range_to_wit).collect()))
    }

    fn visible_lines(&mut self, this: Resource<EditorRes>) -> Fallible<Option<(u32, u32)>> {
        if let Err(e) = self.require(Capability::EditorRead) {
            return Ok(Err(e));
        }
        Ok(Ok(self.table.get(&this)?.ctx.visible_lines))
    }

    fn apply_edits(&mut self, this: Resource<EditorRes>, version: u64, edits: Vec<wit::TextEdit>) -> Fallible<u64> {
        if let Err(e) = self.require(Capability::EditorWrite) {
            return Ok(Err(e));
        }
        if edits.len() > MAX_EDITS {
            return Ok(Err(wit::Error::Invalid(format!("more than {MAX_EDITS} edits"))));
        }
        let total: usize = edits.iter().map(|e| e.text.len()).sum();
        if total > crate::runtime::MAX_TEXT * 8 {
            return Ok(Err(wit::Error::Invalid("edits too large".into())));
        }
        let path = self.table.get(&this)?.ctx.path.clone();
        let edits: Vec<ide_core::TextEdit> = edits
            .into_iter()
            .map(|e| ide_core::TextEdit {
                range: ide_core::Range::new(pos(e.range.start), pos(e.range.end)),
                new_text: e.text,
            })
            .collect();
        let client = self.invocation.client.clone();
        Ok(self.host.apply_edits(client.as_deref(), &path, version, edits).map_err(to_wit))
    }

    fn drop(&mut self, rep: Resource<EditorRes>) -> wasmtime::Result<()> {
        self.table.delete(rep)?;
        Ok(())
    }
}

impl invocation::Host for StoreData {}

impl invocation::HostInvocation for StoreData {
    fn project(&mut self, _this: Resource<InvocationRes>) -> wasmtime::Result<Option<Resource<ProjectRes>>> {
        match self.invocation.workspace_root.clone() {
            Some(root) => {
                let generation = self.host.project_generation(&root).unwrap_or(0);
                Ok(Some(self.push(ProjectRes { root, generation })?))
            }
            None => Ok(None),
        }
    }

    fn editor(&mut self, _this: Resource<InvocationRes>) -> wasmtime::Result<Option<Resource<EditorRes>>> {
        match self.invocation.editor.clone() {
            Some(ctx) => Ok(Some(self.push(EditorRes { ctx })?)),
            None => Ok(None),
        }
    }

    fn selected_paths(&mut self, _this: Resource<InvocationRes>) -> wasmtime::Result<Vec<String>> {
        Ok(self.invocation.selected_paths.iter().take(MAX_FIND as usize).map(|p| to_ipc(p)).collect())
    }

    fn git_action_context(
        &mut self,
        _this: Resource<InvocationRes>,
    ) -> wasmtime::Result<Option<invocation::GitActionContext>> {
        if self.require(Capability::VcsRead).is_err()
            || self.host.require_api("invocation.git-action-context", 21).is_err()
        {
            return Ok(None);
        }
        Ok(self.invocation.git_action.as_ref().map(|context| invocation::GitActionContext {
            repositories: context.repositories.clone(),
            branch: context.branch.as_ref().map(|branch| invocation::GitActionBranch {
                name: branch.name.clone(),
                full_ref: branch.full_ref.clone(),
                remote: branch.remote,
            }),
        }))
    }

    fn git_action_commits(
        &mut self,
        _this: Resource<InvocationRes>,
    ) -> wasmtime::Result<Vec<invocation::GitActionCommit>> {
        if self.require(Capability::VcsRead).is_err()
            || self.host.require_api("invocation.git-action-commits", 26).is_err()
        {
            return Ok(Vec::new());
        }
        Ok(self
            .invocation
            .git_action
            .as_ref()
            .map(|context| {
                context
                    .commits
                    .iter()
                    .map(|commit| invocation::GitActionCommit {
                        repository: commit.repository.clone(),
                        hash: commit.hash.clone(),
                        subject: commit.subject.clone(),
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    fn drop(&mut self, rep: Resource<InvocationRes>) -> wasmtime::Result<()> {
        // Owned by the host for the duration of the call.
        let _ = rep;
        Ok(())
    }
}
