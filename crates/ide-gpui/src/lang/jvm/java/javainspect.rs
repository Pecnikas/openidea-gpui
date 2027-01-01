//! IntelliJ IDEA's Java inspections that read only the syntax tree (`ide_language::JavaCheck`): marked while typing,
//! without the language server, with their fixes in Show Context Actions. Those without a level of their own mark
//! nothing until the profile gives them one; their fix is offered all the same.

use crate::app::backend::Backend;
use crate::code::analysis::inspections::{Profile, is_on, producer_id};
use crate::edit::editor::DocView;
use crate::lang::py::pyintent::{Carried, stamp};
use gpui_kit::component::input::{CodeActionProvider, EditorState};
use gpui_kit::*;
use ide_core::settings::InspectionLevel;
use ide_core::{Diagnostic, Severity};
use ide_language::{JavaCheck, JavaCheckOptions, JavaFinding};
use std::collections::HashSet;
use std::ops::Range;
use std::time::Duration;

const DELAY: Duration = Duration::from_millis(300);

/// The producers of the problems, as the inspection profile names them.
pub const BREAK_LABEL: &str = "java-unnecessary-label-on-break-statement";
pub const FOR_AS_WHILE: &str = "java-for-loop-replaceable-by-while";
pub const CODE_BLOCK: &str = "java-unnecessary-block-statement";
pub const MULTIPLE_VARIABLES: &str = "java-multiple-variables-in-declaration";
pub const DEFAULT_NOT_LAST: &str = "java-default-not-last-case-in-switch";
pub const TEXT_LABEL: &str = "java-text-label-in-switch-statement";
pub const MODIFIERS: &str = "java-missorted-modifiers";
pub const PRODUCERS: [&str; 7] =
    [BREAK_LABEL, FOR_AS_WHILE, CODE_BLOCK, MULTIPLE_VARIABLES, DEFAULT_NOT_LAST, TEXT_LABEL, MODIFIERS];

#[derive(Default)]
pub struct Check {
    task: Option<Task<()>>,
    published: HashSet<&'static str>,
}

fn producer(check: JavaCheck) -> &'static str {
    match check {
        JavaCheck::BreakLabel => BREAK_LABEL,
        JavaCheck::ForAsWhile => FOR_AS_WHILE,
        JavaCheck::CodeBlock => CODE_BLOCK,
        JavaCheck::MultipleVariables => MULTIPLE_VARIABLES,
        JavaCheck::DefaultNotLast => DEFAULT_NOT_LAST,
        JavaCheck::TextLabel => TEXT_LABEL,
        JavaCheck::Modifiers => MODIFIERS,
    }
}

fn message(found: &JavaFinding, options: &JavaCheckOptions) -> String {
    let source = match found.check {
        JavaCheck::BreakLabel => "Unnecessary label '{label}' on 'break' statement",
        JavaCheck::ForAsWhile => "'for' loop may be replaced by a 'while' loop",
        JavaCheck::CodeBlock => "Braces around this statement are unnecessary",
        JavaCheck::MultipleVariables if options.only_array_dimensions => {
            "Variables with different array dimensions in one declaration"
        }
        JavaCheck::MultipleVariables => "Multiple variables in one declaration",
        JavaCheck::DefaultNotLast => "'default' branch is not the last case in 'switch'",
        JavaCheck::TextLabel => "Text label '{label}' in 'switch' statement",
        JavaCheck::Modifiers => "Missorted modifiers",
    };
    crate::app::locale::message(source, "label", &found.name)
}

fn title(check: JavaCheck) -> &'static str {
    match check {
        JavaCheck::BreakLabel | JavaCheck::TextLabel => "Remove label",
        JavaCheck::ForAsWhile => "Replace with 'while'",
        JavaCheck::CodeBlock => "Unwrap block",
        JavaCheck::MultipleVariables => "Split into separate declarations",
        JavaCheck::DefaultNotLast => "Make 'default' the last case",
        JavaCheck::Modifiers => "Sort modifiers",
    }
}

