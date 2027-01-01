//! Formatting: a whole document, a selection, and what is typed; and applying the edits it gives.

use super::*;

impl DocView {
    pub(crate) fn format_document(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.format_with(None, window, cx)
    }

    /// Rearrange Code: the class members in arrangement order, as one undo step with the carets following their lines.
    pub(crate) fn rearrange_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only {
            return;
        }
        let edits_at = self.edits;
        self.ask(
            |host, w, _, doc, _| async move { ops::doc::doc_rearrange(&host, &w, doc).await },
            move |this, found, window, cx| {
                if found.edits.is_empty() {
                    return this.say(Level::Info, "Nothing to rearrange".into(), cx);
                }
                // Typing meanwhile moved the text the edits were computed for.
                if this.edits == edits_at {
                    this.state.update(cx, |s, cx| apply_text_edits(s, &found.edits, &found.moves, window, cx));
                }
            },
            window,
            cx,
        );
    }

    /// Reformat Code, or with `tool` (Reformat with Prettier) whatever the settings choose: the selection when there
    /// is one, else the file.
    pub(crate) fn format_with(
        &mut self,
        tool: Option<ide_core::settings::ExternalFormatter>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.format_scope(tool, false, window, cx);
    }

    pub(super) fn format_scope(
        &mut self,
        tool: Option<ide_core::settings::ExternalFormatter>,
        changed_only: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = {
            let s = self.state.read(cx);
            let r = s.selected_range();
            (!r.is_empty())
                .then(|| ide_core::Range { start: lsp::pos_at(s.text(), r.start), end: lsp::pos_at(s.text(), r.end) })
        };
        let changed_text = crate::code::reformat::changed_text_only(&self.backend);
        if !changed_only
            && !changed_text
            && range.is_none()
            && tool.is_none()
            && crate::lang::jvm::kotlin::ktlint::applies(&self.path)
        {
            return self.ktlint_format(window, cx);
        }
        // Reformat Code follows the Only VCS changed text of Reformat File….
        let remembered = !changed_only && range.is_none() && tool.is_none() && changed_text;
        let path = self.path.clone();
        let format = self.format_indent;
        self.ask(
            move |host, w, _, doc, _| async move {
                let options = ide_lsp::types::FormatOptions {
                    // With spaces the server's tab size is the indent: Code Style's Indent, when it differs.
                    tab_size: if format.insert_spaces { format.width() } else { format.tab_size } as u32,
                    insert_spaces: format.insert_spaces,
                    on_save: false,
                    tool,
                };
                let version = ops::doc::doc_snapshot(&host, &w, doc).await?.version;
                let changed_only =
                    changed_only || remembered && crate::code::reformat::tracked(&host, &w, doc, &path).await.0;
                let edits = if changed_only {
                    ops::lsp::lsp_format_changed(&host, &w, doc, options).await?
                } else {
                    ops::lsp::lsp_format(&host, &w, doc, range, options).await?
                };
                if edits.is_empty() {
                    return Ok(0);
                }
                let lines = formatted_lines(&edits);
                apply_format(&host, &w, path, edits, version).await?;
                Ok(lines)
            },
            |this, lines, _, cx| this.say(Level::Info, formatted_message(lines), cx),
            window,
            cx,
        );
    }

    /// Drops (and so cancels) the pending request once the text, the caret or the saves are not what it was asked for.
    pub(super) fn drop_stale_typed(&mut self, cx: &mut Context<Self>) {
        let Some(asked) = &self.typed else { return };
        let state = self.state.read(cx);
        let (text, caret) = (state.text(), state.selected_range());
        if caret != asked.caret
            || text.len() != asked.text.len()
            || *text != asked.text
            || self.save_state(cx).0 != asked.saves
        {
            self.typed = None;
        }
    }

    /// `languages.typescript.formatOnType`: `;` or `}` typed in TypeScript asks the language service to format the
    /// statement or block, and the answer is applied only to the very text and caret it was asked for.
    pub(super) fn format_typed(&mut self, ch: char, window: &mut Window, cx: &mut Context<Self>) {
        self.drop_stale_typed(cx);
        let (saves, saving) = self.save_state(cx);
        if self.read_only
            || self.snippet.is_some()
            || self.rename_active()
            || saving
            || !matches!(self.language.as_str(), "typescript" | "typescriptreact")
        {
            return;
        }
        let Some(provider) = self.provider.clone() else { return };
        let read = |s: &ide_core::settings::Settings| s.languages.typescript.format_on_type;
        let on = match self.backend.host.project(&self.backend.window) {
            Ok(project) => project.settings.read_effective(read),
            Err(_) => self.backend.host.global_settings.read_effective(read),
        };
        let (text, caret, pos) = {
            let s = self.state.read(cx);
            let sels = crate::edit::actions::selections(s);
            if !on || sels.len() != 1 || sels[0].anchor != sels[0].head {
                return;
            }
            (s.text().clone(), s.selected_range(), lsp::pos_at(s.text(), sels[0].head))
        };
        let format = self.format_indent;
        let call = move |host: std::sync::Arc<ide_host::Host>, w: std::sync::Arc<str>, id, doc| async move {
            let options = ide_lsp::types::FormatOptions {
                tab_size: if format.insert_spaces { format.width() } else { format.tab_size } as u32,
                insert_spaces: format.insert_spaces,
                on_save: false,
                tool: None,
            };
            ops::lsp::lsp_format_on_type(&host, &w, id, doc, pos, ch.to_string(), options).await
        };
        let answer = provider.ask(&provider.typing, text.len(), cx, call);
        let task = cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            this.update_in(cx, |this, window, cx| match answer {
                Ok(Some(edits)) => this.apply_typed(edits, window, cx),
                _ => this.typed = None,
            })
            .ok();
        });
        self.typed = Some(TypedFormat { text, caret, saves, _task: task });
    }

    /// The third `/` of `///` typed above a C# declaration asks the language server for its XML documentation stub
    /// (Smart Keys › Insert documentation comment stub). Only Roslyn has one: with another server the `///` stays.
    pub(super) fn document_typed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.drop_stale_typed(cx);
        let (saves, saving) = self.save_state(cx);
        if self.read_only || self.snippet.is_some() || self.rename_active() || saving || self.language != "csharp" {
            return;
        }
        let Some(provider) = self.provider.clone() else { return };
        let (text, caret, pos) = {
            let s = self.state.read(cx);
            let sels = crate::edit::actions::selections(s);
            if sels.len() != 1 || sels[0].anchor != sels[0].head {
                return;
            }
            (s.text().clone(), s.selected_range(), lsp::pos_at(s.text(), sels[0].head))
        };
        if !crate::edit::typing::doccomment::opens_xml_doc(&text.to_string(), caret.start)
            || !crate::edit::typing::doccomment::stubs_on(self)
        {
            return;
        }
        let format = self.format_indent;
        let tab = if format.insert_spaces { format.width() } else { format.tab_size } as u32;
        let call = move |host: std::sync::Arc<ide_host::Host>, w: std::sync::Arc<str>, _id, doc| async move {
            ops::lsp::lsp_doc_comment_stub(&host, &w, doc, pos, tab, format.insert_spaces).await
        };
        let answer = provider.ask(&provider.typing, text.len(), cx, call);
        let task = cx.spawn_in(window, async move |this, cx| {
            let answer = answer.await;
            this.update_in(cx, |this, window, cx| {
                this.drop_stale_typed(cx);
                let Some(asked) = this.typed.take() else { return };
                if this.read_only || this.save_state(cx).1 || this.snippet.is_some() {
                    return;
                }
                if let Ok(Some(edit)) = answer {
                    let out = crate::edit::typing::doccomment::stub_edit(&asked.text, &edit);
                    this.state.update(cx, |s, cx| crate::edit::actions::apply(s, out, window, cx));
                }
            })
            .ok();
        });
        self.typed = Some(TypedFormat { text, caret, saves, _task: task });
    }

    /// `#` typed in a Ruby string that interpolates starts `#{}` (Smart Keys › Ruby). The braces are a step of their
    /// own, so one undo leaves the bare `#`.
    pub(super) fn hash_typed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only || self.snippet.is_some() || self.rename_active() || self.language != "ruby" {
            return;
        }
        let read = |s: &ide_core::settings::Settings| s.editor.smart_keys.ruby_interpolation_on_hash;
        let on = match self.backend.host.project(&self.backend.window) {
            Ok(project) => project.settings.read_effective(read),
            Err(_) => self.backend.host.global_settings.read_effective(read),
        };
        if !on {
            return;
        }
        let (text, carets) = {
            let s = self.state.read(cx);
            let sels = crate::edit::actions::selections(s);
            if sels.iter().any(|s| s.anchor != s.head) {
                return;
            }
            (s.text().to_string(), sels.iter().map(|s| s.head).collect::<Vec<_>>())
        };
        if self.backend.host.syntax().ruby_starts_interpolation(&text, &carets) {
            self.state.update(cx, |s, cx| s.insert_pair("{", "}", window, cx));
        }
    }

    fn apply_typed(&mut self, edits: Vec<ide_core::TextEdit>, window: &mut Window, cx: &mut Context<Self>) {
        self.drop_stale_typed(cx);
        let Some(_asked) = self.typed.take() else { return };
        if edits.is_empty() || self.read_only || self.save_state(cx).1 || self.snippet.is_some() {
            return;
        }
        self.state.update(cx, |state, cx| apply_text_edits(state, &edits, &[], window, cx));
    }
}

