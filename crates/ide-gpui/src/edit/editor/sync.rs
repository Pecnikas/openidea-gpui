//! Keeping the text of the editor and of the backend document in step.

use super::*;

impl DocView {
    /// Breakpoints and bookmarks after an edit: a text the host put here moves them line by line.
    pub(super) fn move_marks(&mut self, replaced: Option<Replaced>, cx: &mut Context<Self>) {
        let path = self.path.clone();
        match replaced {
            Some(Replaced::Moved) => {}
            Some(Replaced::Text(old)) => {
                let new = self.text(cx);
                self.breakpoints.update(cx, |b, cx| b.replaced(&path, &old, &new, cx));
                self.bookmarks.update(cx, |b, cx| b.replaced(&path, &old, &new, cx));
                cx.emit(DocEvent::TextMoved(crate::navigate::search::TextMove::replaced(&old, &new)));
                let texts = std::rc::Rc::new((old, new));
                self.intel.update(cx, |_, cx| cx.emit(lsp::IntelEvent::Replaced(path, texts)));
            }
            None => {
                if self.breakpoints.read(cx).has_lost(&path, self.state.read(cx).text().len()) {
                    let text = self.text(cx);
                    self.breakpoints.update(cx, |b, cx| b.text_is(&path, &text, cx));
                }
            }
        }
    }

    /// The line as Recent Locations lists it.
    pub(super) fn line_excerpt(&self, line: u32, cx: &App) -> String {
        let text = self.state.read(cx).text();
        let (from, to) = (text.line_start_offset(line as usize), text.line_end_offset(line as usize));
        text.slice(from..to).to_string().trim().chars().take(crate::navigate::search::MAX_LINE).collect()
    }

