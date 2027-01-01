//! The symbol at the caret: its usages, implementations and related files, safe delete, and the sources of a library.

use super::*;

impl DocView {
    /// Moves the caret to `at` and lists its usages.
    pub(crate) fn show_usages(&mut self, at: Pos, window: &mut Window, cx: &mut Context<Self>) {
        self.goto(at, window, cx);
        self.find_references(window, cx);
    }

    /// Moves the caret to `at` and lists its implementations (a server's implementations lens).
    pub(crate) fn show_implementations(&mut self, at: Pos, window: &mut Window, cx: &mut Context<Self>) {
        self.goto(at, window, cx);
        self.goto_kind(ide_lsp::types::GotoKind::Implementation, "Implementations", window, cx);
    }

    /// Lists the usages in the Search window; those a server finds early are shown while it searches on.
    pub(crate) fn find_references(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(provider) = self.provider.clone() else { return };
        let intel = self.intel.clone();
        let word = self.word(cx);
        let state = self.state.read(cx);
        let (len, pos) = (state.text().len(), lsp::pos_at(state.text(), state.cursor()));
        let origin = (self.path.clone(), pos);
        let python = self.language == "python";
        let options = crate::navigate::usagesettings::options(&self.backend);
        let (asked, text) = (self.path.clone(), word.clone());
        use futures::StreamExt as _;
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        let task = provider.ask(&provider.usages, len, cx, move |host, w, id, doc| async move {
            // Whether the only usage is gone to shows once all are found.
            let partial = move |found| {
                if !options.skip_single {
                    tx.unbounded_send((id, found)).ok();
                }
            };
            let mut found = match python {
                true => crate::lang::py::python::references(&host, &w, id, doc, pos, false, partial).await?,
                false => hints::references_so_far(&host, &w, id, doc, pos, false, partial).await?,
            };
            if options.text_occurrences && !text.is_empty() {
                found = crate::navigate::usagesettings::with_text(&host, &w, id, &asked, &text, found).await?;
            }
            // One hidden by the filters may be left: what the window would show decides.
            let mut listed = Vec::new();
            if options.skip_single {
                let root = host.project_root(&w)?;
                let roots = ops::project::project_roots(&host, &w)?;
                let class = |l: &ide_core::Location| {
                    found.classified.iter().find(|c| c.location == *l).and_then(|c| c.access.clone())
                };
                let places = found.locations.iter().map(|l| (l.path.to_path_buf(), l.range, class(l))).collect();
                listed = crate::navigate::search::references_in(&host, &root, Some(&roots), places);
            }
            Ok((found, listed))
        });
        let title = format!("References to {word}");
        let list = move |found: &ide_lsp::types::References| lsp::UsageList {
            title: title.clone(),
            places: found.locations.iter().map(|l| (l.path.to_path_buf(), l.range)).collect(),
            origin: origin.clone(),
            access: found
                .locations
                .iter()
                .map(|l| found.classified.iter().find(|c| c.location == *l).and_then(|c| c.access.clone()))
                .collect(),
            cut_short: hints::cut_short(found),
        };
        cx.spawn_in(window, async move |this, cx| {
            let mut shown = None;
            let mut last = None;
            while let Some((request, mut found)) = rx.next().await {
                while let Ok((_, newer)) = rx.try_recv() {
                    found = newer;
                }
                if !found.locations.is_empty() {
                    let first = shown.replace(request).is_none();
                    let found = list(&found);
                    last = Some(found.clone());
                    intel.update(cx, |i, cx| i.some_references(request, first, found, cx));
                }
            }
            let result = task.await;
            if let Some(request) = shown {
                let all = match &result {
                    Ok((found, _)) => Some(list(found)),
                    Err(e) if hints::failure(e.as_ref()).kind == ide_core::error::ErrorKind::Cancelled => None,
                    Err(_) => last.map(|found| lsp::UsageList { cut_short: true, ..found }),
                };
                intel.update(cx, |_, cx| cx.emit(IntelEvent::ReferencesDone(request, all)));
            }
            this.update_in(cx, |this, window, cx| match result {
                Ok((found, _)) if found.locations.is_empty() => {
                    let text = match word.is_empty() {
                        true => "No symbol at the caret".to_owned(),
                        false => format!("No references to {word}"),
                    };
                    this.say(Level::Info, text, cx);
                }
                Ok((found, listed)) if shown.is_none() => {
                    let all = list(&found);
                    if all.cut_short {
                        let request = ide_core::RequestId::next();
                        return intel.update(cx, |i, cx| {
                            i.some_references(request, true, all.clone(), cx);
                            cx.emit(IntelEvent::ReferencesDone(request, Some(all)));
                        });
                    }
                    if options.skip_single
                        && let Some(ws) = crate::shell::workspace::Workspace::of_window(window, cx)
                        && let Some((path, at)) = ws.read(cx).search_panel().read(cx).single(&listed)
                    {
                        return intel.update(cx, |i, cx| i.open(path, Some(at), cx));
                    }
                    let lsp::UsageList { title, places, origin, access, .. } = all;
                    intel.update(cx, |i, cx| i.references_classified(title, places, Some(origin), access, cx));
                }
                Ok(_) => {}
                Err(e) => {
                    let error = hints::failure(e.as_ref());
                    // Cancel in the Search window, or a newer Find Usages.
                    if shown.is_none() || error.kind != ide_core::error::ErrorKind::Cancelled {
                        this.say(Level::Error, error.message, cx);
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    /// Download Sources / Choose Sources of a library class: asks the host for the sources and opens them in its place.
    pub(crate) fn retrieve_sources(&mut self, choose: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.library.as_ref().is_none_or(|l| l.busy.is_some()) {
            return;
        }
        let chosen = choose.then(|| {
            cx.prompt_for_paths(PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some("Choose Sources\u{2026}".into()),
            })
        });
        cx.spawn_in(window, async move |this, cx| {
            let sources = match chosen {
                Some(answer) => match answer.await {
                    Ok(Ok(Some(paths))) if !paths.is_empty() => Some(paths[0].clone()),
                    _ => return,
                },
                None => None,
            };
            this.update_in(cx, |this, _, cx| this.fetch_sources(sources, cx)).ok();
        })
        .detach();
    }

    fn fetch_sources(&mut self, sources: Option<PathBuf>, cx: &mut Context<Self>) {
        let request = ide_core::RequestId::next();
        if let Some(l) = self.library.as_mut() {
            (l.busy, l.message) = (Some(request), None);
        }
        let (uri, caret) = (
            self.path.to_string_lossy().into_owned(),
            lsp::pos_at(self.state.read(cx).text(), self.state.read(cx).cursor()),
        );
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            ops::lsp::lsp_library_sources(&host, &w, request, uri, caret, sources).await
        });
        cx.spawn(async move |this, cx| {
            let found = task.await;
            this.update(cx, |this, cx| {
                let cancelled = this.library.as_ref().is_some_and(|l| l.busy != Some(request));
                if let Some(l) = this.library.as_mut().filter(|l| l.busy == Some(request)) {
                    l.busy = None;
                }
                match found {
                    Ok(Some(place)) => cx.emit(DocEvent::OpenSources {
                        from: this.path.clone(),
                        to: place.path.to_path_buf(),
                        at: place.range.start,
                    }),
                    Ok(None) if !cancelled => {
                        if let Some(l) = this.library.as_mut() {
                            l.message = Some("Sources not found");
                        }
                    }
                    Err(e) if !cancelled => {
                        this.say(Level::Error, format!("Cannot load library sources: {}", e.message), cx);
                        if let Some(l) = this.library.as_mut() {
                            l.message = Some("Cannot load library sources");
                        }
                    }
                    _ => {}
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn cancel_sources(&mut self, cx: &mut Context<Self>) {
        if let Some(request) = self.library.as_mut().and_then(|l| l.busy.take()) {
            self.backend.host.cancel_request(request);
            cx.notify();
        }
    }

    /// Safe Delete: asks, looks for usages outside the declaration, deletes its lines or lists what still uses it.
    pub(super) fn safe_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cannot = |this: &Self, why: &str, cx: &mut Context<Self>| {
            this.say(Level::Info, format!("Cannot perform refactoring. {why}"), cx)
        };
        if self.read_only {
            return cannot(self, "The file is read-only", cx);
        }
        let caret = lsp::pos_at(self.state.read(cx).text(), self.state.read(cx).cursor());
        let outline = &self.decor.outline;
        let Some(found) = outline.deletable((caret.line, caret.col)) else {
            return cannot(self, "Caret should be positioned at the name of the element to be refactored", cx);
        };
        let n = outline.node(found);
        let (name, kind, start, end, at) = (n.name.clone(), n.kind, n.start, n.end, Pos::new(n.at.0, n.at.1));
        if outline.shares_row(found) {
            let text = crate::app::locale::messages(
                "Cannot perform refactoring. '{name}' shares its line with other code",
                &[("name", &name)],
            );
            return self.say(Level::Info, text, cx);
        }
        let (view, kind) = (cx.entity(), format!("{kind:?}").to_lowercase());
        let prompt = Prompt {
            title: "Safe Delete".into(),
            body: crate::app::locale::messages(
                "Delete {kind} '{name}'?",
                &[("kind", &crate::app::locale::text_in_context("safe delete", &kind)), ("name", &name)],
            ),
            input: None,
            choices: vec![
                Choice::new("OK", move |_, window, cx| {
                    view.update(cx, |this, cx| this.safe_delete_usages(name, start, end, at, window, cx))
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    fn safe_delete_usages(
        &mut self,
        name: String,
        start: u32,
        end: u32,
        at: Pos,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (path, offset) = (self.path.clone(), lsp::offset_of(self.state.read(cx).text(), at));
        let edits = self.edits;
        self.ask_at(
            Some(offset),
            |host, w, id, doc, pos| async move { hints::references(&host, &w, id, doc, pos, false).await },
            move |this, found, window, cx| {
                if this.edits != edits {
                    return this.say(
                        Level::Info,
                        "The file changed while the usages were searched. Try Safe Delete again".into(),
                        cx,
                    );
                }
                let outside: Vec<_> = found
                    .locations
                    .iter()
                    .filter(|l| !(l.path.0 == path && (start..=end).contains(&l.range.start.line)))
                    .map(|l| (l.path.to_path_buf(), l.range))
                    .collect();
                if outside.is_empty() {
                    if hints::cut_short(&found) {
                        let text = "The search for usages ended early, so nothing was deleted. Try Safe Delete again";
                        return this.say(Level::Error, text.into(), cx);
                    }
                    return this.delete_rows(start, end, window, cx);
                }
                let (view, intel) = (cx.entity(), this.intel.clone());
                let title = format!("Usages of {name}");
                let prompt = Prompt {
                    title: "Usages Detected".into(),
                    body: crate::app::locale::messages(
                        "'{name}' has {count} usage(s) outside its declaration.",
                        &[("name", &name), ("count", &outside.len().to_string())],
                    ),
                    input: None,
                    choices: vec![
                        Choice::new("View Usages", move |_, _, cx| {
                            intel.update(cx, |i, cx| i.references(title, outside, cx))
                        }),
                        Choice::new("Delete Anyway", move |_, window, cx| {
                            view.update(cx, |this, cx| {
                                if this.edits != edits {
                                    return this.say(Level::Info, "The file changed. Try Safe Delete again".into(), cx);
                                }
                                this.delete_rows(start, end, window, cx)
                            })
                        })
                        .danger(),
                        Choice::cancel(),
                    ],
                };
                this.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
            },
            window,
            cx,
        );
    }

    /// Removes rows `start..=end`, the doc comments and annotations above them and one blank line after them.
    fn delete_rows(&mut self, start: u32, end: u32, window: &mut Window, cx: &mut Context<Self>) {
        let range = {
            let text = self.state.read(cx).text();
            let last = text.lines_len().saturating_sub(1);
            let line = |r: usize| text.slice(text.line_start_offset(r)..text.line_end_offset(r)).to_string();
            let mut first = (start as usize).min(last);
            while first > 0 && {
                let above = line(first - 1);
                let above = above.trim_start();
                above.starts_with("///") || above.starts_with('@') || above.starts_with("#[")
            } {
                first -= 1;
            }
            let mut after = (end as usize + 1).min(last + 1);
            if after <= last && line(after).trim().is_empty() {
                after += 1;
            }
            if after > last && first > 0 && line(first - 1).trim().is_empty() {
                first -= 1;
            }
            let to = if after > last { text.len() } else { text.line_start_offset(after) };
            text.line_start_offset(first)..to
        };
        let at = range.start;
        self.state.update(cx, |s, cx| s.edit_atomic(&[(range, String::new())], &[(at..at, false)], window, cx));
    }

    /// The usages of the symbol at the caret in a chooser that opens the one picked (the web's usages popup).
    pub(super) fn show_usages_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let intel = self.intel.clone();
        let word = self.word(cx);
        let text_occurrences = crate::navigate::usagesettings::options(&self.backend).text_occurrences;
        let (asked, text) = (self.path.clone(), word.clone());
        let python = self.language == "python";
        self.ask(
            move |host, w, id, doc, pos| async move {
                let mut found = match python {
                    true => crate::lang::py::python::references(&host, &w, id, doc, pos, true, |_| {}).await?,
                    false => hints::references(&host, &w, id, doc, pos, true).await?,
                };
                if text_occurrences && !text.is_empty() {
                    found = crate::navigate::usagesettings::with_text(&host, &w, id, &asked, &text, found).await?;
                }
                Ok((hints::usage_items(&host, &found.locations), hints::cut_short(&found)))
            },
            move |this, (items, cut_short), _, cx| match items.len() {
                0 => this.say(Level::Info, format!("No usages of {word}"), cx),
                n => {
                    let note = if cut_short { ", incomplete" } else { "" };
                    let title = format!("Usages of {word} ({n}{note})");
                    let places = items
                        .iter()
                        .map(|i| {
                            (i.path.clone(), ide_core::Range::new(i.pos.unwrap_or_default(), i.pos.unwrap_or_default()))
                        })
                        .collect();
                    let find = crate::navigate::quick::Item {
                        label: "Open in Find window".into(),
                        detail: format!("{n} usages"),
                        path: items[0].path.clone(),
                        pos: items[0].pos,
                        find: Some((format!("Usages of {word}{note}"), places)),
                        run: None,
                        pinned: false,
                    };
                    intel.update(cx, |i, cx| i.pick_items(&title, std::iter::once(find).chain(items).collect(), cx));
                }
            },
            window,
            cx,
        );
    }

    /// The declaration the method at the caret overrides: the same-named method of the nearest supertype that has one.
    pub(super) fn super_method(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chain = self.decor.outline.chain(self.cursor(cx).line);
        let [.., owner, method] = chain.as_slice() else { return self.say(Level::Info, "No super method".into(), cx) };
        let at = self.decor.outline.node(*owner).at;
        let (owner_at, name) = (Pos::new(at.0, at.1), self.decor.outline.node(*method).name.clone());
        let intel = self.intel.clone();
        self.ask(
            move |host, w, _, doc, _| async move { hints::super_methods(&host, &w, doc, owner_at, &name).await },
            move |this, found, _, cx| match found.as_slice() {
                [] => this.say(Level::Info, "No super method".into(), cx),
                [(_, path, pos)] => intel.update(cx, |i, cx| i.open(path.clone(), Some(*pos), cx)),
                _ => intel.update(cx, |i, cx| i.pick("Super methods", found.clone(), cx)),
            },
            window,
            cx,
        );
    }

    /// Navigate › Related Symbol: a C-family file's headers or sources; in a Kotlin file the migrations of a jOOQ
    /// name (`jooq.rs`), else the other side of a Koin definition or request (`koin.rs`); else the files Rails relates
    /// to this one (`rails.rs`). A list when there are several.
    pub fn goto_related(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.related_task = None;
        if crate::lang::native::headersource::applies(&self.path) {
            return self.related_symbol(window, cx);
        }
        // A gRPC method in Kotlin, or the call it serves.
        let served = self.decor.marks.rpc_at(self.state.read(cx).cursor_position().line);
        if !served.is_empty() {
            return crate::lang::jvm::kotlin::koin::go_to(self, served, cx);
        }
        if matches!(self.language.as_str(), "go" | "proto") {
            return self.go_related(window, cx);
        }
        if self.language == "kotlin" {
            return crate::lang::jvm::jooq::related(self, window, cx);
        }
        if self.language == "rust" {
            return self.route_related(window, cx);
        }
        let state = self.state.read(cx);
        let (text, offset) = (state.text().clone(), state.cursor());
        let (path, edits) = (self.path.clone(), self.edits);
        let lookup = cx.background_executor().spawn(async move {
            let found = crate::lang::ruby::rails::targets(&path, &text.to_string(), offset);
            let root = path.ancestors().find(|d| d.join("app").is_dir()).map(Path::to_path_buf);
            (path, found, root)
        });
        self.related_task = Some(cx.spawn_in(window, async move |this, cx| {
            let (path, found, root) = lookup.await;
            this.update_in(cx, |this, window, cx| {
                let state = this.state.read(cx);
                if this.path == path
                    && this.edits == edits
                    && state.cursor() == offset
                    && state.focus_handle(cx).contains_focused(window, cx)
                {
                    this.show_related(found, root, cx);
                }
            })
            .ok();
        }));
    }

    fn show_related(
        &mut self,
        found: Vec<crate::lang::ruby::rails::Target>,
        root: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let pos = |t: &crate::lang::ruby::rails::Target| t.line.map(|line| Pos { line, col: 0 });
        match found.as_slice() {
            [] => self.say(Level::Info, "No related symbols found".into(), cx),
            [one] => self.intel.update(cx, |i, cx| i.open(one.path.clone(), pos(one), cx)),
            _ => {
                let items = found
                    .iter()
                    .map(|t| {
                        let shown = root.as_ref().and_then(|r| t.path.strip_prefix(r).ok()).unwrap_or(&t.path);
                        crate::navigate::quick::Item {
                            label: t.label.clone().unwrap_or_else(|| shown.display().to_string()),
                            detail: t.group.label().to_owned(),
                            path: t.path.clone(),
                            pos: pos(t),
                            find: None,
                            run: None,
                            pinned: false,
                        }
                    })
                    .collect();
                self.intel.update(cx, |i, cx| i.pick_items("Related Symbol", items, cx));
            }
        }
    }

    /// Navigate › Switch Header/Source: clangd's counterpart of a C-family file, else a file of the same name.
    pub(super) fn switch_header_source(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.path.clone();
        if !crate::lang::native::headersource::applies(&path) {
            return self.say(Level::Error, crate::lang::native::headersource::NOT_FOUND.into(), cx);
        }
        let intel = self.intel.clone();
        self.ask(
            move |host, w, request, doc, _| crate::lang::native::headersource::switch(host, w, request, doc, path),
            move |this, found, _, cx| match found {
                Some(path) => intel.update(cx, |i, cx| i.open(path, None, cx)),
                None => this.say(Level::Error, crate::lang::native::headersource::NOT_FOUND.into(), cx),
            },
            window,
            cx,
        );
    }

    /// Navigate › Related Symbol: for a C-family file, its headers or sources, nearest first.
    fn related_symbol(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.path.clone();
        let group = crate::lang::native::headersource::counterpart_names(&path).map_or("", |(_, group)| group);
        let intel = self.intel.clone();
        self.ask(
            move |host, w, _, _, _| async move {
                Ok(crate::lang::native::headersource::counterparts(&host, &w, &path).await)
            },
            move |this, found, _, cx| match found.as_slice() {
                [] => this.say(Level::Info, "No related symbols".into(), cx),
                [one] => intel.update(cx, |i, cx| i.open(one.clone(), None, cx)),
                _ => {
                    let items = found
                        .iter()
                        .map(|p| (format!("{group}: {}", p.display()), p.clone(), Pos::new(0, 0)))
                        .collect();
                    intel.update(cx, |i, cx| i.pick("Related Symbol", items, cx))
                }
            },
            window,
            cx,
        );
    }

    /// The function that answers the Axum route at the caret, or the routes of the function.
    fn route_related(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (path, text, intel) = (self.path.clone(), self.text(cx), self.intel.clone());
        self.ask(
            move |host, w, _, _, pos| async move {
                ide_host::ops::routes::routes_related(&host, &w, path.into(), text, pos).await
            },
            move |this, found, _, cx| match found.as_slice() {
                [] => this.say(Level::Info, "No related symbols found".into(), cx),
                [one] => intel.update(cx, |i, cx| i.open(one.path.to_path_buf(), Some(one.range.start), cx)),
                _ => intel.update(cx, |i, cx| i.pick("Related Symbol", hints::goto_items(&found), cx)),
            },
            window,
            cx,
        );
    }

    /// The Go method of an `rpc`, the mock of an interface, and back.
    fn go_related(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (path, text, intel) = (self.path.clone(), self.text(cx), self.intel.clone());
        self.ask(
            move |host, w, _, _, pos| async move {
                ide_host::ops::go_related::go_related(&host, &w, path.into(), text, pos.line).await
            },
            move |this, found, _, cx| match found.as_slice() {
                [] => this.say(Level::Info, "No related symbols found".into(), cx),
                [one] => intel.update(cx, |i, cx| i.open(one.path.to_path_buf(), Some(one.range.start), cx)),
                _ => intel.update(cx, |i, cx| i.pick("Related Symbol", hints::goto_items(&found), cx)),
            },
            window,
            cx,
        );
    }

    pub(super) fn goto_kind(
        &mut self,
        kind: ide_lsp::types::GotoKind,
        title: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // buf's server has no implementations.
        if self.language == "proto" && kind == ide_lsp::types::GotoKind::Implementation {
            return self.go_related(window, cx);
        }
        let intel = self.intel.clone();
        self.ask(
            move |host, w, _, doc, pos| async move { ide_host::ops::lsp::lsp_goto(&host, &w, doc, pos, kind).await },
            move |this, found, _, cx| match found.as_slice() {
                [] => this.say(Level::Info, format!("No {} found", title.to_lowercase()), cx),
                [one] => intel.update(cx, |i, cx| i.open(one.path.to_path_buf(), Some(one.range.start), cx)),
                _ => intel.update(cx, |i, cx| i.pick(title, hints::goto_items(&found), cx)),
            },
            window,
            cx,
        );
    }

    /// Whether a TypeScript server (vtsls) serves this file: the TypeScript commands apply.
    pub fn is_typescript(&self) -> bool {
        matches!(self.language.as_str(), "typescript" | "typescriptreact" | "javascript" | "javascriptreact")
    }

    /// Go to Source Definition: the JavaScript implementation of a symbol instead of its `.d.ts`.
    pub(super) fn source_definition(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_typescript() {
            return;
        }
        let intel = self.intel.clone();
        self.ask(
            move |host, w, request, doc, pos| async move {
                ide_host::ops::lsp::lsp_source_definition(&host, &w, request, doc, pos).await
            },
            move |this, found, _, cx| match found.as_slice() {
                [] => this.say(Level::Info, "No source definition found".into(), cx),
                [one] => intel.update(cx, |i, cx| i.open(one.path.to_path_buf(), Some(one.range.start), cx)),
                _ => intel.update(cx, |i, cx| i.pick("Source definitions", hints::goto_items(&found), cx)),
            },
            window,
            cx,
        );
    }

    /// The `tsconfig.json` of this file or the TS Server log: vtsls shows it with `window/showDocument`.
    pub fn open_typescript_file(
        &mut self,
        what: ide_lsp::types::TypeScriptFile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_typescript() {
            return;
        }
        if what == ide_lsp::types::TypeScriptFile::ServerLog {
            let settings = self.backend.effective();
            // Leave explicit vtsls options to the server. With the default settings no log exists.
            let custom = settings.language_servers.get("vtsls").is_some_and(|server| {
                server.env.contains_key("TSS_LOG")
                    || [server.settings.as_ref(), server.initialization_options.as_ref()]
                        .into_iter()
                        .flatten()
                        .any(|value| value.pointer("/typescript/tsserver/log").is_some())
            });
            if !custom && settings.languages.typescript.tsserver_log == ide_core::settings::TsServerLog::Off {
                let backend = self.backend.clone();
                let prompt = Prompt {
                    title: "TypeScript Server Log".into(),
                    body: "Logging is off. Choose a tsserver log level in TypeScript settings to start a new log. Applying the change restarts the server.".into(),
                    input: None,
                    choices: vec![
                        Choice::new("Open Settings", move |_, window, cx| {
                            crate::config::settings::open(backend, Some("languages.typescript"), window, cx);
                        }).primary(),
                        Choice::cancel(),
                    ],
                };
                return self.ask_prompt(prompt, window, cx);
            }
        }
        self.ask(
            move |host, w, _, doc, _| async move {
                ide_host::ops::lsp::lsp_open_typescript_file(&host, &w, doc, what).await
            },
            |_, (), _, _| {},
            window,
            cx,
        );
    }

    /// Restarts the TypeScript servers (vtsls, typescript-language-server) that serve this file.
    pub fn restart_typescript(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_typescript() {
            return;
        }
        self.ask(
            |host, w, _, doc, _| async move {
                let serving = ide_host::ops::lsp::lsp_document_servers(&host, &w, doc)?;
                let servers = ide_host::ops::lsp::lsp_servers(&host, &w)?;
                let typescript: Vec<_> = servers
                    .into_iter()
                    .filter(|s| serving.contains(&s.id) && TYPESCRIPT_SERVERS.contains(&s.name.as_str()))
                    .map(|s| s.id)
                    .collect();
                for id in &typescript {
                    ide_host::ops::lsp::lsp_restart(&host, &w, *id).await?;
                }
                Ok(typescript.len())
            },
            |this, restarted, _, cx| {
                if restarted == 0 {
                    this.say(Level::Info, "No TypeScript server serves this file".into(), cx);
                }
            },
            window,
            cx,
        );
    }
}
