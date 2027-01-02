//! Completion, actions, rename, hovers, hints and the other answers about a document.

use super::*;

/// Most ghost text variants one plugin may return (more are dropped).
const MAX_INLINE_SUGGESTIONS: usize = 8;

/// Most items one provider call may return (more are dropped).
pub(crate) const MAX_PROVIDER_ITEMS: usize = 10_000;

const MAX_SEMANTIC_TOKENS: usize = 1 << 16;

const MAX_TOKEN_MODIFIERS: usize = 8;

const MAX_HOVER_BYTES: usize = 64 * 1024;

fn project_view_node_to_wit(node: &crate::ProjectViewNativeNode) -> wit_pv::NativeNode {
    wit_pv::NativeNode {
        id: node.id.clone(),
        path: node.path.clone(),
        label: node.label.clone(),
        kind: match node.kind {
            crate::ProjectViewNodeKind::File => wit_pv::NodeKind::File,
            crate::ProjectViewNodeKind::Directory => wit_pv::NodeKind::Directory,
        },
    }
}

fn project_view_node_from_wit(node: wit_pv::ProjectionNode) -> crate::ProjectViewProjectionNode {
    use crate::ProjectViewProjectionNode::{ExistingNode, VirtualFolder};
    let wit_pv::ProjectionNode { id, parent, kind } = node;
    match kind {
        wit_pv::ProjectionKind::ExistingNode => ExistingNode { id, parent },
        wit_pv::ProjectionKind::VirtualFolder(folder) => {
            VirtualFolder { id, parent, label: folder.label, icon: folder.icon }
        }
    }
}

/// Most additional edits of a completion item.
const MAX_ADDITIONAL_EDITS: usize = 100;

/// Longest text a completion item or inline suggestion inserts.
const MAX_INSERT_TEXT: usize = 64 << 10;

/// Whether a completion is within the limits. One over them is left out rather than cut short:
/// the range it replaces would lose whatever the cut removed.
fn completion_fits(insert_text: &str, additional_edits: &[wit_types::TextEdit]) -> bool {
    insert_text.len() <= MAX_INSERT_TEXT && additional_edits.len() <= MAX_ADDITIONAL_EDITS
}

pub(crate) fn edit_from_wit(e: wit_types::TextEdit) -> ide_core::TextEdit {
    ide_core::TextEdit { range: range_from_wit(e.range), new_text: e.text }
}

fn code_action_from_wit(a: wit_prov::CodeAction) -> CodeAction {
    CodeAction {
        title: clip(a.title, MAX_TITLE),
        kind: a.kind.map(|k| clip(k, 64)),
        preferred: a.preferred,
        edits: a
            .edits
            .into_iter()
            .map(|f| (std::path::PathBuf::from(f.path), f.edits.into_iter().map(edit_from_wit).collect()))
            .collect(),
        operations: Vec::new(),
        open: None,
        data: a.data.map(|d| clip(d, 64 << 10)),
        file_action: false,
    }
}

pub(crate) fn code_action_to_wit(a: &CodeAction) -> wit_prov::CodeAction {
    wit_prov::CodeAction {
        title: a.title.clone(),
        kind: a.kind.clone(),
        preferred: a.preferred,
        edits: a
            .edits
            .iter()
            .map(|(path, edits)| wit_prov::FileEdit {
                path: to_ipc(path),
                edits: edits
                    .iter()
                    .map(|e| wit_types::TextEdit { range: range_to_wit(e.range), text: e.new_text.clone() })
                    .collect(),
            })
            .collect(),
        data: a.data.clone(),
    }
}

const MAX_FILE_OPERATIONS: usize = 1000;

fn file_action_doc(doc: &ProviderDocument) -> wit_fa::Document {
    wit_fa::Document {
        path: to_ipc(&doc.path),
        language: doc.language.clone(),
        version: doc.version,
        text: doc.text.clone(),
    }
}