    pub(super) fn on_edits(&mut self, event: &InputEditsEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.mirrored == 0 {
            crate::edit::recorder::edits(self, event, window, cx);
        }
        crate::code::importpaste::edited(self, cx);
        crate::project::depupdates::schedule(self, false, cx);
        crate::lang::py::pydantic::schedule(self, false, cx);
        crate::http::httpjson::schedule(self, false, cx);
        crate::lang::config::workflowneeds::schedule(self, false, cx);
        crate::lang::config::cinames::schedule(self, false, cx);
        crate::lang::config::editorconfig::schedule(self, false, cx);
        crate::lang::markup::mdproblems::schedule(self, false, cx);
        crate::lang::jvm::build::pomdup::schedule(self, false, cx);
        crate::code::analysis::configinspect::schedule(self, false, cx);
        crate::lang::rust::axumroutes::schedule(self, false, cx);
        crate::lang::jvm::kotlin::koinmissing::schedule(self, false, cx);
        crate::lang::jvm::kotlin::kotlinnames::schedule(self, false, window, cx);
        crate::lang::rust::diesel::schedule(self, false, cx);
        crate::lang::jvm::java::javainspect::schedule(self, false, cx);
        crate::lang::py::pyinspect::schedule(self, false, cx);
        crate::lang::py::django::schedule(self, false, cx);
        crate::database::sqlstrings::schedule(self, false, cx);
        crate::lang::go::gojet::schedule(self, false, cx);
        crate::testing::cucumber::schedule(self, false, cx);
        crate::code::analysis::textinspect::schedule(self, false, cx);
        crate::code::analysis::spelling::schedule(self, false, cx);
        let mut last = None;
        let mut typed_here = false;
        let mut pasted_cr = false;
        let breakpoints = self.breakpoints.clone();
        let bookmarks = self.bookmarks.clone();
        let replaced = self.replaced.take();
        let mut inside = None;
        let mut dedent = None;
        self.block = None;
        self.edits += 1;
        // The cards hold a caret offset and the host's answer was computed on the text before this edit.
        (self.hier, self.sig, self.iface, self.intro) = (None, None, None, None);
        self.moving = None;
        if self.chooser.as_ref().is_some_and(|c| !c.busy) {
            self.close_chooser(window, cx);
        }
        let by_char = self.state.update(cx, |s, _| s.take_committed_by_char());
        let accepted =
            self.state.update(cx, |s, _| s.take_accepted_data()).and_then(|d| d.as_u64()).map(|n| n as usize);
        let mut late = None;
        let mut typed = None;
        let mut before = std::mem::replace(&mut self.last_text, self.state.read(cx).text().clone());
        for (edit, after) in event.edits() {
            let own = self.mirrored > 0;
            self.mirrored = self.mirrored.saturating_sub(1);
            if !own && let Some(session) = &mut self.snippet {
                match session.edit(edit.start_byte, edit.old_end_byte, edit.new_end_byte) {
                    snippet::Edit::Inside(k) => inside = Some(k),
                    snippet::Edit::Before => {}
                    snippet::Edit::Outside => self.snippet = None,
                }
            }
            let row_edit = RowEdit {
                start: (edit.start_position.row, edit.start_position.column),
                old_end: (edit.old_end_position.row, edit.old_end_position.column),
                new_end: (edit.new_end_position.row, edit.new_end_position.column),
            };
            let path = self.path.clone();
            crate::code::refactor::rename::edited(self, edit.start_byte, edit.old_end_byte, edit.new_end_byte);
            decor::shifted(self, row_edit);
            self.hints.edited(edit.start_byte, edit.old_end_byte, edit.new_end_byte);
            crate::lang::go::goblocks::edited(
                &mut self.added_ends,
                edit.start_byte,
                edit.old_end_byte,
                edit.new_end_byte,
            );
            self.closing.edited(edit.start_byte, edit.old_end_byte, edit.new_end_byte);
            self.plugin_marks.edited(edit.start_byte, edit.old_end_byte, edit.new_end_byte);
            self.review.moved(edit.start_byte, edit.old_end_byte, edit.new_end_byte, after.len());
            self.blame.update(cx, |b, cx| b.edited(row_edit.start.0, row_edit.old_end.0, row_edit.new_end.0, cx));
            if replaced.is_none() {
                breakpoints.update(cx, |b, cx| b.shift(&path, row_edit, cx));
                bookmarks.update(cx, |b, cx| b.shift(&path, row_edit, cx));
                let change = ide_core::TextEdit {
                    range: ide_core::Range::new(
                        lsp::pos_at(&before, edit.start_byte),
                        lsp::pos_at(&before, edit.old_end_byte),
                    ),
                    new_text: after.slice(edit.start_byte..edit.new_end_byte).to_string(),
                };
                self.intel.update(cx, |_, cx| cx.emit(lsp::IntelEvent::Edited(path.clone(), change)));
                let removed = self.sync.byte_slice(edit.start_byte..edit.old_end_byte).unwrap_or_default();
                let by = crate::navigate::search::TextMove::edit(after, edit.start_byte, &removed, edit.new_end_byte);
                cx.emit(DocEvent::TextMoved(by));
            }
            before = after.clone();
            let bottom = if row_edit.old_end.0 == row_edit.new_end.0 { row_edit.old_end.0 } else { usize::MAX };
            for source in self.intel.read(cx).producers(&self.path) {
                let parts = match self.touched.get_mut(source) {
                    Some(parts) => parts,
                    None => self.touched.entry(source.to_owned()).or_default(),
                };
                touch(parts, row_edit.start.0, bottom);
            }
            let insert = after.slice(edit.start_byte..edit.new_end_byte).to_string();
            for d in &mut self.diags {
                d.range = lsp::shift(d.range.clone(), edit.start_byte, edit.old_end_byte, edit.new_end_byte);
            }
            for x in &mut self.find.excluded {
                *x = lsp::shift(x.clone(), edit.start_byte, edit.old_end_byte, edit.new_end_byte);
            }
            if let Some(scope) = self.find.opts.scope.take() {
                self.find.opts.scope = Some(lsp::shift(scope, edit.start_byte, edit.old_end_byte, edit.new_end_byte));
            }
            let extra = self.provider.as_ref().and_then(|p| p.extras.take(edit.start_byte, &insert, accepted));
            if let Some(taken) = extra {
                if !by_char {
                    self.start_snippet(&taken.snippet, edit.start_byte, cx);
                }
                if !taken.edits.is_empty() {
                    let end = edit.new_end_byte;
                    let behind = taken.behind.into_iter().map(|(r, text)| (end + r.start..end + r.end, text)).collect();
                    self.add_edits(taken.edits, edit.start_byte, behind, after, window, cx);
                    self.state.update(cx, |s, _| {
                        if s.text() != after {
                            s.join_history_steps();
                        }
                    });
                } else if let Some(index) = taken.unresolved {
                    late = Some((index, edit.start_byte, edit.new_end_byte));
                }
            }
            pasted_cr |= insert.contains('\r');
            // The backend holds `\n` only; the editor is fixed up below. Edits arrive from the highest
            // offset down, so the lines the paste adds do not move the offsets still to come.
            let insert = ide_text::normalize_line_endings(&insert);
            // Only matched tags follow each other. Capture the deleted text before updating the mirror.
            if !own
                && event.edits().len() == 1
                && (ide_edit::jsxtags::is_jsx(&self.language) || ide_edit::marktags::is_markup(&self.language))
                && !self.sync.has_echoes()
                && let Some(deleted) = self.sync.byte_slice(edit.start_byte..edit.old_end_byte)
            {
                typed = Some((edit.start_byte, deleted, insert.to_string()));
            }
            if self.sync.local_edit(edit.start_byte, edit.old_end_byte, &insert) {
                typed_here = true;
                if self.host_undo.is_some() {
                    self.state.update(cx, |s, _| s.clear_history());
                } else {
                    self.typed_after_refactoring();
                }
            }
            if !own
                && event.edits().len() == 1
                && (matches!(&*insert, "}" | ")" | "]" | ".") || self.language == "svelte" && insert.len() == 1)
                && let Some((span, indent)) = {
                    let text = after.to_string();
                    crate::edit::indent::dedent_close(&text, edit.start_byte)
                        .or_else(|| {
                            (self.language == "svelte")
                                .then(|| crate::edit::indent::dedent_svelte(&text, edit.start_byte))
                                .flatten()
                        })
                        .or_else(|| {
                            crate::lang::web::jschain::on_dot(
                                &self.language,
                                &text,
                                edit.start_byte,
                                &self.indent.unit(),
                            )
                        })
                }
            {
                dedent = Some((span, indent));
            }
            last = Some(after);
        }
        self.move_marks(replaced, cx);
        self.added_ends.extend(self.pending_end.take());
        self.closing.settle();
        if let Some((index, before, end)) = late {
            self.late_edits(index, before, end, window, cx);
        }
        if let Some((span, indent)) = dedent
            && self.state.read(cx).selected_range().is_empty()
        {
            let caret = self.state.read(cx).selected_range().start;
            let caret = (caret + indent.len()).saturating_sub(span.len());
            self.state.update(cx, |s, cx| {
                let out = crate::edit::actions::Out {
                    edits: vec![(span, indent)],
                    sels: vec![crate::edit::actions::Sel::caret(caret)],
                };
                crate::edit::actions::apply(s, out, window, cx);
            });
        }
        if let Some((start, deleted, inserted)) = typed {
            self.follow_tags(start, &deleted, &inserted, window, cx);
        }
        if let Some(after) = last
            && pasted_cr
        {
            // The editor keeps what was pasted; the backend holds `\n` only. One replace over the span
            // of the final text that holds every `\r`, so no position depends on an earlier fix.
            let text = after.to_string();
            let lo = text.find('\r').unwrap_or(0);
            let last_cr = text.rfind('\r').unwrap_or(lo);
            let hi = last_cr + if text[last_cr + 1..].starts_with('\n') { 2 } else { 1 };
            let clean = ide_text::normalize_line_endings(&text[lo..hi]).into_owned();
            self.sync.expect_echo(Replace { start: lo, end: hi, text: clean.clone() });
            let units = |bytes: usize| text[..bytes].encode_utf16().count();
            self.state.update(cx, |state, cx| {
                // One cursor only: a replace acts on every cursor the paste left behind.
                let at = state.cursor_position();
                state.set_cursor_position(at, window, cx);
                state.replace_text_in_range(Some(units(lo)..units(hi)), &clean, window, cx);
            });
        }
        if let Some(after) = last
            && !self.sync.has_echoes()
            && after.len() != self.sync.len_bytes()
        {
            self.sync.replace_local(&after.to_string());
        }
        if let (Some(k), Some(after)) = (inside, last) {
            self.mirror_snippet(k, after, window, cx);
        }
        self.settle_echoes(window, cx);
        self.push_diags(cx);
        if let Some(p) = &self.provider {
            p.menu_is_open(self.state.read(cx).completion_menu_state().open);
        }
        decor::edited(self, cx);
        if !self.plugin_marks.is_empty() || self.hints.has_plugins() {
            self.plugin_marks.paint(cx);
            self.show_plugin_messages(cx);
        }
        self.recovery_touch(cx);
        if typed_here {
            let state = self.state.read(cx);
            let pos = lsp::pos_at(state.text(), state.cursor());
            self.edited_at.retain(|p| p.line != pos.line);
            self.edited_at.push(pos);
        }
        if typed_here && !std::mem::take(&mut self.idle_skip) {
            self.schedule_idle_save(cx);
        }
        self.pump(cx);
        self.release_held(window, cx);
        cx.notify();
    }

