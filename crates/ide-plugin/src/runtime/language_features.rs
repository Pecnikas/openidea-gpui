//! The `language-features` export, hover actions and injections.

use super::*;

fn parameter_from(v: wit_lf::Parameter) -> crate::language_features::Parameter {
    crate::language_features::Parameter {
        label: parameter_label_from(v.label),
        documentation: v.documentation.map(|v| crate::runtime::clip(v, 65536)),
    }
}

fn signature_from(v: wit_lf::Signature) -> crate::language_features::Signature {
    crate::language_features::Signature {
        label: crate::runtime::clip(v.label, 65536),
        documentation: v.documentation.map(|v| crate::runtime::clip(v, 65536)),
        parameters: v.parameters.into_iter().take(10000).map(parameter_from).collect(),
    }
}

fn signature_help_from(v: wit_lf::SignatureHelpResult) -> crate::language_features::SignatureHelp {
    crate::language_features::SignatureHelp {
        signatures: v.signatures.into_iter().take(10000).map(signature_from).collect(),
        active_signature: v.active_signature,
        active_parameter: v.active_parameter,
    }
}

fn highlight_from(v: wit_lf::Highlight) -> crate::language_features::Highlight {
    crate::language_features::Highlight { range: range_from_wit(v.range), kind: crate::runtime::clip(v.kind, 65536) }
}

fn document_link_from(v: wit_lf::DocumentLink) -> crate::language_features::DocumentLink {
    crate::language_features::DocumentLink {
        range: range_from_wit(v.range),
        target: crate::runtime::clip(v.target, 65536),
    }
}

fn code_lens_from(v: wit_lf::CodeLens) -> crate::language_features::CodeLens {
    crate::language_features::CodeLens {
        range: range_from_wit(v.range),
        title: crate::runtime::clip(v.title, 65536),
        command: crate::runtime::clip(v.command, 65536),
        argument: v.argument.map(|v| crate::runtime::clip(v, 65536)),
    }
}

fn fold_range_from(v: wit_lf::FoldRange) -> crate::language_features::FoldRange {
    crate::language_features::FoldRange {
        start_line: v.start_line,
        end_line: v.end_line,
        kind: crate::runtime::clip(v.kind, 65536),
    }
}

fn color_info_from(v: wit_lf::ColorInfo) -> crate::language_features::ColorInfo {
    crate::language_features::ColorInfo {
        range: range_from_wit(v.range),
        red: v.red,
        green: v.green,
        blue: v.blue,
        alpha: v.alpha,
    }
}

fn document_symbol_from(v: wit_lf::DocumentSymbol) -> crate::language_features::DocumentSymbol {
    crate::language_features::DocumentSymbol {
        name: crate::runtime::clip(v.name, 65536),
        detail: crate::runtime::clip(v.detail, 65536),
        kind: crate::runtime::clip(v.kind, 65536),
        range: range_from_wit(v.range),
        selection_range: range_from_wit(v.selection_range),
        parent: v.parent,
    }
}

fn gutter_action_from(v: wit_lf::GutterAction) -> crate::language_features::GutterAction {
    crate::language_features::GutterAction {
        line: v.line,
        icon: v.icon.map(|v| crate::runtime::clip(v, 65536)),
        tooltip: crate::runtime::clip(v.tooltip, 65536),
        command: crate::runtime::clip(v.command, 65536),
        argument: v.argument.map(|v| crate::runtime::clip(v, 65536)),
    }
}

fn hover_action_from(v: wit_hia::HoverAction) -> crate::language_features::HoverAction {
    crate::language_features::HoverAction {
        line: v.line,
        start_line: v.start_line,
        end_line: v.end_line,
        icon: v.icon.map(|v| crate::runtime::clip(v, 65536)),
        label: crate::runtime::clip(v.label, 65536),
        tooltip: v.tooltip.map(|v| crate::runtime::clip(v, 65536)),
        command: crate::runtime::clip(v.command, 65536),
        argument: v.argument.map(|v| crate::runtime::clip(v, 65536)),
    }
}

fn parameter_label_from(v: wit_lf::ParameterLabel) -> crate::language_features::ParameterLabel {
    use crate::language_features::ParameterLabel as P;
    match v {
        wit_lf::ParameterLabel::Text(t) => P::Text(clip(t, 4096)),
        wit_lf::ParameterLabel::Offsets(t) => P::Offsets(t),
    }
}