fn file_action_from_wit(a: wit_fa::FileAction) -> CodeAction {
    CodeAction {
        title: clip(a.title, MAX_TITLE),
        kind: a.kind.map(|k| clip(k, 64)),
        preferred: a.preferred,
        edits: a
            .edits
            .into_iter()
            .map(|f| (std::path::PathBuf::from(f.path), f.edits.into_iter().map(edit_from_wit).collect()))
            .collect(),
        operations: a.operations.into_iter().take(MAX_FILE_OPERATIONS).map(operation_from_wit).collect(),
        open: a.open.map(std::path::PathBuf::from),
        data: a.data.map(|d| clip(d, 64 << 10)),
        file_action: true,
    }
}

fn file_action_to_wit(a: &CodeAction) -> wit_fa::FileAction {
    wit_fa::FileAction {
        title: a.title.clone(),
        kind: a.kind.clone(),
        preferred: a.preferred,
        operations: a
            .operations
            .iter()
            .map(|op| match op {
                FileOperation::Create { path, text, overwrite } => wit_fa::FileOperation::Create(wit_fa::CreateFile {
                    path: to_ipc(path),
                    text: text.clone(),
                    overwrite: *overwrite,
                }),
                FileOperation::Rename { from, to } => {
                    wit_fa::FileOperation::Rename(wit_fa::RenameFile { path: to_ipc(from), new_path: to_ipc(to) })
                }
                FileOperation::Delete { path } => {
                    wit_fa::FileOperation::Delete(wit_fa::DeleteFile { path: to_ipc(path) })
                }
            })
            .collect(),
        edits: a
            .edits
            .iter()
            .map(|(path, edits)| wit_fa::FileEdit {
                path: to_ipc(path),
                edits: edits
                    .iter()
                    .map(|e| wit_types::TextEdit { range: range_to_wit(e.range), text: e.new_text.clone() })
                    .collect(),
            })
            .collect(),
        open: a.open.as_deref().map(to_ipc),
        data: a.data.clone(),
    }
}

fn operation_from_wit(op: wit_fa::FileOperation) -> FileOperation {
    match op {
        wit_fa::FileOperation::Create(c) => {
            FileOperation::Create { path: c.path.into(), text: c.text, overwrite: c.overwrite }
        }
        wit_fa::FileOperation::Rename(r) => FileOperation::Rename { from: r.path.into(), to: r.new_path.into() },
        wit_fa::FileOperation::Delete(d) => FileOperation::Delete { path: d.path.into() },
    }
}

impl Runtime {
    fn invocation_for_path(&self, path: &Path) -> Invocation {
        Invocation { workspace_root: self.store.data().host.project_of(path), ..Invocation::default() }
    }

    fn provider_call<R>(
        &mut self,
        path: &Path,
        timeout: Duration,
        f: impl FnOnce(&wit_prov::Guest, &mut Store<StoreData>) -> wasmtime::Result<R>,
    ) -> Result<R, CallError> {
        if self.exports.providers.is_none() {
            return Err(CallError::missing_export("providers"));
        }
        let invocation = self.invocation_for_path(path);
        self.call(invocation, timeout, |e, store| f(exported(&e.providers)?, store))
    }

    pub fn provide_completion(
        &mut self,
        doc: &ProviderDocument,
        at: ide_core::Pos,
        trigger: Option<&str>,
        timeout: Duration,
    ) -> Result<Vec<CompletionItem>, CallError> {
        Ok(self.provide_completion_list(doc, at, trigger, timeout)?.0)
    }

