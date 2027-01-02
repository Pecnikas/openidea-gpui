//! The list of quick fixes and intentions, and Generate.

use super::*;
use crate::edit::editor::HostText;

/// How long the edit of an extraction that was answered without one may take to come.
const LATE_EDIT: Duration = Duration::from_millis(1500);

/// What the Generate and Refactor items of the text menu keep of the server's actions.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Only {
    Generate,
    Refactor,
    Move,
    Variable,
    Constant,
    Method,
    Inline,
    Signature,
    Interface,
    TypeAlias,
    Parameter,
    Field,
}

static GENERATE_TITLE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(
        r"(?i)^(generate|implement|override|declare missing methods\b|declare implicit (copy|move)\b|add (test for\b|methods to .+ implement\b|missing|derive|impl|getter|setter|constructor)|create (constructor|getter|setter)|define constructor\b|(add|remove) struct tags$)",
    )
    .expect("a valid pattern")
});

impl Only {
    /// Why the list is empty when no server says so.
    pub(crate) fn missing(self) -> String {
        crate::app::locale::text(match self {
            Only::Generate => "Nothing to generate here",
            Only::Refactor => "No refactoring applies here",
            _ => "The language server does not offer it here",
        })
        .to_string()
    }

    /// The kinds to ask for: the servers answer `refactor` itself with all refactorings; generate actions are found by title.
    pub(super) fn kinds(self) -> Vec<String> {
        if self == Only::Generate { Vec::new() } else { vec!["refactor".into()] }
    }

    pub(super) fn keeps(self, a: &ide_lsp::types::CodeAction) -> bool {
        let kind = a.kind.as_deref().unwrap_or("");
        let under = |k: &str| kind == k || kind.strip_prefix(k).is_some_and(|r| r.starts_with('.'));
        let generic = kind == "refactor" || under("refactor.rewrite");
        let title = a.title.to_lowercase();
        let named = |re: &str| regex::Regex::new(re).is_ok_and(|re| re.is_match(&title));
        match self {
            Only::Generate => {
                kind == "source.addTest"
                    || under("source.generate")
                    || under("refactor.rewrite.fillStruct")
                    || GENERATE_TITLE.is_match(&a.title)
            }
            Only::Refactor => under("refactor"),
            Only::Move => under("refactor.move") || (generic && title.starts_with("move")),
            Only::Signature => {
                under("refactor")
                    && (kind.contains("signature") || named(r"\bchange signature\b|\breorder (parameters|arguments)\b"))
            }
            Only::Interface => under("refactor") && named(r"^extract to interface$"),
            Only::Parameter => {
                under("refactor") && (kind.contains("parameter") || named(r"^(introduce|extract)( to)? parameter\b"))
            }
            Only::Field => {
                under("refactor")
                    && (kind.ends_with(".field") || named(r"^(introduce|extract)( to)? (field|property)\b"))
            }
            Only::TypeAlias => under("refactor") && named(r"^extract to (type alias|typedef)$"),
            // jdtls files Make Static under `refactor.inline` too, before Inline Method.
            Only::Inline => {
                (under("refactor.inline") && title != "make static") || (generic && title.starts_with("inline"))
            }
            Only::Variable | Only::Constant | Only::Method => {
                let extract = under("refactor.extract") || (generic && named(r"^(extract|introduce)\b"));
                let what = format!("{} {title}", kind.strip_prefix("refactor.extract").unwrap_or(""));
                let method = what.contains("function") || what.contains("method");
                let constant = !method && (what.contains("constant") || what.contains("static"));
                extract
                    && match self {
                        Only::Method => method,
                        Only::Constant => constant,
                        _ => {
                            !method
                                && !constant
                                && (what.contains("variable") || what.contains("local") || what.contains("let"))
                        }
                    }
            }
        }
    }
}

/// Quick fixes and refactorings for the caret, shown by the kit's action menu (alt-enter).
pub struct Fixes {
    pub(super) provider: Rc<Provider>,
    pub(super) slot: Slot,
    pub(super) cache: Rc<RefCell<Vec<ide_lsp::types::CodeAction>>>,
    /// The `Cargo.toml` version updates of the last list.
    pub(super) updates: Rc<RefCell<Vec<crate::lang::rust::packages::manifest::Outdated>>>,
    /// The Rust derives of the last list.
    pub(super) derives: Rc<RefCell<Vec<crate::lang::rust::derive::Derive>>>,
    /// The Rust struct the last Generate list was for.
    pub(super) rust: Rc<RefCell<Option<crate::lang::rust::rustgenerate::Plan>>>,
}