    pub(super) fn on_backend(&mut self, event: &BackendEvent, window: &mut Window, cx: &mut Context<Self>) {
        decor::backend_event(self, event, cx);
        crate::lang::py::pydantic::on_event(self, event, cx);
        crate::lang::config::cinames::on_event(self, event, cx);
        crate::lang::dotnet::csharpunused::on_event(self, event, cx);
        crate::lang::jvm::build::pomdup::on_event(self, event, cx);
        crate::code::analysis::configinspect::on_event(self, event, cx);
        crate::lang::rust::axumroutes::on_event(self, event, cx);
        crate::lang::jvm::kotlin::koinmissing::on_event(self, event, cx);
        crate::lang::jvm::kotlin::kotlinnames::on_event(self, event, window, cx);
        crate::lang::rust::diesel::on_event(self, event, cx);
        crate::lang::py::pyinspect::on_event(self, event, cx);
        crate::lang::py::django::on_event(self, event, cx);
        crate::database::sqlstrings::on_event(self, event, cx);
        crate::lang::go::gojet::on_editor_event(self, event, cx);
        crate::testing::cucumber::on_event(self, event, cx);
        crate::code::analysis::textinspect::on_event(self, event, cx);
        crate::code::analysis::spelling::on_event(self, event, cx);
        if let BackendEvent::Ide(IdeEvent::LspRefresh { server, kind: ide_core::event::LspRefreshKind::InlayHints }) =
            event
            && (self.path.extension().is_some_and(|e| e == "dart")
                || ide_host::ops::lsp::lsp_document_servers(&self.backend.host, &self.backend.window, self.doc)
                    .is_ok_and(|servers| servers.contains(server)))
            && let Some(provider) = self.provider.clone()
        {
            self.hints.lookup_inlay(&provider, &self.state, std::time::Duration::ZERO, 0, cx);
            // rust-analyzer has no actions while it loads, and this is how it says that it is done.
            self.hints.bulb_again(&provider, &self.state, cx);
        }
        self.refactoring_event(event, cx);
        if let BackendEvent::Ide(IdeEvent::ProjectTrustChanged { trusted: true, .. }) = event
            && self.manifest.as_mut().is_some_and(|check| check.again_if_failed())
        {
            cx.notify();
        }
        if matches!(event, BackendEvent::Ide(IdeEvent::SettingsChanged { .. })) {
            self.plugin_marks.ask_again();
            crate::lang::jvm::java::javainspect::schedule(self, false, cx);
            let settings = self.backend.effective();
            self.features = theme::code_features(settings.editor.ligatures);
            let (known, editorconfig, detected) = &self.format_inputs;
            self.format_indent =
                crate::edit::indent::effective(&settings, &self.language, *known, editorconfig.as_ref(), None);
            let indent =
                crate::edit::indent::effective(&settings, &self.language, *known, editorconfig.as_ref(), *detected);
            self.state.update(cx, |state, cx| {
                state.set_tab_size(TabSize { tab_size: indent.width(), hard_tabs: !indent.insert_spaces }, cx);
            });
            self.margin_column = Backend::hard_wrap_of(&settings, &self.language);
            crate::shell::viewopts::reapply(&self.state, &self.path, self.provider.is_none(), &settings, window, cx);
            if lsp::is_c_family(&self.path) || self.language.starts_with(crate::config::customtype::ID_PREFIX) {
                self.state.update(cx, |s, cx| s.refresh_semantic_tokens(window, cx));
            }
            if let Some(provider) = self.provider.clone() {
                // Hints already on screen follow the inlay options at once, not at the next edit.
                let state = self.state.clone();
                self.hints.refilter_inlays(&settings.editor, &provider, &state, cx);
            }
            self.decor.look = crate::edit::paint::rainbow::Look::of(&settings);
            self.send.on = settings.editor.appearance.agent_selection_button;
            crate::edit::paint::rainbow::set_look(self.decor.look, cx);
            cx.notify();
        }
        let ours = match event {
            BackendEvent::Ide(IdeEvent::DocPatched { doc, .. }) => *doc == self.doc,
            BackendEvent::Edited { doc, client, .. } | BackendEvent::Snapshot { doc, client, .. } => {
                *doc == self.doc && *client == self.client
            }
            _ => false,
        };
        if ours && (self.state.read(cx).is_composing() || !self.held.is_empty()) {
            self.held.push(event.clone());
            return self.watch_composition(window, cx);
        }
        self.apply_backend(event, window, cx);
    }

