//! Live templates, surrounding, Emmet and matching tags: what Tab and typing expand.

use super::*;

impl DocView {
    /// JSX: `>` closes the tag and `</` completes the closing tag. In every markup, the other tag of a pair takes a tag's new name
    /// (Smart Keys › Simultaneous tag editing).
    pub(super) fn follow_tags(
        &mut self,
        start: usize,
        deleted: &str,
        inserted: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only || self.snippet.is_some() || self.rename_active() {
            return;
        }
        let (text, caret) = {
            let s = self.state.read(cx);
            let sels = crate::edit::actions::selections(s);
            if sels.len() != 1 || sels[0].anchor != sels[0].head {
                return;
            }
            (s.text().to_string(), sels[0].head)
        };
        let lang = self.language.as_str();
        let end = start + inserted.len();
        let follow = match inserted {
            ">" => crate::lang::web::jsxtags::close_on_gt(lang, &text, end),
            "/" => crate::lang::web::jsxtags::complete_close(lang, &text, end),
            _ => None,
        };
        let follow = follow.or_else(|| {
            let read = |s: &ide_core::settings::Settings| s.editor.smart_keys.simultaneous_tag_editing;
            let on = match self.backend.host.project(&self.backend.window) {
                Ok(project) => project.settings.read_effective(read),
                Err(_) => self.backend.host.global_settings.read_effective(read),
            };
            on.then(|| {
                crate::lang::web::jsxtags::rename_partner(lang, &text, start, end, deleted)
                    .or_else(|| crate::edit::typing::marktags::rename_partner(lang, &text, start, end, deleted))
            })
            .flatten()
        });
        let Some(f) = follow else { return };
        match inserted {
            ">" => self.closing.adds(f.range.start, &f.insert),
            "/" => self.closing.completes(f.range.start + f.insert.len(), &f.insert),
            _ => {}
        }
        let caret = f.caret.unwrap_or_else(|| {
            if f.range.end <= caret { (caret + f.insert.len()).saturating_sub(f.range.len()) } else { caret }
        });
        // The follow-up is the editor's own edit, not typing.
        self.mirrored = 1;
        self.state.update(cx, |s, cx| {
            let out = crate::edit::actions::Out {
                edits: vec![(f.range, f.insert)],
                sels: vec![crate::edit::actions::Sel::caret(caret)],
            };
            crate::edit::actions::apply(s, out, window, cx);
        });
    }

    pub(super) fn start_snippet(&mut self, snippet: &snippet::Snippet, at: usize, cx: &mut Context<Self>) {
        self.snippet = Session::start(snippet, at);
        let first = snippet.stops.first().map(|s| s[0].start + at..s[0].end + at);
        if let Some(range) = first {
            self.state.update(cx, |state, cx| state.set_selected_range(range, cx));
        }
    }

    /// cmd-J: the completion list with the templates applicable here only; typing keeps filtering it.
    pub(super) fn insert_live_template(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(provider) = self.provider.clone() else { return };
        provider.templates_only.set(true);
        self.state.update(cx, |s, cx| {
            s.dismiss_completion_overlay(cx);
            s.show_completions(window, cx);
        });
    }