/// The options the profile sets, by the names IntelliJ IDEA's profiles have for them.
fn options(profile: &Profile) -> JavaCheckOptions {
    let of = |producer: &str, name: &str, default: bool| {
        let own = profile.get(&producer_id(producer)).and_then(|o| o.options.as_ref());
        own.and_then(|o| o.get(name)).copied().unwrap_or(default)
    };
    let d = JavaCheckOptions::default();
    JavaCheckOptions {
        ignore_infinite_loops: of(FOR_AS_WHILE, "m_ignoreLoopsWithoutConditions", d.ignore_infinite_loops),
        ignore_switch_branches: of(CODE_BLOCK, "ignoreSwitchBranches", d.ignore_switch_branches),
        ignore_for_declarations: of(MULTIPLE_VARIABLES, "ignoreForLoopDeclarations", d.ignore_for_declarations),
        only_array_dimensions: of(MULTIPLE_VARIABLES, "onlyWarnArrayDimensions", d.only_array_dimensions),
        annotations_first: of(MODIFIERS, "m_requireAnnotationsFirst", d.annotations_first),
    }
}

/// Whether what `producer` finds is marked under `profile`.
fn is_marked(profile: &Profile, producer: &str) -> bool {
    let own = profile.get(&producer_id(producer)).and_then(|o| o.severity);
    let level = own.or_else(|| crate::code::analysis::inspections::default_level(producer));
    is_on(profile, producer) && level != Some(InspectionLevel::None)
}

/// Finds the problems of `text`, with the profile and one level of indentation it was asked under.
fn inspect(
    backend: &Backend,
    text: String,
    unit: String,
    cx: &App,
) -> (Profile, Task<ide_core::IdeResult<Vec<JavaFinding>>>) {
    let profile = crate::code::analysis::inspections::profile_of(&backend.effective());
    let options = options(&profile);
    let task = backend.call(cx, move |host, _| async move {
        let syntax = host.syntax();
        host.blocking(move || Ok(syntax.java_inspections(&text, &unit, &options))).await
    });
    (profile, task)
}

/// Checks a Java file of the project again, once typing has rested.
pub fn schedule(view: &mut DocView, now: bool, cx: &mut Context<DocView>) {
    let library = view.path.to_str().is_some_and(ide_core::is_virtual_uri);
    if library || view.provider().is_none() || !crate::lang::jvm::java::javaintent::applies(&view.path) {
        return;
    }
    view.javainspect.task = Some(cx.spawn(async move |this, cx| {
        if !now {
            cx.background_executor().timer(DELAY).await;
        }
        let asked = this.update(cx, |v, cx| {
            let text = v.text(cx);
            let (of, lines) = (stamp(&text), v.state.read(cx).text().clone());
            let (profile, task) = inspect(&v.backend, text, v.indent.unit(), cx);
            (of, lines, profile, task)
        });
        let Ok((of, lines, profile, task)) = asked else { return };
        let Ok(found) = task.await else { return };
        this.update(cx, |v, cx| {
            if stamp(&v.text(cx)) != of {
                return;
            }
            let options = options(&profile);
            for producer in PRODUCERS {
                let own = found.iter().filter(|f| self::producer(f.check) == producer && !f.silent);
                let problems: Vec<Diagnostic> = own
                    .filter(|_| is_marked(&profile, producer))
                    .map(|f| Diagnostic {
                        range: ide_core::Range::new(
                            crate::code::lsp::pos_at(&lines, f.range.start),
                            crate::code::lsp::pos_at(&lines, f.range.end),
                        ),
                        severity: Severity::Warning,
                        message: message(f, &options),
                        source: Some("Java".into()),
                        code: None,
                        unnecessary: false,
                        deprecated: false,
                        server: None,
                    })
                    .collect();
                let had = if problems.is_empty() {
                    v.javainspect.published.remove(producer)
                } else {
                    !v.javainspect.published.insert(producer)
                };
                if had || !problems.is_empty() {
                    let path = v.path.clone();
                    v.intel.clone().update(cx, |i, cx| i.publish(path, producer, problems, cx));
                }
            }
        })
        .ok();
    }));
}