    /// Completion items and whether the plugin marked them incomplete: from the
    /// `completion-list-provider` export (API 1.16) when the plugin has it, else
    /// from `providers.completion`, which is never incomplete.
    pub fn provide_completion_list(
        &mut self,
        doc: &ProviderDocument,
        at: ide_core::Pos,
        trigger: Option<&str>,
        timeout: Duration,
    ) -> Result<(Vec<CompletionItem>, bool), CallError> {
        macro_rules! item {
            ($i:expr) => {{
                let i = $i;
                CompletionItem {
                    label: clip(i.label, MAX_TITLE),
                    detail: i.detail.map(|d| clip(d, MAX_TITLE)),
                    kind: i.kind.map(|k| clip(k, 32)),
                    insert_text: i.insert_text,
                    snippet: i.snippet,
                    replace: i.replace.map(range_from_wit),
                    sort_text: i.sort_text.map(|t| clip(t, 64)),
                    filter_text: i.filter_text.map(|t| clip(t, MAX_TITLE)),
                    documentation: i.documentation.map(|d| clip(d, 16 << 10)),
                    additional_edits: i.additional_edits.into_iter().map(edit_from_wit).collect(),
                }
            }};
        }
        if self.exports.completion_list.is_some() {
            let d = wit_cl::Document {
                path: to_ipc(&doc.path),
                language: doc.language.clone(),
                version: doc.version,
                text: doc.text.clone(),
            };
            let invocation = self.invocation_for_path(&doc.path);
            let list = self.call(invocation, timeout, |exports, store| {
                exported(&exports.completion_list)?.call_completion(store, &d, pos_to_wit(at), trigger)
            })?;
            let items = list
                .items
                .into_iter()
                .take(MAX_PROVIDER_ITEMS)
                .filter(|i| completion_fits(&i.insert_text, &i.additional_edits))
                .map(|i| item!(i))
                .collect();
            return Ok((items, list.incomplete));
        }
        let d = doc_to_wit(doc);
        let items = self.provider_call(&doc.path, timeout, |p, s| p.call_completion(s, &d, pos_to_wit(at), trigger))?;
        let items = items
            .into_iter()
            .take(MAX_PROVIDER_ITEMS)
            .filter(|i| completion_fits(&i.insert_text, &i.additional_edits))
            .map(|i| item!(i))
            .collect();
        Ok((items, false))
    }

    /// Completion items carrying opaque `resolve` tokens (`completion-resolve-provider`, API 1.21),
    /// falling back to `provide_completion_list` with `data: None`.
    pub fn provide_completion_resolve_list(
        &mut self,
        doc: &ProviderDocument,
        at: ide_core::Pos,
        trigger: Option<&str>,
        timeout: Duration,
    ) -> Result<PluginResolvableCompletionList, CallError> {
        if self.exports.completion_resolve.is_some() {
            let d = wit_cr::Document {
                path: to_ipc(&doc.path),
                language: doc.language.clone(),
                version: doc.version,
                text: doc.text.clone(),
            };
            let list = self.call(Invocation::default(), timeout, |exports, store| {
                exported(&exports.completion_resolve)?.call_completion(store, &d, pos_to_wit(at), trigger)
            })?;
            let items = list
                .items
                .into_iter()
                .take(MAX_PROVIDER_ITEMS)
                .filter(|r| completion_fits(&r.item.insert_text, &r.item.additional_edits))
                .map(|r| PluginCompletionItemRef {
                    item: CompletionItem {
                        label: clip(r.item.label, MAX_TITLE),
                        detail: r.item.detail.map(|d| clip(d, MAX_TITLE)),
                        kind: r.item.kind.map(|k| clip(k, 32)),
                        insert_text: r.item.insert_text,
                        snippet: r.item.snippet,
                        replace: r.item.replace.map(range_from_wit),
                        sort_text: r.item.sort_text.map(|t| clip(t, 64)),
                        filter_text: r.item.filter_text.map(|t| clip(t, MAX_TITLE)),
                        documentation: r.item.documentation.map(|d| clip(d, 16 << 10)),
                        additional_edits: r.item.additional_edits.into_iter().map(edit_from_wit).collect(),
                    },
                    data: r.data.map(|d| clip(d, 64 << 10)),
                })
                .collect();
            return Ok(PluginResolvableCompletionList { items, incomplete: list.incomplete });
        }
        let (items, incomplete) = self.provide_completion_list(doc, at, trigger, timeout)?;
        Ok(PluginResolvableCompletionList {
            items: items.into_iter().map(|item| PluginCompletionItemRef { item, data: None }).collect(),
            incomplete,
        })
    }