impl Fixes {
    /// Quick fixes first, preferred ones before the rest, disabled ones left out.
    pub fn order(mut actions: Vec<ide_lsp::types::CodeAction>) -> Vec<ide_lsp::types::CodeAction> {
        actions.retain(|a| a.disabled_reason.is_none());
        let rank = |a: &ide_lsp::types::CodeAction| {
            (!a.kind.as_deref().is_some_and(|k| k.starts_with("quickfix")), !a.is_preferred)
        };
        actions.sort_by_key(rank);
        actions
    }
}

/// The red bulb is for fixes that repair an error: the listed fix carries the problems it is judged by.
pub(super) fn repairs_error(action: &lsp_types::CodeAction) -> bool {
    let fix = action.kind.as_ref().is_some_and(|k| k.as_str() == "quickfix" || k.as_str().starts_with("quickfix."));
    let error = |d: &lsp_types::Diagnostic| d.severity == Some(lsp_types::DiagnosticSeverity::ERROR);
    fix && action.diagnostics.iter().flatten().any(error)
}

/// What [`repairs_error`] reads for a fix of problems with these severities; one that names none goes by whether
/// its line has an error.
pub(super) fn judged_by(
    severities: impl Iterator<Item = ide_core::Severity>,
    line_error: bool,
) -> Vec<lsp_types::Diagnostic> {
    use lsp_types::DiagnosticSeverity;
    let mut found: Vec<bool> = severities.map(|s| s == ide_core::Severity::Error).collect();
    if found.is_empty() {
        found.push(line_error);
    }
    let of = |error| if error { DiagnosticSeverity::ERROR } else { DiagnosticSeverity::WARNING };
    found.into_iter().map(|e| lsp_types::Diagnostic { severity: Some(of(e)), ..Default::default() }).collect()
}

pub(super) fn action_icon(action: &lsp_types::CodeAction, cx: &App) -> gpui::AnyElement {
    let fix = repairs_error(action);
    crate::ui::icons::icon(if fix { "bulb-fix" } else { "bulb" }, crate::ui::theme::metrics::ICON, cx)
}

impl CodeActionProvider for Fixes {
    fn id(&self) -> SharedString {
        "host".into()
    }

