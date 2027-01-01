//! Rename.

use crate::*;

/// How often a rename the server withdrew (`ContentModified`) is asked, and the pause between.
pub(crate) const RENAME_ATTEMPTS: u32 = 5;

pub(crate) const RENAME_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(300);

impl LspManager {
    pub async fn prepare_rename(&self, doc: DocId, pos: Pos) -> IdeResult<Option<Range>> {
        let (snap, targets) = self.doc_targets(doc, "rename", |c| c.has("renameProvider")).await?;
        let mut out = Outcome::new();
        for t in &targets {
            match self.prepare_rename_on(&snap, t, pos).await {
                Ok(Some(range)) => return Ok(Some(range)),
                Ok(None) => out.value = Some(None),
                Err(e) => out.fail(e),
            }
        }
        out.finish(None)
    }

    /// What `t` renames at `pos`; one without `prepareRename` renames the word there.
    async fn prepare_rename_on(&self, snap: &DocSnap, t: &Target, pos: Pos) -> IdeResult<Option<Range>> {
        if !t.caps().has_sub("renameProvider", "prepareProvider") {
            return Ok(snap.text.word_range_at(pos));
        }
        let r: Option<lsp::PrepareRenameResponse> =
            self.call(t, "textDocument/prepareRename", snap.pos_params(t, pos), None, DEFAULT_TIMEOUT).await?;
        let conv = self.conv(t.enc());
        Ok(match r {
            None => None,
            Some(lsp::PrepareRenameResponse::Range(r)) => Some(conv.range(&snap.path, r)),
            Some(lsp::PrepareRenameResponse::RangeWithPlaceholder { range, .. }) => Some(conv.range(&snap.path, range)),
            Some(lsp::PrepareRenameResponse::DefaultBehavior { default_behavior }) => {
                if default_behavior {
                    snap.text.word_range_at(pos)
                } else {
                    None
                }
            }
        })
    }

    /// Renames across the project: like [`Self::references_streaming`], files outside the
    /// server's analysis scope that mention the name are opened for the request.
    /// Every server that can rename there does: the Angular server adds the
    /// templates to vtsls's edit, whose own edits win where both change the same text.
    /// Where it can't, see [`angular_rename`].
    pub async fn rename(
        &self,
        doc: DocId,
        pos: Pos,
        new_name: String,
        cancel: CancellationToken,
    ) -> IdeResult<Renamed> {
        let (snap, targets) = self.doc_targets(doc, "rename", |c| c.has("renameProvider")).await?;
        // What the servers are asked about; any of it that changes until their answers are in voids them.
        let texts = angular_rename::beside_typescript(&snap, &targets, pos).then(|| Arc::new(self.open_texts()));
        let (renaming, mut templates) = self.rename_targets(&snap, &targets, pos).await;
        let java = renaming.iter().copied().find(|t| t.server.name == jdtls::SERVER);
        let edits = join_all(renaming.iter().map(|t| self.rename_on(&snap, t, pos, &new_name, &cancel))).await;
        let mut out = Outcome::new();
        let mut incomplete = None;
        for (t, edit) in renaming.iter().zip(edits) {
            // The Angular server may refuse only now, with an empty edit.
            if texts.is_some() && t.server.name == angular::SERVER {
                match &edit {
                    Ok(renamed) if renamed.edit.files.is_empty() => templates = Templates::Refused(t),
                    Ok(_) => {}
                    Err(_) => templates = Templates::Unchecked,
                }
            }
            match edit {
                Ok(renamed) => {
                    incomplete = incomplete.or(renamed.incomplete);
                    match &mut out.value {
                        Some(merged) => convert::merge_workspace_edit(merged, renamed.edit),
                        None => out.value = Some(renamed.edit),
                    }
                }
                // The Angular server's edit alone would leave the TypeScript usages behind.
                Err(e) if texts.is_some() && t.server.name != angular::SERVER => return Err(e),
                Err(e) => out.fail(e),
            }
        }
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        let mut edit = out.finish(WorkspaceEdit::default())?;
        if let Some(t) = java {
            let (files, missing) = self.kotlin_rename_edits(&snap, t, pos, &new_name, &cancel).await;
            edit.files.extend(files);
            incomplete = incomplete.or(missing);
        }
        let left_out = !matches!(templates, Templates::Covered) && !edit.files.is_empty();
        let checked = if left_out && self.may_be_in_templates(&snap, &targets, pos, &cancel).await {
            match (templates, &texts) {
                (Templates::Refused(t), Some(texts)) => {
                    self.rename_in_templates(&snap, t, pos, &new_name, &mut edit, texts.clone(), &cancel).await?
                }
                _ => false,
            }
        } else {
            true
        };
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        if texts.is_some_and(|texts| self.changed_since(&texts, &edit)) {
            return Err(IdeError::new(ErrorKind::OutOfSync, "a file changed while computing rename; request it again"));
        }
        if !checked {
            incomplete = incomplete.or(Some(ReferencesIncomplete::ServerFailed));
        }
        Ok(Renamed { preview: false, edit, incomplete })
    }