/// What Reformat Code says after changing `lines` lines.
pub fn formatted_message(lines: usize) -> String {
    match lines {
        0 => "No lines changed: content is already properly formatted".to_owned(),
        1 => "Formatted 1 line".to_owned(),
        n => format!("Formatted {n} lines"),
    }
}

/// The lines of the formatted text the edits touch, as IDEA counts "Formatted N lines".
pub fn formatted_lines(edits: &[ide_core::TextEdit]) -> usize {
    let mut sorted: Vec<_> = edits.iter().collect();
    sorted.sort_by_key(|e| (e.range.start.line, e.range.start.col));
    let (mut touched, mut shift) = (std::collections::BTreeSet::new(), 0i64);
    for e in sorted {
        let first = e.range.start.line as i64 + shift;
        let inserted = e.new_text.matches('\n').count() as i64;
        touched.extend(first..=first + inserted);
        shift += inserted - (e.range.end.line as i64 - e.range.start.line as i64);
    }
    touched.len()
}

pub(super) struct TypedFormat {
    text: gpui_kit::component::input::Rope,
    caret: std::ops::Range<usize>,
    saves: u32,
    _task: Task<()>,
}

/// Adds the rows `top..=bottom` to the touched rows, joining the parts it overlaps or adjoins.
pub(super) fn touch(touched: &mut Vec<(usize, usize)>, top: usize, bottom: usize) {
    let (mut first, mut last) = (top, bottom);
    touched.retain(|&(a, b)| {
        let joins = a <= last.saturating_add(1) && first <= b.saturating_add(1);
        if joins {
            (first, last) = (first.min(a), last.max(b));
        }
        !joins
    });
    touched.push((first, last));
    if touched.len() > MAX_TOUCHED_PARTS {
        let (first, last) = touched.iter().fold((usize::MAX, 0), |(f, l), &(a, b)| (f.min(a), l.max(b)));
        *touched = vec![(first, last)];
    }
}