    /// The host detected another language for the document (File Types, Override File Type): the open
    /// view takes its highlighting, indentation and margin, and keeps its text, caret and selection.
    fn change_language(&mut self, language: String, window: &mut Window, cx: &mut Context<Self>) {
        let settings = self.backend.effective();
        // A large file opened without highlighting stays without it.
        if !self.state.read(cx).language_name().is_empty() && self.highlighting != Highlighting::None {
            let grammar = crate::edit::paint::syntax::grammar_of(&self.backend.host, &language);
            crate::edit::indent::install_editing(&self.backend.host, &language, &grammar, cx);
            self.state.update(cx, |s, cx| s.set_highlighter(grammar, cx));
        }
        self.format_inputs.0 = crate::edit::indent::convention(&self.backend.host, &language);
        let (known, editorconfig, detected) = &self.format_inputs;
        self.format_indent = crate::edit::indent::effective(&settings, &language, *known, editorconfig.as_ref(), None);
        self.indent = crate::edit::indent::effective(&settings, &language, *known, editorconfig.as_ref(), *detected);
        let indent = self.indent;
        self.state.update(cx, |state, cx| {
            state.set_tab_size(TabSize { tab_size: indent.width(), hard_tabs: !indent.insert_spaces }, cx);
        });
        self.tab_size = indent.tab_size;
        self.margin_column = Backend::hard_wrap_of(&settings, &language);
        let custom = |l: &str| l.starts_with(crate::config::customtype::ID_PREFIX);
        let recolour = custom(&self.language) || custom(&language);
        self.language = language;
        if recolour {
            self.state.update(cx, |s, cx| s.refresh_semantic_tokens(window, cx));
        }
        cx.notify();
    }