    fn code_actions(
        &self,
        state: Entity<EditorState>,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::CodeAction>>> {
        let text = state.read(cx).text().clone();
        let row = text.offset_to_point(range.start).row;
        let line = text.line_start_offset(row)..text.line_end_offset(row);
        let line_error = state.read(cx).diagnostics().is_some_and(|all| {
            all.range(line).any(|d| d.severity == gpui_kit::component::highlighter::DiagnosticSeverity::Error)
        });
        let only = self.provider.only.take();
        self.provider.limited.set(only);
        let updates = match only {
            None if !self.provider.outdated.borrow().items.is_empty() => {
                crate::lang::rust::packages::manifest::fixes_at(&self.provider, &text.to_string(), range.clone())
            }
            _ => Vec::new(),
        };
        // Generate lists every derive the item lacks, Alt+Enter only `Debug`.
        let derives = match only {
            Some(Only::Generate) | None if self.provider.rust.get() => {
                let mut found = crate::lang::rust::derive::derives_at(&text.to_string(), range.start);
                found.retain(|d| only.is_some() || d.name == "Debug");
                found
            }
            _ => Vec::new(),
        };
        // The IDE's own C / C++ rows come first: the generators of Generate, the fixes of its own problems.
        let cpp =
            self.provider.cpp.borrow_mut().rows(&text, range.clone(), only == Some(Only::Generate), only.is_none());
        let php = self.provider.view().upgrade().filter(|_| only == Some(Only::Generate)).and_then(|v| {
            let v = v.read(cx);
            let syntax = (v.language == "php").then(|| v.backend.host.syntax())?;
            Some(crate::lang::php::phpgenerate::entries(&syntax.php_class(&text.to_string(), range.start)?))
        });
        let php = php.unwrap_or_default();
        let source = text.to_string();
        let rust = (only == Some(Only::Generate) && self.provider.rust.get())
            .then(|| self.provider.backend().host.syntax().rust_struct(&source, range.clone()))
            .flatten();
        let range = rust.as_ref().map_or(range, |r| r.range.clone());
        let range = ide_core::Range::new(pos_at(&text, range.start), pos_at(&text, range.end));
        let kinds = only.map(Only::kinds).unwrap_or_default();
        // Java's Generate entries open the member chooser instead of jdtls' generate-everything actions.
        let native = only == Some(Only::Generate)
            && self.provider.view().upgrade().is_some_and(|v| v.read(cx).language == "java");
        let plan_cache = self.rust.clone();
        plan_cache.take();
        let planned = std::sync::Arc::new(parking_lot::Mutex::new(None));
        let plan_slot = planned.clone();
        let rust_problems = (only.is_none() && self.provider.rust.get())
            .then(|| self.provider.view().upgrade())
            .flatten()
            .map(|v| v.read(cx).problems(cx))
            .unwrap_or_default();
        let ask = self.provider.ask(&self.slot, text.len(), cx, move |host, w, _, doc| async move {
            let mut found = ide_host::ops::lsp::lsp_code_actions(&host, &w, doc, range, kinds).await;
            if let (Some(item), Ok(actions)) = (rust, found.as_mut()) {
                let plan = crate::lang::rust::rustgenerate::plan(&host, &w, doc, source, item, actions).await?;
                *plan_slot.lock() = Some(plan);
            }
            let suppress = match ide_host::ops::doc::doc_snapshot(&host, &w, doc).await {
                Ok(snap) => {
                    let version = Some(snap.version as i32);
                    let mut own = crate::lang::go::golint::suppress_actions(&snap.path, &snap.text, range, version);
                    if !rust_problems.is_empty() {
                        let syntax = host.syntax();
                        own.extend(crate::lang::rust::rustlint::actions(
                            &syntax,
                            &snap.path,
                            &snap.text,
                            &rust_problems,
                            range,
                            version,
                        ));
                        let levels = crate::lang::rust::rustlint::guarded_levels(
                            &host,
                            &w,
                            &snap.path,
                            &snap.text,
                            &rust_problems,
                            range,
                        )
                        .await;
                        // The pages stay last.
                        let pages = own
                            .iter()
                            .position(|a| crate::lang::rust::rustlint::opens(a).is_some())
                            .unwrap_or(own.len());
                        own.splice(pages..pages, levels);
                    }
                    own
                }
                Err(_) => Vec::new(),
            };
            match found {
                Ok(actions) => Ok(actions.into_iter().chain(suppress).collect()),
                // golangci-lint's issues and what a server reported need none that answers.
                Err(_) if !suppress.is_empty() => Ok(suppress),
                Err(e) => Err(e),
            }
        });
        let (cache, updates_cache, derives_cache) = (self.cache.clone(), self.updates.clone(), self.derives.clone());
        let provider = self.provider.clone();
        provider.refusal.take();
        cx.spawn(async move |_| {
            let cpp: Vec<lsp_types::CodeAction> = cpp
                .into_iter()
                .enumerate()
                .map(|(i, (title, fix))| lsp_types::CodeAction {
                    title,
                    kind: Some(if fix { lsp_types::CodeActionKind::QUICKFIX } else { "source.generate".into() }),
                    is_preferred: Some(fix && i == 0),
                    diagnostics: Some(judged_by(std::iter::empty(), line_error)),
                    ..Default::default()
                })
                .collect();
            let mut actions = match ask.await {
                Ok(mut actions) => {
                    crate::lang::markup::mdproblems::tidy(provider.backend(), &mut actions);
                    Self::order(actions)
                }
                Err(_) if !updates.is_empty() || !derives.is_empty() || !cpp.is_empty() || !php.is_empty() => {
                    Vec::new()
                }
                Err(e) => return Err(e),
            };
            if let Some(only) = only {
                actions
                    .retain(|a| only.keeps(a) && !(native && crate::code::refactor::memberchooser::replaced(&a.title)));
            }
            if only.is_some() {
                *provider.refusal.borrow_mut() = actions.iter().find_map(|a| a.disabled_reason.clone());
                actions.retain(|a| a.disabled_reason.is_none());
            }
            *cache.borrow_mut() = actions.clone();
            let local = updates.iter().map(|u| lsp_types::CodeAction {
                title: crate::lang::rust::packages::manifest::title(u),
                kind: Some(lsp_types::CodeActionKind::QUICKFIX),
                is_preferred: Some(true),
                diagnostics: Some(judged_by(std::iter::empty(), line_error)),
                ..Default::default()
            });
            let local: Vec<_> = local.collect();
            *updates_cache.borrow_mut() = updates;
            let derived: Vec<_> = derives
                .iter()
                .map(|d| lsp_types::CodeAction {
                    title: crate::lang::rust::derive::title(d.name),
                    kind: Some(lsp_types::CodeActionKind::REFACTOR_REWRITE),
                    ..Default::default()
                })
                .collect();
            *derives_cache.borrow_mut() = derives;
            let listed = actions.iter().map(|a| lsp_types::CodeAction {
                title: a.title.clone(),
                kind: a.kind.clone().map(lsp_types::CodeActionKind::from),
                is_preferred: Some(a.is_preferred),
                diagnostics: Some(judged_by(a.diagnostics.iter().map(|d| d.severity), line_error)),
                ..Default::default()
            });
            let first = if native { crate::code::refactor::memberchooser::generate_entries() } else { Vec::new() };
            let plan = planned.lock().take();
            let first = first
                .into_iter()
                .chain(plan.iter().flat_map(crate::lang::rust::rustgenerate::entries))
                .collect::<Vec<_>>();
            *plan_cache.borrow_mut() = plan;
            Ok(first.into_iter().chain(cpp).chain(php).chain(local).chain(listed).chain(derived).collect())
        })
    }

    fn perform_code_action(
        &self,
        state: Entity<EditorState>,
        action: lsp_types::CodeAction,
        _: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<()>> {
        if let Some(local) = self.provider.cpp.borrow().listed(&action.title) {
            let view = self.provider.view();
            // The kit calls this inside `state.update`; the tab acts once it is free.
            window.defer(cx, move |window, cx| {
                view.update(cx, |v, cx| crate::lang::native::cppcode::run(v, local, window, cx)).ok();
            });
            return Task::ready(Ok(()));
        }
        if let Some(what) = crate::code::refactor::memberchooser::entry(&action) {
            // The kit calls this inside `state.update`: the chooser opens once that is over.
            let view = self.provider.view();
            window.defer(cx, move |window, cx| {
                view.update(cx, |v, cx| v.start_generate(what, window, cx)).ok();
            });
            return Task::ready(Ok(()));
        }
        if let Some(what) = crate::lang::php::phpgenerate::entry(&action) {
            let view = self.provider.view();
            window.defer(cx, move |window, cx| {
                view.update(cx, |v, cx| crate::lang::php::phpgenerate::run(v, what, window, cx)).ok();
            });
            return Task::ready(Ok(()));
        }
        if crate::lang::rust::rustgenerate::is_entry(&action) {
            let (view, plan) = (self.provider.view(), self.rust.borrow().clone());
            window.defer(cx, move |window, cx| {
                let Some(plan) = plan else { return };
                view.update(cx, |v, cx| crate::lang::rust::rustgenerate::run(v, plan, &action.title, window, cx)).ok();
            });
            return Task::ready(Ok(()));
        }
        let update = self
            .updates
            .borrow()
            .iter()
            .find(|u| crate::lang::rust::packages::manifest::title(u) == action.title)
            .cloned();
        if let Some(update) = update {
            // The kit calls this inside `state.update`: the edit waits until that is over.
            return window.spawn(cx, async move |cx| {
                cx.update(|window, cx| crate::lang::rust::packages::manifest::apply(&update, &state, window, cx))?;
                Ok(())
            });
        }
        let derive =
            self.derives.borrow().iter().find(|d| crate::lang::rust::derive::title(d.name) == action.title).cloned();
        if let Some(derive) = derive {
            return window.spawn(cx, async move |cx| {
                cx.update(|window, cx| crate::lang::rust::derive::apply(&derive, &state, window, cx))?;
                Ok(())
            });
        }
        let wanted = self.cache.borrow().iter().find(|a| a.title == action.title).cloned();
        let view = self.provider.view();
        let failed = {
            let (view, title) = (view.clone(), action.title.clone());
            move |error: Option<String>, cx: &mut App| {
                let error = error.unwrap_or_else(|| crate::app::locale::text("the text has changed").to_string());
                let text = crate::app::locale::messages(
                    "Cannot apply \u{201c}{action}\u{201d}: {error}",
                    &[("action", &title), ("error", &error)],
                );
                view.update(cx, |v, cx| v.say(crate::ui::prompt::Level::Warning, text, cx)).ok();
            }
        };
        let Some(wanted) = wanted else {
            // The kit calls this inside `state.update`: the notice waits until that is over.
            window.defer(cx, move |_, cx| failed(None, cx));
            return Task::ready(Ok(()));
        };
        if let Some(args) = crate::lang::jvm::java::javamove::left_to_the_editor(wanted.command.as_ref()) {
            // The kit calls this inside `state.update`: the pick list opens once that is over.
            window.defer(cx, move |window, cx| {
                view.update(cx, |v, cx| v.start_java_refactoring(args, window, cx)).ok();
            });
            return Task::ready(Ok(()));
        }
        // A slot of its own: the list, asked again as the caret moves, must not cancel what was chosen from it.
        let (provider, slot) = (self.provider.clone(), Slot::default());
        if let Some(url) = crate::lang::rust::rustlint::opens(&wanted) {
            cx.open_url(url);
            return Task::ready(Ok(()));
        }
        if let Some(command) = crate::lang::web::tsmove::needs_target(wanted.command.as_ref()) {
            // The kit calls this inside `state.update`: the chooser opens once that is over.
            window.defer(cx, move |window, cx| {
                let len = state.read(cx).text().len();
                crate::lang::web::tsmove::choose(provider, slot, len, command, window, cx);
            });
            return Task::ready(Ok(()));
        }
        // An extraction's new name is renamed in place once the server's edit is in, as IDEA does.
        let naming = [Only::Variable, Only::Constant, Only::Method].into_iter().any(|o| o.keeps(&wanted));
        let suppressed = crate::lang::go::golint::suppressing(&wanted);
        let handle = window.window_handle();
        // The kit calls this inside `state.update`, so the state is read only once the task runs.
        cx.spawn(async move |cx| {
            match crate::code::cmdform::run(&provider, &slot, &state, &wanted, handle, cx).await {
                Ok(None) => {}
                Ok(Some(_)) => return Ok(()),
                Err(e) => {
                    let cancelled = e
                        .downcast_ref::<ide_core::IdeError>()
                        .is_some_and(|e| e.kind == ide_core::error::ErrorKind::Cancelled);
                    if !cancelled {
                        view.update(cx, |v, cx| {
                            v.say(crate::ui::prompt::Level::Error, failure(e.as_ref()).message, cx)
                        })
                        .ok();
                    }
                    return Ok(());
                }
            }
            let (ask, before) = cx.update(|cx| {
                let text = state.read(cx).text();
                let (len, before) = (text.len(), naming.then(|| text.to_string()));
                let ask = provider.ask(&slot, len, cx, move |host, w, _, doc| async move {
                    let mut wanted = wanted;
                    if wanted.kind.as_deref().is_some_and(|k| k.starts_with("refactor")) && does_nothing(&wanted) {
                        wanted = ide_host::ops::lsp::lsp_resolve_code_action(&host, &w, doc, wanted).await?;
                        // jdtls answers a refactoring it refuses with no edit and no reason.
                        if does_nothing(&wanted) && wanted.disabled_reason.is_none() {
                            let why = crate::app::locale::text(
                                "the language server did not do the refactoring and gave no reason",
                            );
                            return Err(ide_core::IdeError::invalid(why));
                        }
                    }
                    let version = async || match naming {
                        true => ide_host::ops::doc::doc_snapshot(&host, &w, doc).await.ok().map(|d| d.version),
                        false => None,
                    };
                    let old = version().await;
                    ide_host::ops::lsp::lsp_apply_code_action(&host, &w, doc, wanted).await?;
                    Ok(old.zip(version().await))
                });
                (ask, before)
            });
            let versions = match ask.await {
                Ok(versions) => versions,
                Err(e) => {
                    let told = match e.downcast_ref::<ide_core::IdeError>() {
                        Some(e) if e.kind == ide_core::error::ErrorKind::Cancelled => None,
                        Some(e) => Some(e.message.clone()),
                        None => Some(e.to_string()),
                    };
                    cx.update(|cx| failed(told, cx));
                    return Err(e);
                }
            };
            // The `//nolint` comment silences the issue: it leaves Problems and the editor until the next run.
            if let Some((path, items)) = suppressed.map(|(path, d)| crate::lang::go::golint::forget(&path, &d)) {
                cx.update(|cx| provider.publish(path, crate::lang::go::golint::SOURCE, items, cx));
            }
            let (Some(before), Some((old, new))) = (before, versions) else { return Ok(()) };
            // The edit reaches the editor through the host's sync, possibly in more than one step: all of them are in
            // at the version the host had after the last. A server may also send its edit after the answer.
            let edited = HostText::Version(new.max(old + 1));
            let Ok(shown) = view.update(cx, |v, _| v.host_has(edited)) else { return Ok(()) };
            futures::future::select(shown, cx.background_executor().timer(LATE_EDIT)).await;
            view.update(cx, |v, cx| crate::code::refactor::introduce::rename_introduced(v, &before, cx)).ok();
            Ok(())
        })
    }
}