    /// The servers that can rename at `pos`, the first one when none can (a
    /// single one is asked without `prepareRename`), and who renames the templates.
    async fn rename_targets<'t>(
        &self,
        snap: &DocSnap,
        targets: &'t [Target],
        pos: Pos,
    ) -> (Vec<&'t Target>, Templates<'t>) {
        let mut templates = Templates::Covered;
        if targets.len() > 1 {
            let prepared = join_all(targets.iter().map(|t| self.prepare_rename_on(snap, t, pos))).await;
            if angular_rename::beside_typescript(snap, targets, pos)
                && let Some((t, r)) = targets.iter().zip(&prepared).find(|(t, _)| t.server.name == angular::SERVER)
            {
                templates = match r {
                    Ok(Some(_)) => Templates::Covered,
                    Ok(None) => Templates::Refused(t),
                    Err(_) => Templates::Unchecked,
                };
            }
            let able: Vec<&Target> =
                targets.iter().zip(prepared).filter(|(_, r)| matches!(r, Ok(Some(_)))).map(|(t, _)| t).collect();
            // CSS Modules Kit (vtsls) renames a class in the stylesheet and its scripts; the CSS
            // server's own edit replaces the whole selector (`.button`) and would drop the dot.
            if able.iter().any(|t| t.server.name == "vtsls") {
                return (able.into_iter().filter(|t| t.server.name != CSS_SERVER).collect(), templates);
            }
            if !able.is_empty() {
                return (able, templates);
            }
        }
        (vec![&targets[0]], templates)
    }

    async fn rename_on(
        &self,
        snap: &DocSnap,
        t: &Target,
        pos: Pos,
        new_name: &str,
        cancel: &CancellationToken,
    ) -> IdeResult<Renamed> {
        let query = || async {
            let mut params = snap.pos_params(t, pos);
            params["newName"] = json!(new_name);
            // A server still analysing an edit withdraws the rename (`ContentModified`, which
            // arrives as a cancellation). The user asked for it: ask again shortly instead of
            // dropping it without a word, and say why if it keeps being withdrawn.
            let mut attempt = 0;
            let r: Option<lsp::WorkspaceEdit> = loop {
                match self.call(t, "textDocument/rename", params.clone(), Some(cancel), LONG_TIMEOUT).await {
                    Err(e) if e.kind == ide_core::error::ErrorKind::Cancelled && !cancel.is_cancelled() => {
                        attempt += 1;
                        if attempt >= RENAME_ATTEMPTS {
                            return Err(IdeError::invalid(format!(
                                "{} was still analysing a change and withdrew the rename; try again",
                                t.server.name
                            )));
                        }
                        tokio::time::sleep(RENAME_RETRY_DELAY).await;
                    }
                    r => break r?,
                }
            };
            Ok(r.map(|e| convert::workspace_edit(&self.conv(t.enc()), e)).unwrap_or_default())
        };
        // The Angular server renames in the file's own project only, whatever is open.
        if t.server.name == angular::SERVER {
            let edit = query().await?;
            let empty = edit.files.is_empty();
            let w = scope::Widened::only((), empty, &t.server);
            return Ok(Renamed { preview: false, edit, incomplete: w.incomplete });
        }
        let files = |e: &WorkspaceEdit| {
            e.files
                .iter()
                .filter_map(|f| match f {
                    ide_core::FileEdit::Edit { path, .. } => Some(path.to_path_buf()),
                    _ => None,
                })
                .collect()
        };
        let w = self.widened(snap, t, pos, cancel, query, files, |_| {}).await?;
        // The second edit covers the first: its files stay analysed.
        let mut edit = w.second.unwrap_or(w.first);
        let mut more: BTreeMap<PathBuf, Vec<TextEdit>> = BTreeMap::new();
        for l in self.go_mentions_beyond_search(snap, t, pos, cancel, false).await.locations {
            more.entry(l.path.to_path_buf())
                .or_default()
                .push(TextEdit { range: l.range, new_text: new_name.to_owned() });
        }
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        let files =
            more.into_iter().map(|(path, edits)| ide_core::FileEdit::Edit { path: path.into(), edits, version: None });
        convert::merge_workspace_edit(&mut edit, WorkspaceEdit { files: files.collect(), ..Default::default() });
        Ok(Renamed { preview: false, edit, incomplete: w.incomplete })
    }
}