const MAX_TOUCHED_PARTS: usize = 256;

/// `edits` (UTF-16 positions in the current text) as one undo step; the carets keep their place in the text, and
/// follow the lines of `moves` (Rearrange Code) they sit in.
pub(crate) fn apply_text_edits(
    state: &mut EditorState,
    edits: &[ide_core::TextEdit],
    moves: &[ide_core::LineMove],
    window: &mut Window,
    cx: &mut Context<EditorState>,
) {
    let mut ranges: Vec<(std::ops::Range<usize>, String)> = edits
        .iter()
        .map(|e| {
            (lsp::offset_of(state.text(), e.range.start)..lsp::offset_of(state.text(), e.range.end), e.new_text.clone())
        })
        .collect();
    ranges.sort_by_key(|(r, _)| r.start);
    let moved = (!moves.is_empty()).then(|| {
        let old = state.text().to_string();
        let mut new = String::with_capacity(old.len());
        let mut at = 0;
        for (r, text) in &ranges {
            new.push_str(&old[at..r.start]);
            new.push_str(text);
            at = r.end;
        }
        new.push_str(&old[at..]);
        (old, new)
    });
    let land = |offset: usize| match &moved {
        Some((old, new)) => through_moves(old, new, moves, offset).unwrap_or_else(|| shift_through(&ranges, offset)),
        None => shift_through(&ranges, offset),
    };
    let sels: Vec<crate::edit::actions::Sel> = crate::edit::actions::selections(state)
        .into_iter()
        .map(|s| crate::edit::actions::Sel { anchor: land(s.anchor), head: land(s.head) })
        .collect();
    crate::edit::actions::apply(state, crate::edit::actions::Out { edits: ranges, sels }, window, cx);
}