    /// Resolves details/edits of a completion item previously listed with `data` (API 1.21).
    /// More edits than the limit are all left out, so the item keeps the ones it was listed with.
    pub fn resolve_completion_item(
        &mut self,
        doc: &ProviderDocument,
        item_ref: &PluginCompletionItemRef,
        invocation: Invocation,
        timeout: Duration,
    ) -> Result<CompletionItem, CallError> {
        if self.exports.completion_resolve.is_none() {
            return Err(CallError::missing_export("completion-resolve-provider"));
        }
        let d = wit_cr::Document {
            path: to_ipc(&doc.path),
            language: doc.language.clone(),
            version: doc.version,
            text: doc.text.clone(),
        };
        let req = wit_cr::CompletionItemRef {
            item: wit_cr::CompletionItem {
                label: item_ref.item.label.clone(),
                detail: item_ref.item.detail.clone(),
                kind: item_ref.item.kind.clone(),
                insert_text: item_ref.item.insert_text.clone(),
                snippet: item_ref.item.snippet,
                replace: item_ref.item.replace.map(range_to_wit),
                sort_text: item_ref.item.sort_text.clone(),
                filter_text: item_ref.item.filter_text.clone(),
                documentation: item_ref.item.documentation.clone(),
                additional_edits: item_ref
                    .item
                    .additional_edits
                    .iter()
                    .map(|e| wit_types::TextEdit { range: range_to_wit(e.range), text: e.new_text.clone() })
                    .collect(),
            },
            data: item_ref.data.clone(),
        };
        let resolved = self.call(invocation, timeout, |exports, store| {
            exported(&exports.completion_resolve)?.call_resolve(store, &d, &req)
        })?;
        resolved
            .map(|i| CompletionItem {
                label: clip(i.label, MAX_TITLE),
                detail: i.detail.map(|d| clip(d, MAX_TITLE)),
                kind: i.kind.map(|k| clip(k, 32)),
                insert_text: clip(i.insert_text, MAX_INSERT_TEXT),
                snippet: i.snippet,
                replace: i.replace.map(range_from_wit),
                sort_text: i.sort_text.map(|t| clip(t, 64)),
                filter_text: i.filter_text.map(|t| clip(t, MAX_TITLE)),
                documentation: i.documentation.map(|d| clip(d, 16 << 10)),
                additional_edits: if i.additional_edits.len() <= MAX_ADDITIONAL_EDITS {
                    i.additional_edits.into_iter().map(edit_from_wit).collect()
                } else {
                    Vec::new()
                },
            })
            .map_err(|e| CallError::Guest(e.into()))
    }

    /// Ghost text variants, best first: `inline-suggestions-provider` (API 1.26) when
    /// exported, else `providers.inline-completion`'s one suggestion.
    pub fn provide_inline_completion(
        &mut self,
        doc: &ProviderDocument,
        at: ide_core::Pos,
        timeout: Duration,
    ) -> Result<Vec<InlineSuggestion>, CallError> {
        let found: Vec<_> = if self.exports.inline_suggestions.is_some() {
            let d = wit_is::Document {
                path: to_ipc(&doc.path),
                language: doc.language.clone(),
                version: doc.version,
                text: doc.text.clone(),
            };
            let invocation = self.invocation_for_path(&doc.path);
            let list = self.call(invocation, timeout, |exports, store| {
                exported(&exports.inline_suggestions)?.call_inline_completions(store, &d, pos_to_wit(at))
            })?;
            list.into_iter().map(|s| (s.insert_text, s.replace)).collect()
        } else {
            let d = doc_to_wit(doc);
            let s = self.provider_call(&doc.path, timeout, |p, s| p.call_inline_completion(s, &d, pos_to_wit(at)))?;
            s.into_iter().map(|s| (s.insert_text, s.replace)).collect()
        };
        Ok(found
            .into_iter()
            .take(MAX_INLINE_SUGGESTIONS)
            .filter(|(text, _)| completion_fits(text, &[]))
            .map(|(insert_text, replace)| InlineSuggestion { insert_text, replace: replace.map(range_from_wit) })
            .collect())
    }