/// The fixes at `at`: of the findings of a check around it, the innermost one.
fn fixes_at<'a>(found: &'a [JavaFinding], at: &Range<usize>, profile: &Profile) -> Vec<&'a JavaFinding> {
    let mut out: Vec<&JavaFinding> = Vec::new();
    let here = |f: &&JavaFinding| f.fix.is_some() && f.offered.start <= at.start && at.end <= f.offered.end;
    for f in found.iter().filter(here).filter(|f| is_on(profile, producer(f.check))) {
        match out.iter_mut().find(|o| o.check == f.check) {
            Some(outer) if f.offered.len() < outer.offered.len() => *outer = f,
            Some(_) => {}
            None => out.push(f),
        }
    }
    out
}

pub struct Fix {
    pub backend: Backend,
    pub view: WeakEntity<DocView>,
}

impl CodeActionProvider for Fix {
    fn id(&self) -> SharedString {
        "java-inspections".into()
    }

    fn code_actions(
        &self,
        state: Entity<EditorState>,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::CodeAction>>> {
        let text = state.read(cx).text().to_string();
        let (view, backend) = (self.view.clone(), self.backend.clone());
        cx.spawn(async move |cx| {
            // Show Quick Fixes asks from inside the view's own update: it is read once that is over.
            let unit =
                cx.update(|cx| view.upgrade().and_then(|v| (!v.read(cx).read_only).then(|| v.read(cx).indent.unit())));
            let Some(unit) = unit else { return Ok(Vec::new()) };
            let (profile, task) = cx.update(|cx| inspect(&backend, text.clone(), unit, cx));
            let found = task.await.unwrap_or_default();
            let actions = fixes_at(&found, &range, &profile).into_iter().filter_map(|f| {
                let fix = f.fix.as_ref()?;
                let edits = fix.edits.iter().map(|(r, t)| (r.start, r.end, t.clone())).collect();
                let carried = Carried { stamp: stamp(&text), edits, select: (fix.caret, fix.caret), also: None };
                Some(lsp_types::CodeAction {
                    title: crate::app::locale::text(title(f.check)).to_string(),
                    kind: Some(lsp_types::CodeActionKind::QUICKFIX),
                    is_preferred: Some(!f.silent && is_marked(&profile, producer(f.check))),
                    data: serde_json::to_value(carried).ok(),
                    ..Default::default()
                })
            });
            Ok(actions.collect())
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
        crate::lang::py::pyintent::perform(state, action, window, cx);
        Task::ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use ide_core::settings::InspectionOverride;

    #[test]
    fn the_innermost_fix_is_offered_and_the_profile_decides() {
        let text = "class A { void f() { for (; a; ) for (; b; ) c(); } }";
        let found = ide_language::Syntax::new().java_inspections(text, "    ", &JavaCheckOptions::default());
        let caret = text.find("c()").unwrap();
        let mut profile = Profile::default();
        let at = |profile: &Profile| {
            fixes_at(&found, &(caret..caret), profile).into_iter().map(|f| f.range.start).collect::<Vec<_>>()
        };
        assert_eq!(at(&profile), [text.rfind("for").unwrap()]);
        assert!(is_marked(&profile, FOR_AS_WHILE) && !is_marked(&profile, MODIFIERS));
        let raised = InspectionOverride { severity: Some(InspectionLevel::Warning), ..Default::default() };
        profile.insert(producer_id(MODIFIERS), raised);
        assert!(is_marked(&profile, MODIFIERS));
        profile.insert(producer_id(FOR_AS_WHILE), InspectionOverride { enabled: Some(false), ..Default::default() });
        assert!(at(&profile).is_empty());
    }
}