/// Where `at` of `old` is in `new` when its line sits in the innermost of `moves`: the same place in the moved line.
fn through_moves(old: &str, new: &str, moves: &[ide_core::LineMove], at: usize) -> Option<usize> {
    let line = old[..at].matches('\n').count() as u32;
    let m = moves.iter().filter(|m| m.from <= line && line < m.end).min_by_key(|m| m.end - m.from)?;
    let column = at - old[..at].rfind('\n').map_or(0, |i| i + 1);
    let target = (m.to + line - m.from) as usize;
    let start = if target == 0 { 0 } else { new.match_indices('\n').nth(target - 1)?.0 + 1 };
    let end = new[start..].find('\n').map_or(new.len(), |i| start + i);
    Some((start + column).min(end))
}

/// Where `at` lands once `ranges` (sorted, in the text before them) are applied: moved by the edits before it,
/// at the end of the new text of an edit around it.
pub(crate) fn shift_through(ranges: &[(std::ops::Range<usize>, String)], at: usize) -> usize {
    let mut delta = 0isize;
    for (r, text) in ranges {
        if r.end <= at {
            delta += text.len() as isize - r.len() as isize;
        } else if r.start < at {
            return (r.start as isize + delta + text.len() as isize).max(0) as usize;
        }
    }
    (at as isize + delta).max(0) as usize
}

/// Applies formatter edits computed for document `version`; refused when the text moved on since.
pub async fn apply_format(
    host: &ide_host::Host,
    window: &str,
    path: PathBuf,
    edits: Vec<ide_core::TextEdit>,
    version: u32,
) -> ide_core::IdeResult<()> {
    let edit = WorkspaceEdit {
        files: vec![FileEdit::Edit { path: path.into(), edits, version: Some(version as i32) }],
        preconditions: Vec::new(),
    };
    ide_host::ops::lsp::apply_workspace_edit(host, window, edit).await.map_err(|e| {
        if e.kind == ide_core::error::ErrorKind::OutOfSync {
            ide_core::IdeError::new(e.kind, "The file changed while formatting, try again")
        } else {
            e
        }
    })
}

/// Whether the first `len` bytes of both texts are the same, so ranges inside them still point at what they did.
pub(super) fn same_prefix(now: &str, asked: &str, len: usize) -> bool {
    matches!((now.get(..len), asked.get(..len)), (Some(a), Some(b)) if a == b)
}

#[cfg(test)]
mod format_tests {
    use super::saving::nth_server_action;
    use super::{formatted_lines, organize_imports_action, same_prefix, shift_through};
    use core::prelude::v1::test;
    use ide_core::{Pos, Range, TextEdit};