    pub fn provide_code_actions(
        &mut self,
        doc: &ProviderDocument,
        selection: ide_core::Range,
        timeout: Duration,
    ) -> Result<Vec<CodeAction>, CallError> {
        let mut out = Vec::new();
        if self.exports.providers.is_some() {
            let d = doc_to_wit(doc);
            let actions =
                self.provider_call(&doc.path, timeout, |p, s| p.call_code_actions(s, &d, range_to_wit(selection)))?;
            out.extend(actions.into_iter().take(MAX_PROVIDER_ITEMS).map(code_action_from_wit));
        }
        if self.exports.file_actions.is_some() {
            let d = file_action_doc(doc);
            let invocation = self.invocation_for_path(&doc.path);
            let actions = self.call(invocation, timeout, |e, store| {
                exported(&e.file_actions)?.call_code_actions(store, &d, range_to_wit(selection))
            })?;
            out.extend(actions.into_iter().take(MAX_PROVIDER_ITEMS).map(file_action_from_wit));
        }
        if out.is_empty() && self.exports.providers.is_none() {
            return Err(CallError::missing_export("providers"));
        }
        Ok(out)
    }

    /// The edits of an action `provide_code_actions` returned with `data`.
    pub fn resolve_code_action(
        &mut self,
        doc: &ProviderDocument,
        action: &CodeAction,
        invocation: Invocation,
        timeout: Duration,
    ) -> Result<CodeAction, CallError> {
        let prompt_client = invocation.client.clone();
        let call_invocation = Invocation {
            workspace_root: invocation.workspace_root.or_else(|| self.store.data().host.project_of(&doc.path)),
            ..Invocation::default()
        };
        if action.file_action {
            if self.exports.file_actions.is_none() {
                return Err(CallError::missing_export("file-actions"));
            }
            let d = file_action_doc(doc);
            let a = file_action_to_wit(action);
            let resolved = self.call(call_invocation, timeout, |e, store| {
                store.data_mut().action_prompt_client = prompt_client;
                exported(&e.file_actions)?.call_resolve(store, &d, &a)
            })?;
            return resolved.map(file_action_from_wit).map_err(|e| CallError::Guest(e.into()));
        }
        let d = doc_to_wit(doc);
        let a = code_action_to_wit(action);
        if self.exports.providers.is_none() {
            return Err(CallError::missing_export("providers"));
        }
        let resolved = self.call(call_invocation, timeout, |e, store| {
            store.data_mut().action_prompt_client = prompt_client;
            exported(&e.providers)?.call_resolve_code_action(store, &d, &a)
        })?;
        resolved.map(code_action_from_wit).map_err(|e| CallError::Guest(e.into()))
    }

    pub fn provide_definition(
        &mut self,
        doc: &ProviderDocument,
        at: ide_core::Pos,
        timeout: Duration,
    ) -> Result<Vec<Location>, CallError> {
        let d = doc_to_wit(doc);
        let locations = self.provider_call(&doc.path, timeout, |p, s| p.call_definition(s, &d, pos_to_wit(at)))?;
        Ok(locations.into_iter().take(MAX_PROVIDER_ITEMS).map(location_from_wit).collect())
    }

    pub fn provide_line_markers(
        &mut self,
        doc: &ProviderDocument,
        timeout: Duration,
    ) -> Result<Vec<LineMarker>, CallError> {
        let d = doc_to_wit(doc);
        let markers = self.provider_call(&doc.path, timeout, |p, s| p.call_line_markers(s, &d))?;
        Ok(markers
            .into_iter()
            .take(MAX_PROVIDER_ITEMS)
            .map(|m| LineMarker {
                line: m.line,
                icon: m.icon.map(|i| clip(i, 256)),
                tooltip: clip(m.tooltip, 1024),
                target: m.target.map(location_from_wit),
            })
            .collect())
    }

    pub fn provide_semantic_tokens(
        &mut self,
        doc: &ProviderDocument,
        timeout: Duration,
    ) -> Result<Vec<SemanticToken>, CallError> {
        if self.exports.semantic.is_none() {
            return Err(CallError::missing_export("semantic-tokens-provider"));
        }
        let d = wit_sem::Document {
            path: to_ipc(&doc.path),
            language: doc.language.clone(),
            version: doc.version,
            text: doc.text.clone(),
        };
        let invocation = self.invocation_for_path(&doc.path);
        let tokens =
            self.call(invocation, timeout, |e, store| exported(&e.semantic)?.call_semantic_tokens(store, &d))?;
        Ok(tokens
            .into_iter()
            .take(MAX_SEMANTIC_TOKENS)
            .map(|t| SemanticToken {
                range: range_from_wit(t.range),
                kind: clip(t.kind, 32),
                modifiers: t.modifiers.into_iter().take(MAX_TOKEN_MODIFIERS).map(|m| clip(m, 32)).collect(),
            })
            .collect())
    }

