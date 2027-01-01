//! `decorations` and `diagnostics`.

use crate::wit_host::*;

impl diagnostics::Host for StoreData {
    fn problems(&mut self, path: Option<String>) -> Fallible<Vec<diagnostics::FileProblems>> {
        if let Err(e) = self.require(Capability::ProjectRead) {
            return Ok(Err(e));
        }
        if self.client().is_none() {
            return Ok(Err(wit::Error::Invalid("requires an invoking window".into())));
        }
        let real = match path {
            None => None,
            Some(path) => {
                let Some(root) = self.invocation.workspace_root.as_ref() else {
                    return Ok(Err(wit::Error::Invalid("no project in this window".into())));
                };
                match sandbox::resolve_new_in_root(root, &path) {
                    Ok(p) => Some(p),
                    Err(e) => return Ok(Err(wit::Error::Invalid(e))),
                }
            }
        };
        Ok(self
            .host
            .problems(self.window()?, real.as_deref())
            .map(|v| {
                v.into_iter()
                    .map(|f| diagnostics::FileProblems {
                        path: f.path,
                        source: f.source,
                        diagnostics: f.diagnostics.into_iter().map(diagnostic_to_wit).collect(),
                    })
                    .collect()
            })
            .map_err(to_wit))
    }

    fn publish(&mut self, path: String, items: Vec<diagnostics::Diagnostic>) -> Fallible<()> {
        if let Err(e) = self.require(Capability::ProjectRead) {
            return Ok(Err(e));
        }
        let items = diagnostics_from_wit(items, &self.plugin_id);
        Ok(self.host.publish_diagnostics(Path::new(&path), items).map_err(to_wit))
    }
}

pub(crate) fn diagnostics_from_wit(items: Vec<diagnostics::Diagnostic>, source: &str) -> Vec<ide_core::Diagnostic> {
    items
        .into_iter()
        .take(MAX_DIAGNOSTICS)
        .map(|d| ide_core::Diagnostic {
            range: ide_core::Range::new(pos(d.range.start), pos(d.range.end)),
            severity: match d.severity {
                diagnostics::Severity::Error => ide_core::Severity::Error,
                diagnostics::Severity::Warning => ide_core::Severity::Warning,
                diagnostics::Severity::Info => ide_core::Severity::Info,
                diagnostics::Severity::Hint => ide_core::Severity::Hint,
            },
            message: clip(d.message, 4096),
            source: Some(d.source.map_or_else(|| source.to_owned(), |s| clip(s, 128))),
            code: d.code.map(|c| clip(c, 128)),
            unnecessary: d.tags.iter().any(|t| t == "unnecessary"),
            deprecated: d.tags.iter().any(|t| t == "deprecated"),
            server: Some(source.to_owned()),
        })
        .collect()
}

fn diagnostic_to_wit(d: ide_core::Diagnostic) -> diagnostics::Diagnostic {
    diagnostics::Diagnostic {
        range: range_to_wit(&d.range),
        severity: match d.severity {
            ide_core::Severity::Error => diagnostics::Severity::Error,
            ide_core::Severity::Warning => diagnostics::Severity::Warning,
            ide_core::Severity::Info => diagnostics::Severity::Info,
            ide_core::Severity::Hint => diagnostics::Severity::Hint,
        },
        message: d.message,
        code: d.code,
        source: d.source,
        tags: [(d.unnecessary, "unnecessary"), (d.deprecated, "deprecated")]
            .into_iter()
            .filter(|(yes, _)| *yes)
            .map(|(_, tag)| tag.into())
            .collect(),
        related: Vec::new(),
    }
}

fn decoration_font(font: bindings::openidea::plugin::decorations::DecorationFont) -> crate::DecorationFont {
    use bindings::openidea::plugin::decorations as w;
    crate::DecorationFont {
        family: font.family.map(|f| match f {
            w::DecorationFontFamily::Editor => crate::DecorationFontFamily::Editor,
            w::DecorationFontFamily::Monospace => crate::DecorationFontFamily::Monospace,
            w::DecorationFontFamily::Ui => crate::DecorationFontFamily::Ui,
        }),
        size_percent: font.size_percent,
        weight: font.weight.map(|weight| match weight {
            w::DecorationFontWeight::Normal => crate::DecorationFontWeight::Normal,
            w::DecorationFontWeight::Medium => crate::DecorationFontWeight::Medium,
            w::DecorationFontWeight::Semibold => crate::DecorationFontWeight::Semibold,
            w::DecorationFontWeight::Bold => crate::DecorationFontWeight::Bold,
        }),
        style: font.style.map(|style| match style {
            w::DecorationFontStyle::Normal => crate::DecorationFontStyle::Normal,
            w::DecorationFontStyle::Italic => crate::DecorationFontStyle::Italic,
        }),
    }
}

fn card_action(a: wit::CardAction) -> crate::CardAction {
    crate::CardAction { icon: a.icon, label: a.label, tooltip: a.tooltip, command: a.command, argument: a.argument }
}