    /// Marked text is not in the mirror yet, so a patch now would land at the wrong offsets: it waits
    /// until the composition ends, ends by being cancelled, or the tab is saved.
    pub(super) fn watch_composition(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.watching.is_some() {
            return;
        }
        self.watching = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(std::time::Duration::from_millis(20)).await;
                let done = this.update_in(cx, |this, window, cx| {
                    let release = !this.state.read(cx).is_composing() || this.save_wanted;
                    if release {
                        this.watching = None;
                        this.release_held(window, cx);
                    }
                    release
                });
                if done.unwrap_or(true) {
                    return;
                }
            }
        }));
    }

    fn release_held(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.held.is_empty() || (self.state.read(cx).is_composing() && !self.save_wanted) {
            return;
        }
        self.watching = None;
        for event in std::mem::take(&mut self.held) {
            self.apply_backend(&event, window, cx);
        }
    }

    pub(super) fn apply_backend(&mut self, event: &BackendEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            BackendEvent::Ide(IdeEvent::DocPatched {
                doc,
                base_version,
                version,
                changes,
                from_disk,
                refactoring,
                ..
            }) if *doc == self.doc => {
                let quiet = self.quiet.iter().position(|v| v == version).map(|i| self.quiet.remove(i)).is_some();
                let replaces =
                    self.sync.patch(*base_version, *version, ide_core::ChangeSet { changes: changes.clone() });
                if quiet && !replaces.is_empty() {
                    // The editor cannot map its steps through a foreign edit, so they would undo at the wrong place.
                    self.state.update(cx, |s, _| s.set_history_paused(true));
                    self.show_from(replaces, true, window, cx);
                    self.state.update(cx, |s, _| {
                        s.set_history_paused(false);
                        s.clear_history();
                    });
                } else {
                    self.show(replaces, window, cx);
                }
                if *from_disk {
                    self.read_text = self.state.read(cx).text().clone();
                }
                if quiet {
                    self.typed_after_refactoring();
                } else {
                    self.refactoring_patch(*refactoring, cx);
                }
            }
            BackendEvent::Ide(IdeEvent::DocDirty { doc, dirty, .. }) if *doc == self.doc => {
                self.backend_dirty = *dirty;
                if !dirty {
                    (self.conflict, self.idle_refused) = (None, false);
                    if !self.saving {
                        self.base = Some(recovery::hash(&self.text(cx)));
                    }
                    if self.sync.is_idle() {
                        self.rec_first = None;
                        self.recovery.delete(&self.path);
                    } else {
                        self.recovery_touch(cx);
                    }
                }
            }
            BackendEvent::Ide(IdeEvent::DocDiskConflict { doc, deleted, .. }) if *doc == self.doc => {
                self.conflict = Some(*deleted);
                self.gone &= *deleted;
            }
            BackendEvent::Ide(IdeEvent::DocLanguage { doc, language, .. })
                if *doc == self.doc && language.0 != self.language =>
            {
                self.change_language(language.0.clone(), window, cx);
            }
            BackendEvent::Ide(IdeEvent::DocEncoding { doc, encoding, line_ending, has_bom }) if *doc == self.doc => {
                self.has_bom = *has_bom;
                self.encoding = encoding.clone();
                self.line_ending = line_ending.clone();
            }
            BackendEvent::Ide(IdeEvent::DocReadOnly { doc, read_only })
                if *doc == self.doc && self.library.is_none() =>
            {
                self.set_read_only(*read_only, cx);
            }
            BackendEvent::Edited { doc, client, result } if *doc == self.doc && *client == self.client => {
                let replaces = match result {
                    Ok(version) => {
                        let replaces = self.sync.edit_ok(*version);
                        self.publish_unsent();
                        if let Some((base_version, version, changes)) = self.sync.take_acked() {
                            cx.emit(DocEvent::Acked { base_version, version, changes });
                        }
                        crate::code::importpaste::synced(self, cx);
                        replaces
                    }
                    Err(e) => {
                        self.sync.edit_failed(e.kind, e.message.clone());
                        Vec::new()
                    }
                };
                self.show(replaces, window, cx);
            }
            BackendEvent::Snapshot { doc, client, result } if *doc == self.doc && *client == self.client => {
                match &**result {
                    Ok(info) => {
                        self.mode = info.mode.or(self.mode);
                        let replaces = self.sync.snapshot(&info.text, info.version);
                        self.show(replaces, window, cx);
                    }
                    Err(e) => self.sync.snapshot_failed(e.message.clone()),
                }
            }
            BackendEvent::Saved { doc, result } if *doc == self.doc && self.owner.is_none() => {
                self.saving = false;
                let idle = std::mem::take(&mut self.save_idle);
                match result {
                    Ok(()) => {
                        (self.conflict, self.gone, self.idle_refused) = (None, false, false);
                        self.base = self.save_base.take().or(self.base);
                        self.ktlint_check(cx);
                        self.detekt_check(cx);
                        self.check_requirements(cx);
                        if self.path.file_name().is_some_and(|n| n == "go.mod") && self.edits != self.edits_at_save {
                            self.tidy_due = true;
                        }
                        self.edits_at_save = self.edits;
                        if let Some(b) = &self.bundle {
                            b.update(cx, |b, cx| b.recheck(cx));
                        }
                        if let Some(changes) = self.load_changes.clone() {
                            changes.update(cx, |c, cx| c.saved(&self.path, cx));
                        }
                        cx.emit(DocEvent::Saved);
                    }
                    Err(e) => {
                        self.save_base = None;
                        self.idle_refused |= idle;
                        cx.emit(DocEvent::SaveFailed(e.message.clone()))
                    }
                }
            }
            BackendEvent::SaveRefused { doc } if *doc == self.doc && self.owner.is_none() => {
                self.saving = false;
                self.save_base = None;
                self.idle_refused |= std::mem::take(&mut self.save_idle);
                // The host reports whether the file was deleted; until then, it changed.
                self.conflict.get_or_insert(false);
                cx.emit(DocEvent::SaveRefused);
            }
            BackendEvent::SaveEdits { doc, result } if *doc == self.doc && self.owner.is_none() => {
                self.saving = false;
                // A failed action (no language server) or text typed meanwhile leaves the file as it is.
                if let Ok(found) = result
                    && !found.edits.is_empty()
                    && self.edits == self.step_at
                {
                    let found = found.clone();
                    let before = self.edits;
                    let changed = self.state.update(cx, |state, cx| {
                        let old = state.text().clone();
                        apply_text_edits(state, &found.edits, &found.moves, window, cx);
                        &old != state.text()
                    });
                    // The next step waits for `on_edits`, which sends this text to the host first.
                    if changed && self.edits == before {
                        cx.notify();
                        return;
                    }
                }
            }
            BackendEvent::SaveClean { doc, found } if *doc == self.doc && self.owner.is_none() => {
                self.saving = false;
                // The text typed meanwhile is cleaned by the next save.
                if self.edits == self.step_at && self.clean(found, window, cx) {
                    cx.notify();
                    return;
                }
            }
            BackendEvent::Reloaded { doc, result } if *doc == self.doc && self.owner.is_none() => match result {
                Ok(()) => {
                    self.base = Some(recovery::hash(&self.text(cx)));
                    self.read_text = self.state.read(cx).text().clone();
                }
                Err(e) => cx.emit(DocEvent::SaveFailed(e.message.clone())),
            },
            _ => return,
        }
        self.pump(cx);
        cx.notify();
    }

    /// An echo the editor never reported (it normalised the text, or a replace changed nothing) would
    /// switch the length check off and swallow a later equal edit: once the events are in, take the
    /// editor's text as it is.
    fn settle_echoes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.sync.has_echoes() {
            return;
        }
        let view = cx.entity();
        window.defer(cx, move |_, cx| {
            view.update(cx, |this, cx| {
                if this.sync.has_echoes() {
                    let text = this.state.read(cx).text().to_string();
                    this.sync.replace_local(&text);
                    this.pump(cx);
                    cx.notify();
                }
            })
        });
    }

    /// Puts what the backend changed into the editor, keeping the selection where it was.
    pub(super) fn show(&mut self, replaces: Vec<Replace>, window: &mut Window, cx: &mut Context<Self>) {
        self.show_from(replaces, false, window, cx);
    }

    /// [`Self::show`]; `sibling` when another view of the document made the change.
    fn show_from(&mut self, replaces: Vec<Replace>, sibling: bool, window: &mut Window, cx: &mut Context<Self>) {
        if replaces.is_empty() {
            return;
        }
        let before = self.state.read(cx).text().clone();
        let inside = self.call_inside.take();
        let locked = self.read_only;
        self.state.update(cx, |state, cx| {
            let selection = state.selected_range();
            let (mut start, mut end) = (selection.start, selection.end);
            let end_of_text = state.text().len();
            let shift = |p: usize, r: &Replace| match p {
                // The line break a save adds to the last line leaves the caret there.
                p if p == r.start && r.start == end_of_text && r.text == "\n" => p,
                p if p >= r.end => p + r.text.len() - (r.end - r.start),
                p if p > r.start => r.start + r.text.len(),
                p => p,
            };
            let mut edits = Vec::with_capacity(replaces.len());
            for r in &replaces {
                edits.push((r.start..r.end, r.text.clone()));
                (start, end) = (shift(start, r), shift(end, r));
            }
            let landed = |r: &&Replace| inside.is_some_and(|at| r.start <= at && at <= r.end && r.text.ends_with("()"));
            if selection.is_empty() && inside == Some(selection.start) && replaces.iter().any(|r| landed(&r)) {
                (start, end) = (start - 1, end - 1);
            }
            if locked {
                state.set_readonly(false, cx);
            }
            state.edit_atomic(&edits, &[(start..end, false)], window, cx);
            if locked {
                state.set_readonly(true, cx);
            }
        });
        // The host's own changes reach every view: the one that owns the document moves the marks.
        if *self.state.read(cx).text() != before {
            let moved = sibling || self.owner.as_ref().is_some_and(|o| o.upgrade().is_some());
            self.replaced = Some(if moved { Replaced::Moved } else { Replaced::Text(before.to_string()) });
        }
        self.settle_echoes(window, cx);
    }

    /// The project's machine is out of reach: edits stay here until [`DocView::reopened`].
    pub fn set_offline(&mut self) {
        (self.offline, self.reopening) = (true, false);
        (self.saving, self.save_steps) = (false, None);
    }

    /// The file could not be opened again: a save that waited for it is refused.
    pub(super) fn reopen_failed(&mut self, cx: &mut Context<Self>) {
        self.reopening = false;
        self.pump(cx);
    }

    /// The project's machine is back and has the file open as `info`: the same document, or a fresh one when its
    /// server was started again.
    pub(crate) fn reopened(
        &mut self,
        info: &ide_workspace::DocumentInfo,
        restarted: bool,
        keep: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        (self.offline, self.reopening) = (false, false);
        self.mode = info.mode.or(self.mode);
        self.forget_refactorings(restarted);
        if info.id == self.doc && !restarted {
            self.sync.resync();
        } else {
            self.doc = info.id;
            self.backend.doc_opened(info.id, info.path.to_path_buf());
            self.backend_dirty = info.dirty;
            self.read_text = gpui_kit::component::input::Rope::from(info.text.as_str());
            let replaces = self.sync.reopened(&info.text, info.version, keep);
            self.show(replaces, window, cx);
        }
        self.pump(cx);
        cx.notify();
    }

    /// Sends what is due: the next sync request, then a wanted reload or save once the backend has
    /// everything the editor has typed.
    pub(super) fn pump(&mut self, cx: &mut Context<Self>) {
        self.send_due(cx);
        self.tell_waiting();
    }

    fn send_due(&mut self, cx: &mut Context<Self>) {
        if self.reopening {
            return;
        }
        if self.offline {
            self.reload_wanted = false;
            if std::mem::take(&mut self.save_wanted) && !std::mem::take(&mut self.save_auto) {
                let why = crate::app::locale::text("not connected, the text is kept here");
                cx.emit(DocEvent::SaveFailed(format!("{}: {why}", self.name())));
            }
            return;
        }
        let (doc, client) = (self.doc, self.client);
        match self.sync.next_request() {
            Some(Request::Edit { base_version, changes }) => self.backend.call_ordered(move |host, w| async move {
                let result = ops::doc::doc_edit(&host, &w, doc, base_version, changes).await;
                BackendEvent::Edited { doc, client, result }
            }),
            Some(Request::Snapshot) => self.backend.call_ordered(move |host, w| async move {
                let result = Box::new(ops::doc::doc_snapshot(&host, &w, doc).await);
                BackendEvent::Snapshot { doc, client, result }
            }),
            None => {}
        }
        self.publish_unsent();
        if let Some(failure) = self.sync.failure()
            && (self.save_wanted || self.reload_wanted)
        {
            self.save_wanted = false;
            self.reload_wanted = false;
            // The next save asks for its actions on save afresh.
            self.save_steps = None;
            cx.emit(DocEvent::SaveFailed(format!("{}: {failure}", self.name())));
            return;
        }
        if self.siblings_failed() && (self.save_wanted || self.reload_wanted) {
            self.save_wanted = false;
            self.reload_wanted = false;
            // The next save asks for its actions on save afresh.
            self.save_steps = None;
            cx.emit(DocEvent::SaveFailed(format!("{}: the other view's text did not reach the host", self.name())));
            return;
        }
        if !self.sync.is_idle() || self.saving || self.siblings_unsent() {
            return;
        }
        if self.reload_wanted {
            self.reload_wanted = false;
            self.backend.call_ordered(move |host, w| async move {
                let result = ops::doc::doc_reload_from_disk(&host, &w, doc).await;
                BackendEvent::Reloaded { doc, result }
            });
        } else if self.save_wanted {
            // Tools › Actions on Save: Optimize Imports, Code Cleanup, then Reformat Code, each on the text the last
            // one left.
            let (host, window) = (&self.backend.host, &self.backend.window);
            let script = is_script_language(&self.language);
            let steps = self.save_steps.get_or_insert_with(|| {
                let settings = crate::backend::effective_settings(host, window);
                let imports = settings.actions_on_save.optimize_imports;
                let cleanup = settings.actions_on_save.cleanup;
                let rearrange = settings.actions_on_save.rearrange;
                let wanted = [
                    (SaveStep::Source("source.removeUnusedImports", 0), imports && script),
                    (SaveStep::OptimizeImports, imports),
                    (SaveStep::Rearrange, rearrange),
                    // `source.fixAll` of each server in turn: vtsls, then ESLint.
                    (SaveStep::Source("source.fixAll", 0), cleanup),
                    (SaveStep::Source("source.fixAll", 1), cleanup),
                    (SaveStep::Reformat, settings.editor.format_on_save),
                    // Last: what the others and the formatters of servers and plugins wrote is cleaned too.
                    (SaveStep::Clean, true),
                ];
                wanted
                    .into_iter()
                    .filter(|(_, on)| *on && !self.read_only && !self.save_idle)
                    .map(|(step, _)| step)
                    .collect()
            });
            let mut next = (!steps.is_empty()).then(|| steps.remove(0));
            if next == Some(SaveStep::Clean) {
                next = None;
                if let Some(text) = self.cleanable(cx) {
                    self.saving = true;
                    self.step_at = self.edits;
                    let base = self.read_text.clone();
                    let (language, path) = (self.language.clone(), self.path.clone());
                    self.backend.call_ordered(move |host, w| async move {
                        let found = save_cleaning(&host, &w, doc, base, text, language, path).await;
                        BackendEvent::SaveClean { doc, found: found.unwrap_or_default() }
                    });
                    return;
                }
            }
            if let Some(step) = next {
                self.saving = true;
                self.step_at = self.edits;
                let format = self.format_indent;
                self.backend.call_ordered(move |host, w| async move {
                    let result = save_step(&host, &w, doc, step, format).await;
                    BackendEvent::SaveEdits { doc, result }
                });
                return;
            }
            self.save_steps = None;
            self.save_wanted = false;
            self.saving = true;
            self.save_base = Some(recovery::hash(&self.text(cx)));
            if std::mem::take(&mut self.save_auto) {
                self.backend.call_ordered(move |host, w| async move {
                    match ops::doc::doc_autosave(&host, &w, doc).await {
                        Ok(false) => BackendEvent::SaveRefused { doc },
                        result => BackendEvent::Saved { doc, result: result.map(drop) },
                    }
                });
            } else {
                self.backend.call_ordered(move |host, w| async move {
                    let result = ops::doc::doc_save(&host, &w, doc).await;
                    BackendEvent::Saved { doc, result }
                });
            }
        }
    }
}