    /// The separately exported policy may refuse a rename or validate its proposed name.
    pub fn check_rename_policy(
        &mut self,
        doc: &ProviderDocument,
        at: ide_core::Pos,
        new_name: Option<&str>,
        invocation: Invocation,
        timeout: Duration,
    ) -> Result<crate::RenamePolicyDecision, CallError> {
        if self.exports.rename_policy.is_none() {
            return Err(CallError::missing_export("rename-policy-provider"));
        }
        let d = wit_rename_policy::Document {
            path: to_ipc(&doc.path),
            language: doc.language.clone(),
            version: doc.version,
            text: doc.text.clone(),
        };
        let decision = self.call(invocation, timeout, |e, store| {
            exported(&e.rename_policy)?.call_check(store, &d, pos_to_wit(at), new_name)
        })?;
        Ok(match decision {
            wit_rename_policy::Decision::NotApplicable => crate::RenamePolicyDecision::NotApplicable,
            wit_rename_policy::Decision::Allowed => crate::RenamePolicyDecision::Allowed,
            wit_rename_policy::Decision::Rejected(reason) => {
                crate::RenamePolicyDecision::Rejected(clip(reason, MAX_TITLE))
            }
        })
    }

    /// Checks whether `at` can be renamed by this plugin (`rename-provider`, API 1.21).
    pub fn provide_prepare_rename(
        &mut self,
        doc: &ProviderDocument,
        at: ide_core::Pos,
        invocation: Invocation,
        timeout: Duration,
    ) -> Result<Option<PrepareRenameResult>, CallError> {
        if self.exports.rename.is_none() {
            return Err(CallError::missing_export("rename-provider"));
        }
        let d = wit_rename::Document {
            path: to_ipc(&doc.path),
            language: doc.language.clone(),
            version: doc.version,
            text: doc.text.clone(),
        };
        let res = self.call(invocation, timeout, |exports, store| {
            exported(&exports.rename)?.call_prepare_rename(store, &d, pos_to_wit(at))
        })?;
        Ok(res.map(|r| PrepareRenameResult {
            range: range_from_wit(r.range),
            placeholder: r.placeholder.map(|p| clip(p, MAX_TITLE)),
        }))
    }

    /// Computes workspace rename edits for the symbol at `at` (`rename-provider`, API 1.21).
    pub fn provide_rename(
        &mut self,
        doc: &ProviderDocument,
        at: ide_core::Pos,
        new_name: &str,
        invocation: Invocation,
        timeout: Duration,
    ) -> Result<Vec<(PathBuf, Vec<ide_core::TextEdit>)>, CallError> {
        if self.exports.rename.is_none() {
            return Err(CallError::missing_export("rename-provider"));
        }
        let d = wit_rename::Document {
            path: to_ipc(&doc.path),
            language: doc.language.clone(),
            version: doc.version,
            text: doc.text.clone(),
        };
        let res = self.call(invocation, timeout, |exports, store| {
            exported(&exports.rename)?.call_rename(store, &d, pos_to_wit(at), new_name)
        })?;
        res.map(|files| {
            files
                .into_iter()
                .take(MAX_PROVIDER_ITEMS)
                .map(|f| (PathBuf::from(f.path), f.edits.into_iter().map(edit_from_wit).collect()))
                .collect()
        })
        .map_err(|e| CallError::Guest(e.into()))
    }

    pub fn provide_diagnostics(
        &mut self,
        doc: &ProviderDocument,
        timeout: Duration,
    ) -> Result<Vec<ide_core::Diagnostic>, CallError> {
        use crate::wit_host::diagnostics_bindings::exports::openidea::plugin::diagnostics_provider as w;
        if self.exports.diagnostics.is_none() {
            return Err(CallError::missing_export("diagnostics-provider"));
        }
        let d = w::Document {
            path: to_ipc(&doc.path),
            language: doc.language.clone(),
            version: doc.version,
            text: doc.text.clone(),
        };
        let invocation = self.invocation_for_path(&doc.path);
        let items = self.call(invocation, timeout, |e, store| exported(&e.diagnostics)?.call_diagnostics(store, &d))?;
        Ok(crate::wit_host::diagnostics_from_wit(items, &self.store.data().plugin_id))
    }