    /// cmd-alt-T and cmd-alt-J: the surrounders of the language and the `$SELECTION$` templates around the selection,
    /// or around the line at the caret.
    pub(super) fn surround_with(&mut self, templates_only: bool, window: &mut Window, cx: &mut Context<Self>) {
        use crate::edit::snippets::templates as t;
        if self.read_only {
            return;
        }
        let state = self.state.read(cx);
        let caret = state.selected_range();
        let on_line = caret.is_empty() && crate::edit::actions::selections(state).len() <= 1;
        let Some(provider) = self.provider.clone().filter(|_| on_line) else {
            return self.surround_show(templates_only, None, cx);
        };
        let text = state.text().clone();
        let line = lsp::pos_at(&text, text.line_start_offset(text.offset_to_point(caret.start).row));
        let rev = self.decor.rev;
        let task = provider.ask(&provider.action, text.len(), cx, move |host, w, id, doc| async move {
            ide_host::ops::syntax::syntax_structural_ranges(&host, &w, doc, line, Some(id)).await
        });
        cx.spawn_in(window, async move |this, cx| {
            // A refused or late call leaves the caret line as the target.
            let found = task.await.ok();
            this.update(cx, |this, cx| {
                if this.decor.rev != rev || this.state.read(cx).selected_range() != caret {
                    return;
                }
                let text = this.state.read(cx).text().clone();
                macro_rules! span {
                    ($n:expr) => {
                        $n.filter(|n| !n.error)
                            .map(|n| lsp::offset_of(&text, n.range.start)..lsp::offset_of(&text, n.range.end))
                    };
                }
                let target = found
                    .and_then(|r| t::multi_line_statement(&text.to_string(), span!(r.statement), span!(r.declaration)));
                this.surround_show(
                    templates_only,
                    target.filter(|r| r.start <= caret.start && caret.start <= r.end),
                    cx,
                );
            })
            .ok();
        })
        .detach();
    }

    fn surround_show(&mut self, templates_only: bool, target: Option<std::ops::Range<usize>>, cx: &mut Context<Self>) {
        use crate::edit::snippets::templates as t;
        let state = self.state.read(cx);
        let text = state.text().to_string();
        let sel = state.selected_range();
        let selected = !sel.is_empty();
        let line_start = |at: usize| text[..at].rfind('\n').map_or(0, |i| i + 1);
        let line_end = |at: usize| text[at..].find('\n').map_or(text.len(), |i| at + i);
        let (mut from, mut to) = if selected {
            (sel.start, sel.end)
        } else {
            target.map_or((line_start(sel.start), line_end(sel.start)), |r| (r.start, r.end))
        };
        let first = line_start(from);
        let indent: String = text[first..].chars().take_while(|c| *c == ' ' || *c == '\t').collect();
        if from - first <= indent.len() {
            from = first + indent.len();
        }
        while to > from && text[..to].ends_with(char::is_whitespace) {
            to -= text[..to].chars().next_back().map_or(1, char::len_utf8);
        }
        let last_end = line_end(to);
        let lines = !selected || (from == first + indent.len() && text[to..last_end].trim().is_empty());
        if lines && self.language == "ruby" {
            to = Some(t::heredocs_end(&text, last_end)).filter(|end| *end > last_end).unwrap_or(to);
        }
        let selection = text[from..to].to_owned();
        let inline = selected && line_start(to) == first && !selection.trim().is_empty();
        let user = t::User::load(&self.backend.dirs.config);
        let jsx = crate::lang::web::jsxtags::is_part(&self.language, &text, from..to).then_some("jsx");
        let indented = !indent.is_empty();
        let mut entries = t::surround_entries(&user, &self.language, lines, inline, indented, templates_only, jsx);
        let json = (!templates_only && matches!(self.language.as_str(), "json" | "jsonc")).then(|| {
            let around = if selected { sel.clone() } else { line_start(sel.start)..line_end(sel.start) };
            crate::lang::json::jsonsurround::target(&text, around, !selected)
        });
        let json = json.flatten();
        if let Some(target) = &json {
            entries.splice(0..0, crate::lang::json::jsonsurround::entries(target.kind));
        }
        let emmet = !selection.trim().is_empty()
            && crate::edit::typing::emmet::Options::load(&self.backend.dirs.config).enabled;
        if emmet && crate::edit::typing::emmet::wrap::syntax(&self.language, &text, from..to, !selected).is_some() {
            entries.push(t::Entry {
                id: crate::edit::typing::emmet::wrap::ENTRY.into(),
                label: "Emmet".into(),
                description: crate::app::locale::text("Surround with an Emmet abbreviation").to_string(),
                body: String::new(),
                variables: Vec::new(),
                mnemonic: None,
                template: true,
            });
        }
        if entries.is_empty() {
            return;
        }
        let at = state.range_to_bounds(&(sel.start..sel.start)).unwrap_or_default();
        crate::ui::ctxpop::preselect(crate::edit::snippets::tplui::MENU, 0, cx);
        self.surround = Some(crate::edit::snippets::tplui::Surround {
            at: point(at.origin.x, at.origin.y + at.size.height),
            entries,
            range: from..to,
            selection,
            indent,
            postfix: Vec::new(),
            json: json.map(|t| t.range),
            rev: None,
        });
        cx.notify();
    }