impl bindings::openidea::plugin::decorations::Host for StoreData {
    fn set_editor_notice(
        &mut self,
        path: String,
        notice_id: String,
        notice: bindings::openidea::plugin::decorations::EditorNotice,
    ) -> Fallible<()> {
        if let Err(e) = self.require(Capability::ProjectRead) {
            return Ok(Err(e));
        }
        if let Err(e) = self.host.require_api("decorations.set-editor-notice", 27) {
            return Ok(Err(to_wit(e)));
        }
        let path = match self.decoration_path(&path) {
            Ok(path) => path,
            Err(e) => return Ok(Err(e)),
        };
        let notice = crate::EditorNotice {
            level: notice.level,
            text: notice.text,
            icon: notice.icon,
            actions: notice.actions.into_iter().map(card_action).collect(),
        };
        Ok(self.host.editor_notice(Some(&path), &notice_id, Some(notice)).map_err(to_wit))
    }
    fn clear_editor_notice(&mut self, path: Option<String>, notice_id: String) -> Fallible<()> {
        if let Err(e) = self.require(Capability::ProjectRead) {
            return Ok(Err(e));
        }
        if let Err(e) = self.host.require_api("decorations.clear-editor-notice", 27) {
            return Ok(Err(to_wit(e)));
        }
        let path = match path.as_deref().map(|p| self.decoration_path(p)).transpose() {
            Ok(path) => path,
            Err(e) => return Ok(Err(e)),
        };
        Ok(self.host.editor_notice(path.as_deref(), &notice_id, None).map_err(to_wit))
    }
    fn set(
        &mut self,
        path: String,
        set_id: String,
        items: Vec<bindings::openidea::plugin::decorations::Decoration>,
    ) -> Fallible<()> {
        let items = items
            .into_iter()
            .map(|d| crate::Decoration {
                range: core_range(d.range),
                style: d.style,
                hover: d.hover,
                after: d.after,
                markdown_hover: None,
                colors: None,
                actions: vec![],
                label: None,
                font: None,
            })
            .collect();
        self.replace_decorations(path, set_id, items)
    }
    fn set_markdown(
        &mut self,
        path: String,
        set_id: String,
        items: Vec<bindings::openidea::plugin::decorations::MarkdownDecoration>,
    ) -> Fallible<()> {
        let items = items
            .into_iter()
            .map(|d| crate::Decoration {
                range: core_range(d.range),
                style: d.style,
                hover: d.hover,
                after: d.after,
                markdown_hover: d.markdown_hover,
                colors: None,
                actions: vec![],
                label: None,
                font: None,
            })
            .collect();
        self.replace_decorations(path, set_id, items)
    }
    fn set_styled(
        &mut self,
        path: String,
        set_id: String,
        items: Vec<bindings::openidea::plugin::decorations::StyledDecoration>,
    ) -> Fallible<()> {
        let items = items
            .into_iter()
            .map(|d| crate::Decoration {
                range: core_range(d.range),
                style: d.style,
                hover: d.hover,
                after: d.after,
                markdown_hover: d.markdown_hover,
                colors: d
                    .colors
                    .map(|c| crate::DecorationColors { foreground: c.foreground, background: c.background }),
                actions: vec![],
                label: None,
                font: None,
            })
            .collect();
        self.replace_decorations(path, set_id, items)
    }
    fn set_actionable(
        &mut self,
        path: String,
        set_id: String,
        items: Vec<bindings::openidea::plugin::decorations::ActionableDecoration>,
    ) -> Fallible<()> {
        if let Err(e) = self.host.require_api("decorations.set-actionable", 21) {
            return Ok(Err(to_wit(e)));
        }
        let items = items
            .into_iter()
            .map(|d| crate::Decoration {
                range: core_range(d.range),
                style: d.style,
                hover: d.hover,
                after: d.after,
                markdown_hover: d.markdown_hover,
                colors: d
                    .colors
                    .map(|c| crate::DecorationColors { foreground: c.foreground, background: c.background }),
                actions: d.actions.into_iter().map(card_action).collect(),
                label: None,
                font: None,
            })
            .collect();
        self.replace_decorations(path, set_id, items)
    }
    fn set_labels(
        &mut self,
        path: String,
        set_id: String,
        items: Vec<bindings::openidea::plugin::decorations::InlineLabel>,
    ) -> Fallible<()> {
        if let Err(e) = self.host.require_api("decorations.set-labels", 25) {
            return Ok(Err(to_wit(e)));
        }
        let items = items
            .into_iter()
            .map(|d| {
                let at = pos(d.position);
                crate::Decoration {
                    range: ide_core::Range::new(at, at),
                    style: String::new(),
                    hover: None,
                    after: None,
                    markdown_hover: None,
                    colors: d
                        .colors
                        .map(|c| crate::DecorationColors { foreground: c.foreground, background: c.background }),
                    actions: vec![],
                    label: Some(d.text),
                    font: None,
                }
            })
            .collect();
        self.replace_decorations(path, set_id, items)
    }
    fn set_fonts(
        &mut self,
        path: String,
        set_id: String,
        items: Vec<bindings::openidea::plugin::decorations::FontDecoration>,
    ) -> Fallible<()> {
        if let Err(e) = self.host.require_api("decorations.set-fonts", 26) {
            return Ok(Err(to_wit(e)));
        }
        let items = items
            .into_iter()
            .map(|d| crate::Decoration {
                range: core_range(d.range),
                style: d.style,
                hover: d.hover,
                after: d.after,
                markdown_hover: d.markdown_hover,
                colors: d
                    .colors
                    .map(|c| crate::DecorationColors { foreground: c.foreground, background: c.background }),
                actions: d.actions.into_iter().map(card_action).collect(),
                label: None,
                font: d.font.map(decoration_font),
            })
            .collect();
        self.replace_decorations(path, set_id, items)
    }
    fn set_label_fonts(
        &mut self,
        path: String,
        set_id: String,
        items: Vec<bindings::openidea::plugin::decorations::FontInlineLabel>,
    ) -> Fallible<()> {
        if let Err(e) = self.host.require_api("decorations.set-label-fonts", 26) {
            return Ok(Err(to_wit(e)));
        }
        let items = items
            .into_iter()
            .map(|d| {
                let at = pos(d.position);
                crate::Decoration {
                    range: ide_core::Range::new(at, at),
                    style: String::new(),
                    hover: None,
                    after: None,
                    markdown_hover: None,
                    colors: d
                        .colors
                        .map(|c| crate::DecorationColors { foreground: c.foreground, background: c.background }),
                    actions: vec![],
                    label: Some(d.text),
                    font: d.font.map(decoration_font),
                }
            })
            .collect();
        self.replace_decorations(path, set_id, items)
    }
    fn clear(&mut self, set_id: String) -> Fallible<()> {
        if let Err(e) = self.require(Capability::ProjectRead) {
            return Ok(Err(e));
        }
        Ok(self.host.decorations(None, &set_id, Vec::new()).map_err(to_wit))
    }
    fn set_file(
        &mut self,
        path: String,
        set_id: String,
        item: bindings::openidea::plugin::decorations::FileDecoration,
    ) -> Fallible<()> {
        if let Err(e) = self.require(Capability::ProjectRead) {
            return Ok(Err(e));
        }
        let real = match self.decoration_path(&path) {
            Ok(real) => real,
            Err(e) => return Ok(Err(e)),
        };
        Ok(self
            .host
            .file_decorations(
                Some(&real),
                &set_id,
                Some(crate::FileDecoration {
                    badge: item.badge,
                    style: item.style,
                    tooltip: item.tooltip,
                    note: None,
                    icon: None,
                }),
            )
            .map_err(to_wit))
    }
    fn clear_file(&mut self, set_id: String) -> Fallible<()> {
        if let Err(e) = self.require(Capability::ProjectRead) {
            return Ok(Err(e));
        }
        Ok(self.host.file_decorations(None, &set_id, None).map_err(to_wit))
    }
    fn set_file_note(&mut self, path: String, set_id: String, note: String, tooltip: Option<String>) -> Fallible<()> {
        if let Err(e) = self.require(Capability::ProjectRead) {
            return Ok(Err(e));
        }
        let real = match self.decoration_path(&path) {
            Ok(real) => real,
            Err(e) => return Ok(Err(e)),
        };
        let item = crate::FileDecoration { badge: None, style: String::new(), tooltip, note: Some(note), icon: None };
        Ok(self.host.file_decorations(Some(&real), &set_id, Some(item)).map_err(to_wit))
    }
    fn set_file_icon(&mut self, path: String, set_id: String, icon: String, tooltip: Option<String>) -> Fallible<()> {
        if let Err(e) = self.require(Capability::ProjectRead) {
            return Ok(Err(e));
        }
        let real = match self.decoration_path(&path) {
            Ok(real) => real,
            Err(e) => return Ok(Err(e)),
        };
        let item = crate::FileDecoration { badge: None, style: String::new(), tooltip, note: None, icon: Some(icon) };
        Ok(self.host.file_decorations(Some(&real), &set_id, Some(item)).map_err(to_wit))
    }
    fn set_file_icons(&mut self, set_id: String, items: Vec<(String, String)>) -> Fallible<()> {
        if let Err(e) = self.require(Capability::ProjectRead) {
            return Ok(Err(e));
        }
        if items.len() > 10_000 {
            return Ok(Err(wit::Error::Invalid("at most 10000 file icons per set".into())));
        }
        let mut resolved = Vec::with_capacity(items.len());
        for (path, icon) in items {
            match self.decoration_path(&path) {
                Ok(real) => resolved.push((real, icon)),
                Err(e) => return Ok(Err(e)),
            }
        }
        Ok(self.host.file_icon_decorations(&set_id, resolved).map_err(to_wit))
    }
}