    /// Slow-path augmentation of native documentation; never called on edit paths.
    pub fn provide_hover_append(
        &mut self,
        language: &str,
        kind: &str,
        value: &str,
        invocation: Invocation,
        timeout: Duration,
    ) -> Result<Option<String>, CallError> {
        if !self.store.data().granted.iter().any(|grant| grant.covers(&Capability::CodeSemantics)) {
            return Ok(None);
        }
        if self.exports.hover_append.is_none() {
            return Err(CallError::missing_export("hover-append-provider"));
        }
        let d = wit_ha::Documentation { language: language.into(), kind: kind.into(), value: value.into() };
        self.call(invocation, timeout, |e, store| exported(&e.hover_append)?.call_append(store, &d))
            .map(|result| result.filter(|value| !value.trim().is_empty() && value.len() <= (16 << 10)))
    }

    /// A plain-text title and tooltip for a file's editor tab.
    pub fn provide_editor_tab_title(
        &mut self,
        project: &Path,
        path: &Path,
        invocation: Invocation,
        timeout: Duration,
    ) -> Result<Option<crate::EditorTabPresentation>, CallError> {
        if !self.store.data().granted.iter().any(|grant| grant.covers(&Capability::ProjectRead)) {
            return Ok(None);
        }
        if self.exports.editor_tab_title.is_none() {
            return Err(CallError::missing_export("editor-tab-title-provider"));
        }
        let (project, path) = (to_ipc(project), to_ipc(path));
        self.call(invocation, timeout, |e, store| exported(&e.editor_tab_title)?.call_present(store, &project, &path))
            .map(|answer| {
                answer.and_then(|p| {
                    let title =
                        p.title.filter(|s| !s.trim().is_empty() && !s.chars().any(char::is_control) && s.len() <= 1024);
                    let tooltip = p.tooltip.filter(|s| !s.trim().is_empty() && s.len() <= 4096 && !s.contains('\0'));
                    (title.is_some() || tooltip.is_some()).then_some(crate::EditorTabPresentation { title, tooltip })
                })
            })
    }

    pub fn provide_hover(
        &mut self,
        doc: &ProviderDocument,
        at: ide_core::Pos,
        timeout: Duration,
    ) -> Result<Option<PluginHover>, CallError> {
        if self.exports.hover.is_none() {
            return Err(CallError::missing_export("hover-provider"));
        }
        let d = wit_hover::Document {
            path: to_ipc(&doc.path),
            language: doc.language.clone(),
            version: doc.version,
            text: doc.text.clone(),
        };
        let invocation = self.invocation_for_path(&doc.path);
        let hover =
            self.call(invocation, timeout, |e, store| exported(&e.hover)?.call_hover(store, &d, pos_to_wit(at)))?;
        Ok(hover
            .filter(|h| !h.markdown.trim().is_empty())
            .map(|h| PluginHover { markdown: clip(h.markdown, MAX_HOVER_BYTES), range: h.range.map(range_from_wit) }))
    }

    pub fn provide_inlay_hints(
        &mut self,
        doc: &ProviderDocument,
        range: ide_core::Range,
        timeout: Duration,
    ) -> Result<Vec<PluginInlayHint>, CallError> {
        if self.exports.inlay.is_none() {
            return Err(CallError::missing_export("inlay-hints-provider"));
        }
        let d = wit_inlay::Document {
            path: to_ipc(&doc.path),
            language: doc.language.clone(),
            version: doc.version,
            text: doc.text.clone(),
        };
        let r = wit_types::Range { start: pos_to_wit(range.start), end: pos_to_wit(range.end) };
        let invocation = self.invocation_for_path(&doc.path);
        let hints = self.call(invocation, timeout, |e, store| exported(&e.inlay)?.call_inlay_hints(store, &d, r))?;
        Ok(hints
            .into_iter()
            .filter(|h| !h.label.trim().is_empty())
            .take(MAX_PROVIDER_ITEMS)
            .map(|h| PluginInlayHint {
                position: ide_core::Pos::new(h.position.line, h.position.character),
                label: clip(h.label, 256),
                kind: clip(h.kind, 32),
                tooltip: h.tooltip.map(|t| clip(t, 1024)),
                padding_left: h.padding_left,
                padding_right: h.padding_right,
            })
            .collect())
    }

