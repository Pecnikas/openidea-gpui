//! Drawing a document: the editor with its banners, popups and overlays.

use super::*;

impl Render for DocView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !std::mem::replace(&mut self.seen, true) {
            let doc = self.doc;
            self.backend.call(cx, move |host, w| async move { ops::doc::doc_shown(&host, &w, doc).await }).detach();
        }
        let (delimited_bar, delimited_grid) = self.delimited_views(window, cx);
        let show_text = delimited_grid.is_none();
        self.list_open = self.state.read(cx).completion_menu_state().open;
        if self.decor.run_menu.is_some() && !self.focused(window, cx) {
            self.decor.run_menu = None;
        }
        let theme = cx.theme();
        let gone = self.gone.then(|| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .bg(theme.warning.opacity(0.2))
                .debug_selector(|| "recovered-gone".to_owned())
                .child(div().flex_1().min_w_0().truncate().child(format!(
                    "{} no longer exists on disk. This is its unsaved text, recovered.",
                    self.path.display()
                )))
                .child(
                    Button::new("gone-save")
                        .small()
                        .label("Save")
                        .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                )
                .child(
                    Button::new("gone-save-as")
                        .small()
                        .label("Save As\u{2026}")
                        .on_click(cx.listener(|this, _, window, cx| this.save_as(window, cx))),
                )
        });
        let bar = self.conflict.filter(|_| !self.gone).map(|deleted| {
            let text = if deleted { "This file was deleted on disk." } else { "This file changed on disk." };
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .bg(theme.warning.opacity(0.2))
                .child(div().flex_1().child(text))
                .child(
                    Button::new("reload")
                        .small()
                        .label("Load from disk")
                        .on_click(cx.listener(|this, _, _, cx| this.reload_from_disk(cx))),
                )
                .child(
                    Button::new("keep")
                        .small()
                        .label("Keep my version")
                        .on_click(cx.listener(|this, _, _, cx| this.keep_mine(cx))),
                )
        });
        let preview = self.in_preview;
        let tidy = self.tidy_due.then(|| {
            div()
                .id("go-tidy-banner")
                .debug_selector(|| "go-tidy-banner".to_owned())
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .bg(theme.muted)
                .text_color(theme.muted_foreground)
                .child(div().flex_1().truncate().child("go.mod changed: the module requirements may need go mod tidy."))
                .child(Button::new("go-tidy").small().label("Go Mod Tidy").on_click(cx.listener(|_, _, window, cx| {
                    window.dispatch_action(Box::new(crate::lang::go::golang::GoModTidy), cx)
                })))
                .child(Button::new("go-tidy-dismiss").small().label("Dismiss").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.tidy_due = false;
                        cx.notify();
                    },
                )))
        });
        let library = self.library.clone();
        let note = self.note.map(|text| {
            let name = if text.contains("too large") { "info" } else { "lock" };
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .bg(theme.muted)
                .text_color(theme.muted_foreground)
                .child(icons::icon(name, px(16.), cx))
                .child(text)
                .children(library.as_ref().map(|l| {
                    let shown = l.busy.is_some().then_some("Loading library sources\u{2026}").or(l.message);
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .min_w_0()
                        .children(shown.map(|m| div().child(m)))
                        .children(l.description.clone().map(|d| {
                            div()
                                .id("library-detail")
                                .debug_selector(|| "library-detail".to_owned())
                                .truncate()
                                .child(d)
                        }))
                        .children(l.links().into_iter().map(|label| {
                            let id = match label {
                                "Cancel" => "library-cancel",
                                "Download Sources" => "library-download",
                                _ => "library-choose",
                            };
                            div().debug_selector(move || id.to_owned()).child(
                                Button::new(id).small().label(label).on_click(cx.listener(
                                    move |this, _, window, cx| match id {
                                        "library-cancel" => this.cancel_sources(cx),
                                        _ => this.retrieve_sources(id == "library-choose", window, cx),
                                    },
                                )),
                            )
                        }))
                }))
        });
        if let Some(provider) = self.provider.clone() {
            let state = self.state.clone();
            self.hints.tick(&provider, &state, cx);
            self.hints.scrolled(&provider, &state, window, cx);
            if let Some(check) = self.manifest.as_mut() {
                check.tick(&self.path, &provider, &state, cx);
            }
        }
        if self.state.read(cx).focus_handle(cx).contains_focused(window, cx) {
            crate::edit::paint::rainbow::set_look(self.decor.look, cx);
            let [wrap, whitespace] = crate::shell::viewopts::shown(&self.state, cx);
            crate::shell::viewopts::sync_menu([wrap, whitespace, self.blame.read(cx).inline(), self.lens.on], cx);
        }
        let signature = self.hints.signature_popup(self.state.read(cx), cx);
        let at = (self.state.read(cx).text().len(), self.state.read(cx).cursor());
        self.quick.tick(at);
        if self.quick.stale(at) {
            self.quick.follow_caret(at, &cx.weak_entity(), cx);
        }
        crate::code::importhint::tick(self, window, cx);
        let import_hint = crate::code::importhint::render(self, window, cx);
        let quick_doc = self.quick.view(&self.state.clone(), cx);
        let macro_popup = crate::lang::rust::macroexp::view(self, cx);
        let token_panel = crate::edit::paint::tokeninfo::view(self, cx);
        // A dialog that is open, such as Settings during the start, keeps the keyboard; the file gets it afterwards.
        if self.focus_pending && !gpui_kit::component::WindowExt::has_active_dialog(window, cx) {
            self.focus_pending = false;
            let grid = self.grid_focus().filter(|_| !show_text);
            let handle = grid.unwrap_or_else(|| self.state.read(cx).focus_handle(cx));
            if !self.overlay.update(cx, |o, _| o.keep_focus_for(handle.clone())) {
                handle.focus(window, cx);
            }
        }
        if self.fold_open && !self.state.read(cx).fold_candidates().is_empty() {
            self.fold_open = false;
            if self.backend.read_effective(|s| s.editor.folding.imports) {
                self.state.update(cx, crate::edit::actions::fold_imports);
            }
        }
        if self.fold_bodies && !self.fold_open && !self.decor.outline.is_empty() {
            self.fold_bodies = false;
            if self.edits == 0 && self.backend.read_effective(|s| s.editor.folding.method_bodies) {
                let methods = self.decor.outline.methods();
                self.state.update(cx, |s, cx| crate::edit::actions::fold_bodies(s, &methods, cx));
            }
        }
        if self.pending_top.is_some() && self.state.read(cx).visible_row_range().is_some() {
            let top = self.pending_top.take().unwrap_or(0);
            self.state.update(cx, |s, cx| {
                let row = s.display_map().buffer_line_to_display_row(top);
                s.set_scroll_y_f64(-(row as f64) * f64::from(crate::shell::viewopts::code_line_height()), cx)
            });
        }
        if std::mem::take(&mut self.reveal_pending) {
            // After this frame is laid out.
            let state = self.state.downgrade();
            cx.defer(move |cx| {
                state.update(cx, reveal_caret).ok();
            });
        }
        crate::code::refactor::rename::tick(self, window, cx);
        decor::tick(self, cx);
        crate::edit::paint::rainbow::tick(self, cx);
        crate::plugins::editor::decorations::tick(self, cx);
        crate::edit::vim::tick(self, window, cx);
        lens::tick(self, cx);
        crate::ai::agent::changes::review::hunks::tick(self, window, cx);
        crate::ai::agent::prompt::sendto::tick(self, window, cx);
        let send = crate::ai::agent::prompt::sendto::room(self, cx);
        self.blame.update(cx, |b, _| b.room = send);
        crate::edit::find::tick(self, cx);
        let find_bar = crate::edit::find::bar(self, cx);
        let crumbs = deco_ui::breadcrumbs(self, cx);
        let rename_hint = crate::code::refactor::rename::hint(self, cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .key_context(self.key_context())
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Back),
                cx.listener(|_, _, window, cx| window.dispatch_action(crate::code::lsp::NavBack.boxed_clone(), cx)),
            )
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Forward),
                cx.listener(|_, _, window, cx| window.dispatch_action(crate::code::lsp::NavForward.boxed_clone(), cx)),
            )
            .on_action(cx.listener(|this, _: &crate::vcs::blame::ToggleAnnotate, _, cx| {
                this.blame.update(cx, |b, cx| b.toggle_annotate(cx))
            }))
            .on_action(cx.listener(|this, _: &crate::edit::actions::ShowContextMenu, _, cx| this.menu_at_caret(cx)))
            .on_action(cx.listener(|this, _: &FindReferences, window, cx| this.find_references(window, cx)))
            .on_action(cx.listener(|this, _: &ShowUsages, window, cx| this.show_usages_popup(window, cx)))
            .on_action(cx.listener(|this, _: &crate::navigate::usagesettings::FindUsagesSettings, window, cx| {
                this.usages_settings(window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::edit::fileusages::FindUsagesInFile, _, cx| {
                crate::edit::fileusages::find(this, cx);
            }))
            .on_action(cx.listener(|this, _: &NextProblem, window, cx| decor::goto_problem(this, true, window, cx)))
            .on_action(cx.listener(|this, _: &PrevProblem, window, cx| decor::goto_problem(this, false, window, cx)))
            .on_action(cx.listener(|this, _: &GotoSuperMethod, window, cx| this.super_method(window, cx)))
            .on_action(cx.listener(|this, _: &GotoRelated, window, cx| this.goto_related(window, cx)))
            .on_action(
                cx.listener(|this, _: &crate::code::lsp::SwitchHeaderSource, w, cx| this.switch_header_source(w, cx)),
            )
            .on_action(
                cx.listener(|this, _: &RenameSymbol, window, cx| {
                    crate::code::refactor::rename::start(this, window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &FormatDocument, window, cx| this.format_document(window, cx)))
            .on_action(cx.listener(|this, _: &crate::code::reformat::ReformatFile, w, cx| this.reformat_file(w, cx)))
            .on_action(cx.listener(|this, _: &crate::edit::actions::ReformatChangedText, window, cx| {
                this.format_scope(None, true, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::shell::menus::RunContext, w, cx| this.run_context(false, w, cx)))
            .on_action(cx.listener(|this, _: &crate::shell::menus::DebugContext, w, cx| this.run_context(true, w, cx)))
            .on_action(cx.listener(|this, _: &crate::edit::snippets::templates::InsertLiveTemplate, w, cx| {
                this.insert_live_template(w, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::edit::snippets::templates::SurroundWith, w, cx| {
                this.surround_with(false, w, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::edit::snippets::templates::SurroundWithLiveTemplate, w, cx| {
                this.surround_with(true, w, cx)
            }))
            .on_action(cx.listener(|this, _: &ExpandMacroRecursively, window, cx| {
                crate::lang::rust::macroexp::expand(this, window, cx)
            }))
            .on_action(cx.listener(
                |this, _: &crate::lang::jvm::kotlin::kmpactuals::GenerateMissingActuals, window, cx| {
                    crate::lang::jvm::kotlin::kmpactuals::run(this, window, cx)
                },
            ))
            .on_action(cx.listener(|this, _: &GotoImplementation, window, cx| {
                this.goto_kind(ide_lsp::types::GotoKind::Implementation, "Implementations", window, cx)
            }))
            .on_action(cx.listener(|this, _: &GotoTypeDeclaration, window, cx| {
                this.goto_kind(ide_lsp::types::GotoKind::TypeDefinition, "Type declarations", window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::code::lsp::GotoSourceDefinition, window, cx| {
                this.source_definition(window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::code::lsp::GotoProjectConfig, window, cx| {
                this.open_typescript_file(ide_lsp::types::TypeScriptFile::ProjectConfig, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::code::lsp::OpenTsServerLog, window, cx| {
                this.open_typescript_file(ide_lsp::types::TypeScriptFile::ServerLog, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::code::lsp::RestartTypeScriptService, window, cx| {
                this.restart_typescript(window, cx)
            }))
            .on_action(cx.listener(|this, _: &ApplyQuickFix, w, cx| this.apply_quick_fix(w, cx)))
            .on_action(cx.listener(|this, _: &GenerateCode, w, cx| this.actions_only(Only::Generate, w, cx)))
            .on_action(cx.listener(|this, _: &crate::code::refactor::memberchooser::OverrideMethods, w, cx| {
                if this.language == "java" {
                    this.start_generate(ide_lsp::jdtls::JavaGenerate::Override, w, cx)
                } else {
                    this.actions_only(Only::Generate, w, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &crate::code::refactor::memberchooser::ImplementMethods, w, cx| {
                if this.language == "java" {
                    this.start_generate(ide_lsp::jdtls::JavaGenerate::Implement, w, cx)
                } else {
                    this.actions_only(Only::Generate, w, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &RefactorThis, w, cx| this.actions_only(Only::Refactor, w, cx)))
            .on_action(cx.listener(|this, _: &RefactorMove, w, cx| {
                if this.language == "python" {
                    this.start_python_move(w, cx)
                } else if this.language == "http" {
                    this.start_request_move(w, cx)
                } else {
                    this.actions_only(Only::Move, w, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &RefactorVariable, w, cx| this.actions_only(Only::Variable, w, cx)))
            .on_action(cx.listener(|this, _: &RefactorConstant, w, cx| this.actions_only(Only::Constant, w, cx)))
            .on_action(cx.listener(|this, _: &RefactorMethod, w, cx| this.actions_only(Only::Method, w, cx)))
            .on_action(cx.listener(|this, _: &RefactorInline, w, cx| this.actions_only(Only::Inline, w, cx)))
            .on_action(cx.listener(|this, _: &RefactorParameter, w, cx| {
                if this.language == "kotlin" {
                    this.start_introduce(false, w, cx)
                } else {
                    this.actions_only(Only::Parameter, w, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &RefactorField, w, cx| {
                if this.language == "kotlin" {
                    this.start_introduce(true, w, cx)
                } else {
                    this.actions_only(Only::Field, w, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &RefactorSignature, w, cx| {
                if matches!(this.language.as_str(), "java" | "kotlin" | "python" | "go") {
                    this.start_signature(w, cx)
                } else {
                    this.actions_only(Only::Signature, w, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &RefactorInterface, w, cx| {
                if matches!(this.language.as_str(), "java" | "kotlin") {
                    this.start_interface(w, cx)
                } else {
                    this.actions_only(Only::Interface, w, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &RefactorSuperclass, w, cx| {
                if this.language.as_str() == "kotlin" {
                    this.start_superclass(w, cx)
                } else {
                    this.say(Level::Info, "Extract Superclass works on Kotlin classes".into(), cx)
                }
            }))
            .on_action(cx.listener(|this, _: &RefactorTypeAlias, w, cx| this.actions_only(Only::TypeAlias, w, cx)))
            .on_action(cx.listener(|this, _: &RefactorSafeDelete, w, cx| this.safe_delete(w, cx)))
            .on_action(cx.listener(|this, _: &RefactorPullUp, w, cx| {
                this.start_hierarchy(ide_lsp::types::HierarchyRefactoring::PullUp, w, cx)
            }))
            .on_action(cx.listener(|this, _: &RefactorPushDown, w, cx| {
                this.start_hierarchy(ide_lsp::types::HierarchyRefactoring::PushDown, w, cx)
            }))
            .when(self.language == "java" && !self.read_only, |d| {
                d.on_action(cx.listener(|this, _: &ConvertJavaToKotlin, w, cx| this.convert_to_kotlin(w, cx)))
            })
            .when(self.language == "kotlin", |d| {
                d.on_action(cx.listener(|this, _: &crate::lang::web::tsclient::GenerateTypeScriptClient, w, cx| {
                    this.generate_ts_client(w, cx)
                }))
            })
            .when(self.language == "kotlin" && !self.read_only, |d| {
                d.on_action(cx.listener(
                    |this, _: &crate::lang::jvm::kotlin::kotlinfill::FillMissingArguments, w, cx| {
                        this.fill_arguments(false, w, cx)
                    },
                ))
                .on_action(cx.listener(
                    |this, _: &crate::lang::jvm::kotlin::kotlinfill::FillAllArguments, w, cx| {
                        this.fill_arguments(true, w, cx)
                    },
                ))
            })
            .on_action(cx.listener(|this, _: &crate::code::lsp::ChooseLookupItemReplace, w, cx| {
                // Without an open list the key goes on to its next binding.
                if !this.accept_on_tab(w, cx) {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &ParameterInfo, _, cx| {
                if let Some(provider) = this.provider.clone() {
                    let state = this.state.clone();
                    this.hints.show_signature(&provider, &state, cx);
                }
            }))
            .on_action(
                cx.listener(|this, _: &crate::code::lsp::PreviousMethodOverload, _, cx| {
                    this.switch_overload(false, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::code::lsp::NextMethodOverload, _, cx| this.switch_overload(true, cx)),
            )
            .on_action(cx.listener(|this, _: &crate::code::lsp::ShowMacroExpansion, window, cx| {
                if let Some(provider) = this.provider.clone() {
                    let (state, view) = (this.state.clone(), cx.entity());
                    this.quick.close();
                    window.defer(cx, move |_, cx| {
                        crate::code::quickdoc::QuickDoc::open_macro_expansion(view, &provider, &state, cx)
                    });
                }
            }))
            .on_action(cx.listener(|this, _: &crate::code::lsp::ExpressionTypeInfo, window, cx| {
                if let Some(provider) = this.provider.clone() {
                    let (state, view) = (this.state.clone(), cx.entity());
                    this.quick.close();
                    this.key_hover = true;
                    window.defer(cx, move |_, cx| {
                        crate::code::quickdoc::QuickDoc::open_type(view, &provider, &state, cx)
                    });
                }
            }))
            .on_action(cx.listener(|this, _: &crate::code::lsp::ExternalDocumentation, _, cx| {
                crate::lang::py::pydoc::open_external(this, cx);
            }))
            .on_action(cx.listener(|this, _: &QuickDocumentation, window, cx| {
                if this.quick.pin_open() {
                    cx.notify();
                } else if let Some(provider) = this.provider.clone() {
                    let (state, view) = (this.state.clone(), cx.entity());
                    this.key_hover = true;
                    window.defer(cx, move |_, cx| crate::code::quickdoc::QuickDoc::open(view, &provider, &state, cx));
                }
            }))
            .capture_action(cx.listener(|this, action: &gpui_kit::base::input::Enter, w, cx| {
                if !this.focused(w, cx) {
                    return;
                }
                if this.rename.is_some() {
                    this.rename_key(true, w, cx)
                } else if this.read_only {
                    if this.state.update(cx, |s, cx| s.route_overlay_action(Box::new(action.clone()), w, cx)) {
                        cx.stop_propagation();
                    }
                } else if !this.state.read(cx).code_action_menu_state().open
                    && (this.expand_emmet(crate::edit::typing::emmet::Key::Enter, w, cx)
                        || crate::edit::typing::smartkeys::enter(this, w, cx)
                        || crate::edit::typing::doccomment::enter(this, w, cx)
                        || crate::lang::go::goblocks::enter(this, w, cx)
                        || crate::edit::typing::blocktags::enter_key(this, w, cx)
                        || crate::lang::go::goindent::enter_key(this, w, cx))
                {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &ToggleCodeActions, w, cx| {
                if this.focused(w, cx) && crate::code::importhint::accept(this, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &gpui_kit::component::input::ShowCompletions, w, cx| {
                if this.focused(w, cx) && this.complete_again(w, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, action: &gpui_kit::base::input::Escape, w, cx| {
                if !this.focused(w, cx) {
                    return;
                }
                if this.read_only {
                    let handled = this.state.update(cx, |s, cx| {
                        if s.route_overlay_action(Box::new(action.clone()), w, cx) {
                            return true;
                        }
                        s.dismiss_completion_overlay(cx);
                        s.dismiss_code_action_overlay(cx);
                        if s.selections().len() > 1 {
                            let range = s.selected_range();
                            s.set_selected_range(range, cx);
                            return true;
                        }
                        false
                    });
                    if handled {
                        cx.stop_propagation();
                    }
                    return;
                }
                this.rename_key(false, w, cx)
            }))
            .capture_action(cx.listener(|this, _: &gpui_kit::base::input::SelectAll, w, cx| {
                if this.focused(w, cx) && crate::code::refactor::rename::select_name(this, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &gpui_kit::base::input::Undo, w, cx| {
                if !this.focused(w, cx) {
                    return;
                }
                this.snippet = None;
                this.rename_key(false, w, cx);
                this.history_key(false, cx)
            }))
            .capture_action(cx.listener(|this, _: &gpui_kit::base::input::Redo, w, cx| {
                if !this.focused(w, cx) {
                    return;
                }
                this.snippet = None;
                this.history_key(true, cx)
            }))
            .capture_action(cx.listener(|this, _: &IndentInline, w, cx| {
                if !this.focused(w, cx) {
                    return;
                }
                // Tab takes the suggestion on screen before anything else it would do.
                let suggested = this.state.read(cx).inline_completion_text().is_some();
                if std::mem::take(&mut this.plain_tab) || suggested {
                    this.rename_key(true, w, cx);
                } else if this.snippet_step(true, cx)
                    || this.expand_template(w, cx)
                    || this.expand_emmet(crate::edit::typing::emmet::Key::Tab, w, cx)
                    || crate::edit::typing::smartkeys::table_tab(this, true, cx)
                {
                    cx.stop_propagation();
                } else {
                    this.rename_key(true, w, cx);
                }
            }))
            .capture_action(cx.listener(|this, _: &OutdentInline, w, cx| {
                if !this.focused(w, cx) {
                    return;
                }
                if this.snippet_step(false, cx) || crate::edit::typing::smartkeys::table_tab(this, false, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    if !this.list_open {
                        this.snippet = None;
                    }
                    let menu = this.decor.run_menu.take().is_some();
                    if menu {
                        cx.stop_propagation();
                        cx.notify();
                    }
                    let closed = this.close_hints();
                    let editing = this.state.read(cx).focus_handle(cx).is_focused(window);
                    if closed
                        || (editing
                            && !menu
                            && !this.list_open
                            && this.rename.is_none()
                            && this.close_token_inspector())
                    {
                        cx.notify();
                    }
                }
            }))
            .children(crate::ai::agent::changes::review::banner(self, cx))
            .children(note)
            .children(
                (self.path.file_name().is_some_and(|p| p == "pubspec.yaml")
                    && crate::lang::mobile::flutter::is_pubspec(&self.path, &self.text(cx)))
                .then(|| crate::lang::mobile::flutter::banner(cx)),
            )
            .children(
                self.requirements
                    .clone()
                    .filter(|_| !preview)
                    .and_then(|r| crate::lang::py::packages::requirements::banner(&r, &self.path, cx)),
            )
            .children(
                self.missing_interpreter(cx).filter(|_| !preview).map(|text| crate::lang::py::python::banner(text, cx)),
            )
            .children(
                self.load_changes
                    .clone()
                    .filter(|_| !preview)
                    .and_then(|c| crate::lang::jvm::build::loadchanges::banner(&c, &self.path, cx)),
            )
            .children(crate::plugins::editor::decorations::notices(&self.path.clone(), cx))
            .children(gone)
            .children(self.bundle.clone().filter(|_| !preview).and_then(|b| crate::lang::ruby::bundler::banner(&b, cx)))
            .children(crate::vcs::blame::banner(&self.blame.clone(), cx))
            .children(self.unlinked.clone().filter(|_| !preview).and_then(|u| crate::project::unlinked::banner(&u, cx)))
            .children(
                self.jooq_stale
                    .clone()
                    .filter(|_| !preview)
                    .and_then(|s| crate::lang::jvm::jooq::stale::banner(&s, cx)),
            )
            .children(bar)
            .children(tidy)
            .children(find_bar)
            .map(|d| crate::edit::recorder::observe(d, cx))
            .map(|d| crate::edit::actions::attach(d, cx))
            .children(delimited_bar)
            .children(delimited_grid)
            .when(show_text, |d| {
                d.child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_row()
                        .relative()
                        .child(crate::navigate::swipe::layer(&self.state))
                        .children(crate::vcs::blame::Blame::strip(&self.blame, cx))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .h_full()
                                .relative()
                                .font_features(self.features.clone())
                                .capture_any_mouse_down(cx.listener(Self::gutter_click))
                                .capture_any_mouse_up(cx.listener(Self::drop_breakpoint))
                                .on_mouse_up_out(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        if this.pressed_breakpoint.is_some() {
                                            this.cancel_breakpoint_drag(cx)
                                        }
                                    }),
                                )
                                .on_mouse_move(cx.listener(Self::drag_breakpoint))
                                .capture_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                                    if this.pressed_breakpoint.is_some() && event.keystroke.key == "escape" {
                                        cx.stop_propagation();
                                        this.cancel_breakpoint_drag(cx)
                                    }
                                }))
                                .id("doc-text")
                                .on_mouse_move(cx.listener(|this, event, _, cx| {
                                    crate::plugins::editor::markers::hovered(this, event, cx)
                                }))
                                .on_hover(cx.listener(|this, over: &bool, _, cx| {
                                    if !over && this.marker_tip.take().is_some() {
                                        cx.notify();
                                    }
                                }))
                                .child(
                                    Editor::new(&self.state)
                                        .readonly(self.read_only)
                                        .h(relative(1.))
                                        .bordered(false)
                                        .text_size(crate::shell::viewopts::code_size())
                                        .line_height(crate::shell::viewopts::code_line_height())
                                        .gutter_style(theme::gutter_style(theme::palette(cx))),
                                )
                                .child(lens::paint(self, cx))
                                .child(crate::ai::agent::changes::review::draw(self, cx))
                                .children(crate::ai::agent::prompt::sendto::draw(self, cx))
                                .children(self.plugin_labels(cx))
                                .child(self.hints.paint_bulb(&self.state, cx))
                                .children(signature)
                                .children(import_hint)
                                .children(quick_doc)
                                .children(macro_popup)
                                .children(token_panel)
                                .children(deco_ui::overlays(self, cx))
                                .children(crate::plugins::editor::markers::tip(self, cx))
                                .children(self.plugin_marks.more_menu(cx))
                                .children(crate::shell::ctxmenu::menu_view(self, window, cx))
                                .children(
                                    self.surround
                                        .as_ref()
                                        .map(|s| crate::edit::snippets::tplui::view(s, &cx.entity(), cx)),
                                )
                                .child(self.blame.clone()),
                        ),
                )
            })
            .children(rename_hint)
            .children(crumbs)
    }
}