impl Runtime {
    fn language_feature_call<R>(
        &mut self,
        timeout: Duration,
        f: impl FnOnce(&wit_lf::Guest, &mut Store<StoreData>) -> wasmtime::Result<R>,
    ) -> Result<R, CallError> {
        self.language_feature_call_in(None, timeout, f)
    }
    /// [`Self::language_feature_call`] for an editor of the project at `project`, which the
    /// call has as its invocation's project (`workspace.project-of` prefers it).
    fn language_feature_call_in<R>(
        &mut self,
        project: Option<&Path>,
        timeout: Duration,
        f: impl FnOnce(&wit_lf::Guest, &mut Store<StoreData>) -> wasmtime::Result<R>,
    ) -> Result<R, CallError> {
        if self.exports.language_features.is_none() {
            return Err(CallError::missing_export("language-features"));
        }
        let invocation = Invocation { workspace_root: project.map(Path::to_path_buf), ..Default::default() };
        self.call(invocation, timeout, |e, s| f(exported(&e.language_features)?, s))
    }
    pub fn language_format(
        &mut self,
        project: Option<&Path>,
        doc: &ProviderDocument,
        range: Option<ide_core::Range>,
        options: crate::language_features::FormatOptions,
        timeout: Duration,
    ) -> Result<Vec<ide_core::TextEdit>, CallError> {
        let d = wit_lf::Document {
            path: to_ipc(&doc.path),
            language: doc.language.clone(),
            version: doc.version,
            text: doc.text.clone(),
        };
        let result = self.language_feature_call_in(project, timeout, |p, s| {
            p.call_format(
                s,
                &d,
                range.map(range_to_wit),
                wit_lf::FormatOptions { tab_size: options.tab_size, insert_spaces: options.insert_spaces },
            )
        })?;
        let result = result.map_err(|e| CallError::Guest(e.into()))?;
        Ok(result.into_iter().take(10000).map(edit_from_wit).collect())
    }
    pub fn language_signature_help(
        &mut self,
        doc: &ProviderDocument,
        at: ide_core::Pos,
        timeout: Duration,
    ) -> Result<Option<crate::language_features::SignatureHelp>, CallError> {
        let d = wit_lf::Document {
            path: to_ipc(&doc.path),
            language: doc.language.clone(),
            version: doc.version,
            text: doc.text.clone(),
        };
        let result = self.language_feature_call(timeout, |p, s| p.call_signature_help(s, &d, pos_to_wit(at)))?;
        Ok(result.map(signature_help_from))
    }
    pub fn language_document_highlights(
        &mut self,
        doc: &ProviderDocument,
        at: ide_core::Pos,
        timeout: Duration,
    ) -> Result<Vec<crate::language_features::Highlight>, CallError> {
        let d = wit_lf::Document {
            path: to_ipc(&doc.path),
            language: doc.language.clone(),
            version: doc.version,
            text: doc.text.clone(),
        };
        let result = self.language_feature_call(timeout, |p, s| p.call_document_highlights(s, &d, pos_to_wit(at)))?;
        Ok(result.into_iter().take(10000).map(highlight_from).collect())
    }
    pub fn language_document_links(
        &mut self,
        doc: &ProviderDocument,
        timeout: Duration,
    ) -> Result<Vec<crate::language_features::DocumentLink>, CallError> {
        let d = wit_lf::Document {
            path: to_ipc(&doc.path),
            language: doc.language.clone(),
            version: doc.version,
            text: doc.text.clone(),
        };
        let result = self.language_feature_call(timeout, |p, s| p.call_document_links(s, &d))?;
        Ok(result.into_iter().take(10000).map(document_link_from).collect())
    }
    pub fn language_code_lenses(
        &mut self,
        doc: &ProviderDocument,
        timeout: Duration,
    ) -> Result<Vec<crate::language_features::CodeLens>, CallError> {
        let d = wit_lf::Document {
            path: to_ipc(&doc.path),
            language: doc.language.clone(),
            version: doc.version,
            text: doc.text.clone(),
        };
        let result = self.language_feature_call(timeout, |p, s| p.call_code_lenses(s, &d))?;
        Ok(result.into_iter().take(10000).map(code_lens_from).collect())
    }
    pub fn language_selection_ranges(
        &mut self,
        doc: &ProviderDocument,
        at: ide_core::Pos,
        timeout: Duration,
    ) -> Result<Vec<ide_core::Range>, CallError> {
        let d = wit_lf::Document {
            path: to_ipc(&doc.path),
            language: doc.language.clone(),
            version: doc.version,
            text: doc.text.clone(),
        };
        let result = self.language_feature_call(timeout, |p, s| p.call_selection_ranges(s, &d, pos_to_wit(at)))?;
        Ok(result.into_iter().take(10000).map(range_from_wit).collect())
    }
    pub fn language_folding(
        &mut self,
        doc: &ProviderDocument,
        timeout: Duration,
    ) -> Result<Vec<crate::language_features::FoldRange>, CallError> {
        let d = wit_lf::Document {
            path: to_ipc(&doc.path),
            language: doc.language.clone(),
            version: doc.version,
            text: doc.text.clone(),
        };
        let result = self.language_feature_call(timeout, |p, s| p.call_folding(s, &d))?;
        Ok(result.into_iter().take(10000).map(fold_range_from).collect())
    }
    pub fn language_colors(
        &mut self,
        doc: &ProviderDocument,
        timeout: Duration,
    ) -> Result<Vec<crate::language_features::ColorInfo>, CallError> {
        let d = wit_lf::Document {
            path: to_ipc(&doc.path),
            language: doc.language.clone(),
            version: doc.version,
            text: doc.text.clone(),
        };
        let result = self.language_feature_call(timeout, |p, s| p.call_colors(s, &d))?;
        Ok(result.into_iter().take(10000).map(color_info_from).collect())
    }
    pub fn language_color_presentations(
        &mut self,
        doc: &ProviderDocument,
        color: crate::language_features::ColorInfo,
        timeout: Duration,
    ) -> Result<Vec<String>, CallError> {
        let d = wit_lf::Document {
            path: to_ipc(&doc.path),
            language: doc.language.clone(),
            version: doc.version,
            text: doc.text.clone(),
        };
        let result = self.language_feature_call(timeout, |p, s| {
            p.call_color_presentations(
                s,
                &d,
                wit_lf::ColorInfo {
                    range: range_to_wit(color.range),
                    red: color.red,
                    green: color.green,
                    blue: color.blue,
                    alpha: color.alpha,
                },
            )
        })?;
        Ok(result.into_iter().take(10000).map(|v| crate::runtime::clip(v, 65536)).collect())
    }
    pub fn language_document_symbols(
        &mut self,
        doc: &ProviderDocument,
        timeout: Duration,
    ) -> Result<Vec<crate::language_features::DocumentSymbol>, CallError> {
        let d = wit_lf::Document {
            path: to_ipc(&doc.path),
            language: doc.language.clone(),
            version: doc.version,
            text: doc.text.clone(),
        };
        let result = self.language_feature_call(timeout, |p, s| p.call_document_symbols(s, &d))?;
        Ok(result.into_iter().take(10000).map(document_symbol_from).collect())
    }
    pub fn language_implementation(
        &mut self,
        doc: &ProviderDocument,
        at: ide_core::Pos,
        timeout: Duration,
    ) -> Result<Vec<crate::Location>, CallError> {
        let d = wit_lf::Document {
            path: to_ipc(&doc.path),
            language: doc.language.clone(),
            version: doc.version,
            text: doc.text.clone(),
        };
        let result = self.language_feature_call(timeout, |p, s| p.call_implementation(s, &d, pos_to_wit(at)))?;
        Ok(result.into_iter().take(10000).map(location_from_wit).collect())
    }
    pub fn language_type_definition(
        &mut self,
        doc: &ProviderDocument,
        at: ide_core::Pos,
        timeout: Duration,
    ) -> Result<Vec<crate::Location>, CallError> {
        let d = wit_lf::Document {
            path: to_ipc(&doc.path),
            language: doc.language.clone(),
            version: doc.version,
            text: doc.text.clone(),
        };
        let result = self.language_feature_call(timeout, |p, s| p.call_type_definition(s, &d, pos_to_wit(at)))?;
        Ok(result.into_iter().take(10000).map(location_from_wit).collect())
    }
    /// Gutter actions of `doc`, open in an editor of the project at `project`.
    pub fn language_gutter_actions(
        &mut self,
        doc: &ProviderDocument,
        project: Option<&Path>,
        timeout: Duration,
    ) -> Result<Vec<crate::language_features::GutterAction>, CallError> {
        let d = wit_lf::Document {
            path: to_ipc(&doc.path),
            language: doc.language.clone(),
            version: doc.version,
            text: doc.text.clone(),
        };
        let result = self.language_feature_call_in(project, timeout, |p, s| p.call_gutter_actions(s, &d))?;
        Ok(result.into_iter().take(10000).map(gutter_action_from).collect())
    }