    pub fn provide_syntax_decorations(
        &mut self,
        doc: &ProviderDocument,
        ranges: &[ide_core::Range],
        nodes: &[crate::SyntaxNodeSnapshot],
        timeout: Duration,
    ) -> Result<Vec<crate::PluginSyntaxMark>, CallError> {
        if self.exports.syntax_decorations.is_none() {
            return Err(CallError::missing_export("syntax-decorations-provider"));
        }
        let request = wit_syn::DecorationRequest {
            document: wit_syn::Document {
                path: to_ipc(&doc.path),
                language: doc.language.clone(),
                version: doc.version,
            },
            ranges: ranges.iter().copied().map(range_to_wit).collect(),
            nodes: nodes
                .iter()
                .map(|n| wit_syn::SyntaxNode { name: n.name.clone(), range: range_to_wit(n.range), parent: n.parent })
                .collect(),
        };
        let marks = self.call(Invocation::default(), timeout, |e, store| {
            exported(&e.syntax_decorations)?.call_syntax_decorations(store, &request)
        })?;
        Ok(marks
            .into_iter()
            .filter_map(|m| {
                let foreground = match &m.foreground {
                    Some(f) => Some(crate::syntax_foreground(&f.dark, &f.light)?),
                    None if crate::syntax_token_allowed(&m.token) => None,
                    None => return None,
                };
                Some(crate::PluginSyntaxMark { range: range_from_wit(m.range), token: m.token, foreground })
            })
            .take(MAX_PROVIDER_ITEMS)
            .collect())
    }

    /// Project pane providers reuse native model ids and have no interactive host context.
    pub fn modify_project_view_children(
        &mut self,
        view: &str,
        parent: &crate::ProjectViewNativeNode,
        children: &[crate::ProjectViewNativeNode],
        settings: &str,
        invocation: Invocation,
        timeout: Duration,
    ) -> Result<Option<Vec<crate::ProjectViewProjectionNode>>, CallError> {
        if !self.store.data().granted.iter().any(|grant| grant.covers(&Capability::ProjectRead)) {
            return Ok(None);
        }
        if self.exports.project_view.is_none() {
            return Err(CallError::missing_export("project-view-provider"));
        }
        let parent = project_view_node_to_wit(parent);
        let children: Vec<_> = children.iter().map(project_view_node_to_wit).collect();
        let result = self.call(invocation, timeout, |exports, store| {
            let ctx = store.data_mut().new_invocation()?;
            let provider = exported(&exports.project_view)?;
            let nodes = provider.call_modify_children(
                &mut *store,
                view,
                &parent,
                &children,
                settings,
                Resource::new_borrow(ctx.rep()),
            );
            let inline = match &exports.project_view_inline {
                Some(provider) if nodes.is_ok() => provider.call_inline_folders(
                    &mut *store,
                    view,
                    &parent,
                    &children,
                    settings,
                    Resource::new_borrow(ctx.rep()),
                ),
                _ => Ok(Vec::new()),
            };
            store.data_mut().drop_invocation(ctx);
            Ok((nodes?, inline?))
        })?;
        let (nodes, inline) = result;
        let nodes = nodes.filter(|nodes| nodes.len() <= MAX_PROVIDER_ITEMS);
        let inline = Some(inline).filter(|paths| !paths.is_empty() && paths.len() <= MAX_PROVIDER_ITEMS);
        if nodes.is_none() && inline.is_none() {
            return Ok(None);
        }
        let inline = inline.into_iter().flatten().map(|path| crate::ProjectViewProjectionNode::InlineFolder { path });
        Ok(Some(nodes.into_iter().flatten().map(project_view_node_from_wit).chain(inline).collect()))
    }
}