    /// Asks for the abbreviation that goes around the text of `pop`; one with no place for it is asked for again.
    fn ask_emmet_wrap(
        &mut self,
        pop: crate::edit::snippets::tplui::Surround,
        typed: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::ui::prompt::{Choice, Prompt};
        let ask = crate::app::locale::text("Abbreviation, e.g.");
        let mut body = format!("{ask} ul>li*");
        if !typed.is_empty() {
            let refused = crate::app::locale::text("This abbreviation has no place for the selected text.");
            body = format!("{refused}\n{body}");
        }
        let (view, rev) = (cx.weak_entity(), self.decor.rev);
        let ok = Choice::new("OK", move |abbreviation, window, cx| {
            let done = |this: &mut Self, cx: &mut Context<Self>| {
                let abbreviation = abbreviation.unwrap_or_default();
                if abbreviation.trim().is_empty() || this.read_only || this.decor.rev != rev {
                    return;
                }
                let text = this.state.read(cx).text().to_string();
                let whole = this.state.read(cx).selected_range().is_empty();
                let syntax = crate::edit::typing::emmet::wrap::syntax(&this.language, &text, pop.range.clone(), whole);
                let selection =
                    crate::edit::snippets::templates::dedent_selection(&pop.selection, &pop.indent).join("\n");
                let wrapped = syntax.and_then(|s| crate::edit::typing::emmet::wrap::wrap(&abbreviation, &selection, s));
                let Some(wrapped) = wrapped else { return this.ask_emmet_wrap(pop, abbreviation, window, cx) };
                let snippet = crate::edit::snippets::templates::reindent(&wrapped, &pop.indent, &this.indent.unit());
                this.replace_with_snippet(pop.range, crate::edit::snippets::snippet::parse(&snippet), window, cx);
            };
            view.update(cx, done).ok();
        });
        let prompt = Prompt {
            title: "Surround with Emmet".into(),
            body,
            input: Some(typed),
            choices: vec![ok.primary(), Choice::cancel()],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// Update Tag with Emmet: asks for an abbreviation and applies it to the element around the caret.
    pub(crate) fn update_tag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use crate::ui::prompt::{Choice, Prompt};
        if self.read_only || !crate::edit::typing::emmet::Options::load(&self.backend.dirs.config).enabled {
            return;
        }
        let find = |this: &Self, cx: &App| {
            let state = this.state.read(cx);
            let text = state.text().to_string();
            let tag = crate::edit::typing::emmet::tag::enclosing(&text, state.cursor(), &this.language);
            tag.map(|t| (text, t))
        };
        let Some((text, tag)) = find(self, cx) else {
            return self.say(Level::Info, "No tag at the caret".into(), cx);
        };
        let ask = crate::app::locale::text("Abbreviation for <{0}>, e.g.").replace("{0}", &text[tag.name]);
        let view = cx.weak_entity();
        let ok = Choice::new("OK", move |abbreviation, window, cx| {
            let done = |this: &mut Self, cx: &mut Context<Self>| {
                let abbreviation = abbreviation.unwrap_or_default();
                let Some((text, tag)) = find(this, cx).filter(|_| !abbreviation.trim().is_empty()) else { return };
                let Some(edits) = crate::edit::typing::emmet::tag::update(&text, &this.language, &tag, &abbreviation)
                else {
                    let refused = crate::app::locale::text("'{0}' does not describe a single element.");
                    return this.say(Level::Warning, refused.replace("{0}", abbreviation.trim()), cx);
                };
                let caret = this.state.read(cx).cursor();
                let mut at = caret;
                for (range, new) in edits.iter().filter(|(r, _)| r.start < caret) {
                    at = if range.end <= caret { at + new.len() - range.len() } else { at + range.start - caret };
                }
                this.state.update(cx, |s, cx| s.edit_atomic(&edits, &[(at..at, false)], window, cx));
            };
            view.update(cx, done).ok();
        });
        let prompt = Prompt {
            title: "Update Tag with Emmet".into(),
            body: format!("{ask} section.card#main[data-x=1]"),
            input: Some(String::new()),
            choices: vec![ok.primary(), Choice::cancel()],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    pub(crate) fn surround_pick(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        use crate::edit::snippets::templates as t;
        let Some(pop) = self.surround.take() else { return };
        cx.notify();
        if pop.rev.is_some_and(|rev| rev != self.decor.rev) {
            return;
        }
        if let Some(row) = pop.postfix.get(id) {
            self.apply_row(row, pop.range.start, window, cx);
            self.state.update(cx, |s, cx| s.focus(window, cx));
            return;
        }
        let (Some(provider), Some(entry)) = (self.provider.clone(), pop.entries.get(id)) else { return };
        let state = self.state.read(cx);
        let text = state.text().clone();
        if text.slice(pop.range.clone()) != pop.selection {
            return;
        }
        let (mut range, mut selection, mut indent) = (pop.range.clone(), pop.selection.clone(), pop.indent.clone());
        if let Some(json) = pop.json.clone().filter(|_| crate::lang::json::jsonsurround::is_own(entry)) {
            let line = text.line_start_offset(text.offset_to_point(json.start).row);
            indent = text.slice(line..json.start).chars().take_while(|c| matches!(c, ' ' | '\t')).collect();
            selection = crate::lang::json::jsonsurround::surrounded(entry, &text.slice(json.clone()).to_string());
            range = json;
        }
        if entry.id == crate::edit::typing::emmet::wrap::ENTRY {
            return self.ask_emmet_wrap(pop, String::new(), window, cx);
        }
        let (unit, path) = (self.indent.unit(), self.path.to_string_lossy().into_owned());
        let before = lsp::text_before(&text, range.start);
        let site = t::Site {
            before: &before,
            language: &self.language,
            path: &path,
            in_code: true,
            context: None,
            unit: &unit,
            go_return: None,
        };
        let snippet = crate::edit::snippets::snippet::parse(&t::surround_snippet(entry, &selection, &indent, &site));
        provider.extras.expect(range.start, snippet.clone());
        self.state.update(cx, |s, cx| {
            let units = |b: usize| text.offset_to_offset_utf16(b);
            s.replace_text_in_range_silent(Some(units(range.start)..units(range.end)), &snippet.text, window, cx);
            s.focus(window, cx);
        });
    }

    /// Tab on a live template abbreviation or a postfix key: the word (and expression) before the caret becomes the
    /// expanded template, as one edit; false when there is nothing to expand.
    pub(super) fn expand_template(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        use crate::edit::snippets::templates as t;
        let (Some(provider), false) = (self.provider.clone(), self.read_only) else { return false };
        let state = self.state.read(cx);
        let range = state.selected_range();
        if !range.is_empty() || state.completion_menu_state().open || self.snippet.is_some() {
            return false;
        }
        let text = state.text().clone();
        let in_code = lsp::in_code(state, range.start);
        let before = lsp::text_before(&text, range.start);
        let unit = self.indent.unit();
        let path = self.path.to_string_lossy().into_owned();
        let user = t::User::load(&self.backend.dirs.config);
        let context = lsp::template_context(&self.language, &text, range.start);
        let site = t::Site {
            before: &before,
            language: &self.language,
            path: &path,
            in_code,
            context,
            unit: &unit,
            go_return: None,
        };
        let Some(row) = t::tab_row(&site, &user) else { return false };
        if !row.postfix {
            self.apply_row(&row, range.start, window, cx);
            return true;
        }
        let dot = range.start - row.typed.len() - 1;
        let last = before[..before.len() - row.typed.len() - 1].chars().next_back().map_or(1, char::len_utf8);
        let offset = text.offset_to_offset_utf16(dot - last) as u32;
        let (language, unit) = (self.language.clone(), unit);
        let (rev, away) = (self.decor.rev, self.away);
        let len = text.len();
        let task = provider.ask(&provider.action, len, cx, move |host, w, _, doc| async move {
            ide_host::ops::doc::doc_selection_ranges(&host, &w, doc, offset).await
        });
        let go_return = lsp::go_return(&self.backend, &self.language, &text, range.start, cx);
        let done = move |this: &mut Self,
                         ranges: Vec<ide_core::Range>,
                         go_return: Option<String>,
                         window: &mut Window,
                         cx: &mut Context<Self>| {
            // A tab switch invalidates the key even if focus has yet to move or has already returned.
            if this.away != away || !this.focused(window, cx) {
                return;
            }
            if this.decor.rev != rev || this.state.read(cx).selected_range() != range {
                return this.plain_tab(window, cx);
            }
            let rope = this.state.read(cx).text().clone();
            let before = lsp::text_before(&rope, range.start);
            let base = range.start - before.len();
            let spans: Vec<_> = ranges
                .iter()
                .map(|x| lsp::offset_of(&rope, x.start)..lsp::offset_of(&rope, x.end))
                .filter(|x| x.start >= base)
                .map(|x| x.start - base..x.end.saturating_sub(base))
                .collect();
            let path = this.path.to_string_lossy().into_owned();
            let user = t::User::load(&this.backend.dirs.config);
            let site = t::Site {
                before: &before,
                language: &language,
                path: &path,
                in_code: true,
                context: None,
                unit: &unit,
                go_return: go_return.as_deref(),
            };
            let mut rows = t::tab_postfix(&site, &user, &spans);
            match rows.len() {
                0 => this.plain_tab(window, cx),
                1 => this.apply_row(&rows[0].1, range.start, window, cx),
                _ => {
                    let at = this.state.read(cx).range_to_bounds(&(range.start..range.start)).unwrap_or_default();
                    let entries = rows
                        .iter()
                        .enumerate()
                        .map(|(i, (label, _))| t::Entry {
                            id: i.to_string(),
                            label: label.clone(),
                            description: String::new(),
                            body: String::new(),
                            variables: Vec::new(),
                            mnemonic: None,
                            template: false,
                        })
                        .collect();
                    crate::ui::ctxpop::preselect(crate::edit::snippets::tplui::MENU, 0, cx);
                    this.surround = Some(crate::edit::snippets::tplui::Surround {
                        at: point(at.origin.x, at.origin.y + at.size.height),
                        entries,
                        range: range.clone(),
                        selection: String::new(),
                        indent: String::new(),
                        postfix: rows.drain(..).map(|r| r.1).collect(),
                        json: None,
                        rev: None,
                    });
                    cx.notify();
                }
            }
        };
        cx.spawn_in(window, async move |this, cx| {
            // Restricted mode refuses the host call: the innermost expression still expands.
            let ranges = task.await.unwrap_or_default();
            let go_return = go_return.await;
            this.update_in(cx, |this, window, cx| done(this, ranges, go_return, window, cx)).ok();
        })
        .detach();
        true
    }

    /// The Tab whose expansion was dropped: it indents where the caret is now, if this editor still has the keys.
    pub(super) fn plain_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.focused(window, cx) {
            self.plain_tab = true;
            window.dispatch_action(IndentInline.boxed_clone(), cx);
        }
    }

    pub(crate) fn apply_row(
        &mut self,
        row: &crate::edit::snippets::templates::Row,
        caret: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::edit::snippets::templates as t;
        self.replace_with_snippet(t::spans(row, caret), t::snippet_of(row), window, cx);
    }

    /// The Emmet abbreviation before the caret becomes markup or CSS when `key` is the one that expands it.
    pub(super) fn expand_emmet(
        &mut self,
        key: crate::edit::typing::emmet::Key,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        use crate::edit::snippets::templates as t;
        if self.read_only
            || self.provider.is_none()
            || self.snippet.is_some()
            || !crate::edit::typing::emmet::applies(&self.language)
        {
            return false;
        }
        let state = self.state.read(cx);
        let range = state.selected_range();
        if !range.is_empty() || state.completion_menu_state().open || crate::edit::actions::selections(state).len() > 1
        {
            return false;
        }
        let options = crate::edit::typing::emmet::Options::load(&self.backend.dirs.config);
        if options.expand_key != key {
            return false;
        }
        let text = state.text().to_string();
        let found = crate::edit::typing::emmet::expand(&self.language, &text, range.start, &options);
        let Some((at, snippet)) = found else { return false };
        let line = &text[text[..at.start].rfind('\n').map_or(0, |i| i + 1)..];
        let indent = t::indentation(line);
        let snippet = crate::edit::snippets::snippet::parse(&t::reindent(&snippet, indent, &self.indent.unit()));
        self.replace_with_snippet(at, snippet, window, cx);
        true
    }

    /// One edit; the caret then walks the tab stops of `snippet`.
    fn replace_with_snippet(
        &mut self,
        at: std::ops::Range<usize>,
        snippet: crate::edit::snippets::snippet::Snippet,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(provider) = self.provider.clone() else { return };
        provider.extras.expect(at.start, snippet.clone());
        self.state.update(cx, |s, cx| {
            let units = |b: usize| s.text().offset_to_offset_utf16(b);
            let range = units(at.start)..units(at.end);
            s.replace_text_in_range_silent(Some(range), &snippet.text, window, cx);
        });
    }

    /// Choose Lookup Item Replace (Tab): with the completion list open, accepts the selected item and replaces the rest of the word behind the caret.
    pub(super) fn accept_on_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let state = self.state.read(cx);
        let menu = state.completion_menu_state();
        let Some(mut item) = menu.items.get(menu.selected).filter(|_| menu.open && !self.read_only).cloned() else {
            return false;
        };
        let (text, caret) = (state.text().clone(), state.selected_range().end);
        let start = menu.trigger_start_offset.unwrap_or(caret).min(caret);
        let mut range = start..caret;
        if let Some(lsp_types::CompletionTextEdit::Edit(edit)) = &item.text_edit {
            range = text.position_to_offset(&edit.range.start)..text.position_to_offset(&edit.range.end);
        }
        let end = range.end.max(caret);
        let tab_end = self.provider.as_ref().and_then(|p| p.tab_end(&item, caret));
        range.end = tab_end.map_or_else(|| lsp::identifier_end(&text, end), |t| t.max(end));
        if let Some(lsp_types::CompletionTextEdit::Edit(edit)) = &mut item.text_edit {
            edit.range =
                lsp_types::Range::new(text.offset_to_position(range.start), text.offset_to_position(range.end));
        }
        self.state.update(cx, |s, cx| {
            s.insert_completion(&item, range, window, cx);
            s.route_overlay_action(Box::new(gpui_kit::component::input::Escape), window, cx);
        });
        true
    }

    /// Tab and shift-tab while a snippet is being walked; false when there is none.
    pub(super) fn snippet_step(&mut self, forward: bool, cx: &mut Context<Self>) -> bool {
        let Some(session) = &mut self.snippet else { return false };
        let range = session.go(forward);
        if session.finished() {
            self.snippet = None;
        }
        self.state.update(cx, |state, cx| state.set_selected_range(range, cx));
        true
    }

    /// The user typed into range `k` of the current stop: its mirrors take the same text, the caret stays.
    pub(super) fn mirror_snippet(
        &mut self,
        k: usize,
        after: &gpui_kit::component::input::Rope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = &mut self.snippet else { return };
        let edits = session.mirror(k, |r| after.slice(r.start.min(after.len())..r.end.min(after.len())).to_string());
        if edits.is_empty() {
            return;
        }
        self.mirrored = edits.len();
        let units = |bytes: usize| after.offset_to_offset_utf16(bytes);
        self.state.update(cx, |state, cx| {
            let caret = state.selected_range();
            let moved: isize = edits
                .iter()
                .filter(|(r, _)| r.end <= caret.start)
                .map(|(r, t)| t.len() as isize - r.len() as isize)
                .sum();
            for (r, t) in &edits {
                state.replace_text_in_range_silent(Some(units(r.start)..units(r.end)), t, window, cx);
            }
            let shift = |p: usize| p.saturating_add_signed(moved);
            state.set_selected_range(shift(caret.start)..shift(caret.end), cx);
        });
    }
}