    /// Hover actions of `doc`, open in an editor of the project at `project`.
    pub fn language_hover_actions(
        &mut self,
        doc: &ProviderDocument,
        project: Option<&Path>,
        timeout: Duration,
    ) -> Result<Vec<crate::language_features::HoverAction>, CallError> {
        if self.exports.hover_actions.is_none() {
            return Err(CallError::missing_export("hover-actions"));
        }
        let d = wit_hia::Document {
            path: to_ipc(&doc.path),
            language: doc.language.clone(),
            version: doc.version,
            text: doc.text.clone(),
        };
        let invocation = Invocation { workspace_root: project.map(Path::to_path_buf), ..Default::default() };
        let result = self.call(invocation, timeout, |exports, store| {
            exported(&exports.hover_actions)?.call_hover_actions(store, &d)
        })?;
        Ok(result.into_iter().take(10_000).map(hover_action_from).collect())
    }

    pub fn provide_injections(
        &mut self,
        doc: &ProviderDocument,
        timeout: Duration,
    ) -> Result<Vec<crate::language_features::Injection>, CallError> {
        if self.exports.injections.is_none() {
            return Err(CallError::missing_export("injections"));
        }
        let d = wit_inj::Document {
            path: to_ipc(&doc.path),
            language: doc.language.clone(),
            version: doc.version,
            text: doc.text.clone(),
        };
        let result =
            self.call(Invocation::default(), timeout, |e, s| exported(&e.injections)?.call_injections(s, &d))?;
        Ok(result
            .into_iter()
            .take(10000)
            .map(|i| crate::language_features::Injection {
                range: range_from_wit(i.range),
                language: clip(i.language, 64),
            })
            .collect())
    }
}