    #[test]
    fn a_caret_inside_a_formatted_range_counts_the_edits_before_it() {
        let edits = [(0..0, "x".to_owned()), (10..20, "abc".to_owned())];
        assert_eq!(shift_through(&edits, 15), 14);
        assert_eq!(shift_through(&edits, 5), 6);
        assert_eq!(shift_through(&edits, 25), 19);
        assert_eq!(shift_through(&edits, 10), 11);
        assert_eq!(shift_through(&[(2..8, String::new())], 5), 2);
    }

    #[test]
    fn late_edits_survive_typing_after_the_insertion_only() {
        assert!(same_prefix("foo.bar::new()", "foo.bar", 7));
        assert!(!same_prefix("fxo.bar", "foo.bar", 7));
        assert!(!same_prefix("foo", "foo.bar", 7));
    }

    fn edit(from: (u32, u32), to: (u32, u32), text: &str) -> TextEdit {
        TextEdit { range: Range { start: Pos::new(from.0, from.1), end: Pos::new(to.0, to.1) }, new_text: text.into() }
    }

    fn action(title: &str, kind: &str, disabled: Option<&str>) -> ide_lsp::types::CodeAction {
        serde_json::from_value(serde_json::json!({
            "title": title, "kind": kind, "isPreferred": false, "disabledReason": disabled,
            "edit": null, "command": null, "data": null, "server": 0
        }))
        .unwrap()
    }

    #[test]
    fn cleanup_on_save_takes_the_fix_all_of_each_server_in_turn() {
        let on = |title: &str, kind: &str, server: u32, disabled: Option<&str>| {
            let mut a = action(title, kind, disabled);
            a.server = ide_core::ServerId(server);
            a
        };
        let found = || {
            vec![
                on("Off", "source.fixAll.ts", 3, Some("no")),
                on("Sort", "source.organizeImports", 3, None),
                on("Fix all (ts)", "source.fixAll.ts", 3, None),
                on("Fix all (ts) again", "source.fixAll", 3, None),
                on("Fix all ESLint", "source.fixAll.eslint", 7, None),
            ]
        };
        let title = |nth| nth_server_action(found(), "source.fixAll", nth).map(|a| a.title);
        assert_eq!(title(0).as_deref(), Some("Fix all (ts)"));
        assert_eq!(title(1).as_deref(), Some("Fix all ESLint"));
        assert_eq!(title(2), None);
        assert!(nth_server_action(found(), "source.fixAllX", 0).is_none());
    }

    #[test]
    fn save_only_takes_an_enabled_organize_imports_action() {
        let found = vec![
            action("Fix typo", "quickfix", None),
            action("Off", "source.organizeImports", Some("no")),
            action("Sort", "source.organizeImports.biome", None),
        ];
        assert_eq!(organize_imports_action(found).unwrap().title, "Sort");
        assert!(organize_imports_action(vec![action("Fix typo", "quickfix", None)]).is_none());
    }

    #[test]
    fn lines_are_counted_in_the_new_text() {
        assert_eq!(formatted_lines(&[]), 0);
        assert_eq!(formatted_lines(&[edit((2, 0), (2, 3), "x")]), 1);
        // Two lines become three, then a later edit lands one line further down.
        assert_eq!(formatted_lines(&[edit((1, 0), (2, 0), "a\nb\nc\n"), edit((5, 0), (5, 1), "z")]), 5);
    }
}

#[cfg(test)]
mod touch_tests {
    use super::{MAX_TOUCHED_PARTS, touch};

    #[test]
    fn many_apart_parts_collapse_into_one_span() {
        let mut touched = Vec::new();
        for i in 0..=MAX_TOUCHED_PARTS {
            touch(&mut touched, i * 10, i * 10);
        }
        assert_eq!(touched, vec![(0, MAX_TOUCHED_PARTS * 10)]);
    }
}
