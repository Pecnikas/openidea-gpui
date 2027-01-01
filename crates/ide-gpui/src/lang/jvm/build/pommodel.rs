//! What Maven itself would refuse or read otherwise in a POM: undefined properties, missing coordinates and versions,
//! values and elements the model does not know, and definitions made twice. The host finds them with the POM's parents
//! and profiles; Show Context Actions adds what is missing or removes an exact repetition.

use crate::code::lsp::Slot;
use crate::edit::actions::line_start;
use crate::edit::editor::DocView;
use crate::lang::jvm::build::pomdup::{offset, removal};
use crate::lang::py::pyintent::{Carried, stamp};
use gpui_kit::component::input::{CodeActionProvider, EditorState};
use gpui_kit::*;
use ide_build::maven::{PomModelProblem, PomModelProblemKind as Kind, PomUndefinedProperty};
use ide_core::{Diagnostic, Severity};
use std::ops::Range;

/// The producers of the problems, as the inspection profile names them.
pub const PROPERTY: &str = "maven-undefined-property";
pub const COORDINATE: &str = "maven-missing-coordinate";
pub const VERSION: &str = "maven-missing-version";
pub const VALUE: &str = "maven-invalid-model-value";
pub const DEFINITION: &str = "maven-duplicate-definition";
pub const ELEMENT: &str = "maven-unknown-element";
pub const PRODUCERS: [&str; 6] = [PROPERTY, COORDINATE, VERSION, VALUE, DEFINITION, ELEMENT];

const MAX_LENGTH: usize = 2_000_000;

#[derive(Default)]
pub struct Check {
    properties: Slot,
    problems: Slot,
    task: Option<Task<()>>,
    /// What the last check found, for the text with this stamp.
    found: (u64, Found),
}

#[derive(Clone, Default)]
struct Found {
    properties: Vec<PomUndefinedProperty>,
    problems: Vec<PomModelProblem>,
}

fn producer(kind: Kind) -> &'static str {
    match kind {
        Kind::MissingCoordinate => COORDINATE,
        Kind::MissingVersion => VERSION,
        Kind::InvalidValue => VALUE,
        Kind::DuplicateDefinition => DEFINITION,
        Kind::UnknownElement => ELEMENT,
    }
}

fn message(p: &PomModelProblem) -> String {
    use crate::app::locale::messages;
    let detail = ("detail", p.detail.as_str());
    let container = ("container", p.container.as_deref().unwrap_or("project"));
    let value = ("value", p.value.as_deref().unwrap_or_default());
    match p.kind {
        Kind::MissingCoordinate => messages("Missing <{detail}> in <{container}>", &[detail, container]),
        Kind::MissingVersion => messages("Dependency '{detail}' has no version", &[detail]),
        Kind::InvalidValue => messages("Invalid {detail} '{value}'", &[detail, value]),
        Kind::DuplicateDefinition => {
            let line = p.first_line.unwrap_or(1).to_string();
            let source = "Duplicate {detail} '{value}' (first declared on line {firstLine})";
            messages(source, &[detail, value, ("firstLine", &line)])
        }
        Kind::UnknownElement if p.value.is_some() => {
            let source = "Unknown element <{detail}> in <{container}> (did you mean <{value}>?)";
            messages(source, &[detail, container, value])
        }
        Kind::UnknownElement => messages("Unknown element <{detail}> in <{container}>", &[detail, container]),
    }
}

fn diagnostics(found: &Found) -> impl Iterator<Item = (&'static str, Vec<Diagnostic>)> {
    let problem = |range, severity, message| Diagnostic {
        range,
        severity,
        message,
        source: Some("Maven".into()),
        code: None,
        unnecessary: false,
        deprecated: false,
        server: None,
    };
    PRODUCERS.into_iter().map(move |of| {
        let undefined = found.properties.iter().filter(|_| of == PROPERTY).map(|p| {
            let message = crate::app::locale::message("Cannot resolve property '{name}'", "name", &p.name);
            problem(p.range, Severity::Warning, message)
        });
        let model = found.problems.iter().filter(|p| producer(p.kind) == of).map(|p| {
            let severity = match p.kind {
                Kind::InvalidValue | Kind::DuplicateDefinition => Severity::Warning,
                _ => Severity::Error,
            };
            problem(p.range, severity, message(p))
        });
        (of, undefined.chain(model).collect())
    })
}

/// Checks the POM of `view` now; `crate::lang::jvm::build::pomdup` says when.
pub fn check(view: &mut DocView, cx: &mut Context<DocView>) {
    let Some(provider) = view.provider() else { return };
    let text = view.text(cx);
    let (of, small) = (stamp(&text), text.len() <= MAX_LENGTH);
    let pom = view.path.to_string_lossy().into_owned();
    let properties = (small && text.contains("${")).then(|| {
        let pom = pom.clone();
        provider.ask(&view.pommodel.properties, text.len(), cx, |host, w, id, _| async move {
            ide_host::ops::build::maven_undefined_properties(&host, &w, pom, id).await
        })
    });
    let problems = (small && text.contains("<project")).then(|| {
        provider.ask(&view.pommodel.problems, text.len(), cx, |host, w, id, _| async move {
            ide_host::ops::build::maven_pom_model_problems(&host, &w, pom, id).await
        })
    });
    view.pommodel.task = Some(cx.spawn(async move |this, cx| {
        let mut found = Found::default();
        if let Some(task) = properties {
            let Ok(all) = task.await else { return };
            found.properties = all;
        }
        if let Some(task) = problems {
            let Ok(all) = task.await else { return };
            found.problems = all;
        }
        this.update(cx, |v, cx| {
            if stamp(&v.text(cx)) != of {
                return;
            }
            let path = v.path.clone();
            v.intel.clone().update(cx, |i, cx| {
                for (producer, problems) in diagnostics(&found) {
                    i.publish(path.clone(), producer, problems, cx);
                }
            });
            v.pommodel.found = (of, found);
        })
        .ok();
    }));
}

/// The tags of `text` outside comments, CDATA and declarations: name, bytes, and whether it closes or closes itself.
fn tags(text: &str) -> Vec<(&str, Range<usize>, bool, bool)> {
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(open) = text[at..].find('<').map(|i| at + i) {
        let rest = &text[open..];
        let skip = [("<!--", "-->"), ("<![CDATA[", "]]>"), ("<?", "?>"), ("<!", ">")];
        let end = |mark: &str| rest.find(mark).map(|i| open + i + mark.len());
        if let Some((_, mark)) = skip.iter().find(|(start, _)| rest.starts_with(start)) {
            let Some(end) = end(mark) else { break };
            at = end;
            continue;
        }
        let Some(end) = end(">") else { break };
        let closing = rest.starts_with("</");
        let inside = text[open + 1 + usize::from(closing)..end - 1].trim_end_matches('/');
        let name = inside.split(char::is_whitespace).next().unwrap_or_default();
        out.push((name, open..end, closing, text[..end - 1].ends_with('/')));
        at = end;
    }
    out
}

/// A `<properties>` element and where its closing tag starts, if it has one.
type Properties = (Range<usize>, Option<usize>);

/// The project's own `<properties>` (whole, and where its closing tag starts unless it closes itself), and where
/// `</project>` starts. Those of a profile or a plugin's configuration are others.
fn project_properties(text: &str) -> (Option<Properties>, Option<usize>) {
    let (mut path, mut found, mut started) = (Vec::new(), None, None);
    for (name, range, closing, alone) in tags(text) {
        if closing {
            if name == "properties" && path == ["project", "properties"] {
                found = found.or(started.map(|from| (from..range.end, Some(range.start))));
            }
            path.pop();
            if path.is_empty() {
                return (found, (name == "project").then_some(range.start));
            }
            continue;
        }
        let own = name == "properties" && path == ["project"];
        if alone {
            found = found.or(own.then_some((range, None)));
            continue;
        }
        if own {
            started = Some(range.start);
        }
        path.push(name);
    }
    (found, None)
}

/// The blank text between the start of the line and `at`, if there is nothing else.
fn indent(text: &str, at: usize) -> Option<&str> {
    let before = &text[line_start(text, at)..at];
    before.chars().all(|c| matches!(c, ' ' | '\t')).then_some(before)
}

/// An edit and where the caret goes in the text after it.
type Edit = (Range<usize>, String, usize);

/// Puts an empty `<tag></tag>` in front of the closing tag at `at`, `step` deeper than it.
fn child(text: &str, at: usize, tag: &str, step: &str) -> Edit {
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let (lead, tail) = match indent(text, at) {
        Some(own) => (step.to_owned(), format!("{nl}{own}")),
        None => (String::new(), String::new()),
    };
    let open = format!("{lead}<{tag}>");
    let caret = at + open.len();
    (at..at, format!("{open}</{tag}>{tail}"), caret)
}

/// Declares `name` in the project's `<properties>`, which are made when there are none.
fn declare_property(text: &str, name: &str) -> Option<Edit> {
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let (properties, end) = project_properties(text);
    let (range, base, tail) = match properties {
        Some((_, Some(close))) => {
            // As deep as the first property.
            let block = &text[..close];
            let own = indent(text, close).unwrap_or_default();
            let first = tags(text).into_iter().rev().find(|(_, r, closing, _)| !closing && r.start < close);
            let step = first.and_then(|(_, r, ..)| indent(block, r.start)).and_then(|i| i.strip_prefix(own));
            return Some(child(text, close, name, step.filter(|s| !s.is_empty()).unwrap_or("  ")));
        }
        Some((range, None)) => {
            let own = indent(text, range.start).unwrap_or_default();
            (range, own.to_owned(), String::new())
        }
        None => {
            let end = end?;
            let own = indent(text, end);
            let lead = if own.is_some() { "  " } else { "" };
            let base = format!("{}{lead}", own.unwrap_or_default());
            let open = format!("{lead}<properties>{nl}{base}  <{name}>");
            let caret = end + open.len();
            let tail = own.map(|own| format!("{nl}{own}")).unwrap_or_default();
            return Some((end..end, format!("{open}</{name}>{nl}{base}</properties>{tail}"), caret));
        }
    };
    let open = format!("<properties>{nl}{base}  <{name}>");
    let caret = range.start + open.len();
    Some((range, format!("{open}</{name}>{nl}{base}</properties>{tail}"), caret))
}

/// The fixes for what was found in `text` at `range`: title, edit, whether it is the obvious one.
fn fixes(text: &str, range: &Range<usize>, found: &Found, on: impl Fn(&str) -> bool) -> Vec<(String, Edit, bool)> {
    let here = |r: ide_core::Range| {
        let (from, to) = (offset(text, r.start), offset(text, r.end));
        range.end >= from && range.start <= to
    };
    let mut out = Vec::new();
    for p in found.properties.iter().filter(|p| on(PROPERTY) && here(p.range)) {
        if let Some(edit) = declare_property(text, &p.name) {
            out.push((crate::app::locale::message("Add property '{name}'", "name", &p.name), edit, true));
        }
    }
    for p in found.problems.iter().filter(|p| on(producer(p.kind)) && here(p.range)) {
        match (p.kind, p.insert_at, p.element) {
            (Kind::MissingCoordinate | Kind::MissingVersion, Some(at), _) => {
                let tag = if p.kind == Kind::MissingVersion { "version" } else { &p.detail };
                let edit = child(text, offset(text, at), tag, "  ");
                out.push((crate::app::locale::message("Add <{tag}>", "tag", tag), edit, true));
            }
            (Kind::DuplicateDefinition, _, Some(element)) => {
                let gone = removal(text, offset(text, element.start), offset(text, element.end));
                let title = crate::app::locale::message("Remove duplicate {detail}", "detail", &p.detail);
                let caret = gone.start;
                out.push((title, (gone, String::new(), caret), false));
            }
            _ => {}
        }
    }
    out
}

pub struct Fix {
    pub view: WeakEntity<DocView>,
}

impl CodeActionProvider for Fix {
    fn id(&self) -> SharedString {
        "maven-model".into()
    }

    fn code_actions(
        &self,
        state: Entity<EditorState>,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::CodeAction>>> {
        let text = state.read(cx).text().to_string();
        let view = self.view.clone();
        cx.spawn(async move |cx| {
            // Show Quick Fixes asks from inside the view's own update: it is read once that is over.
            let found = cx.update(|cx| {
                let v = view.upgrade()?.read(cx);
                let profile = crate::code::analysis::inspections::profile_of(&v.backend.effective());
                let of = &v.pommodel.found;
                (!v.read_only && of.0 == stamp(&text)).then(|| (profile, of.1.clone()))
            });
            let Some((profile, found)) = found else { return Ok(Vec::new()) };
            let fixes =
                fixes(&text, &range, &found, |producer| crate::code::analysis::inspections::is_on(&profile, producer));
            let actions = fixes.into_iter().map(|(title, (range, insert, caret), preferred)| {
                let edits = vec![(range.start, range.end, insert)];
                let carried = Carried { stamp: stamp(&text), edits, select: (caret, caret), also: None };
                lsp_types::CodeAction {
                    title,
                    kind: Some(lsp_types::CodeActionKind::QUICKFIX),
                    is_preferred: Some(preferred),
                    data: serde_json::to_value(carried).ok(),
                    ..Default::default()
                }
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

    /// `text` after `edit`, with `|` at the caret.
    fn made(text: &str, (range, insert, caret): Edit) -> String {
        let mut out = format!("{}{insert}{}", &text[..range.start], &text[range.end..]);
        out.insert(caret, '|');
        out
    }

    #[test]
    fn a_property_goes_to_the_projects_own_properties() {
        let add = |text: &str| made(text, declare_property(text, "x.y").unwrap());
        assert_eq!(
            add("<project>\n    <properties>\n        <a>1</a>\n    </properties>\n</project>\n"),
            "<project>\n    <properties>\n        <a>1</a>\n        <x.y>|</x.y>\n    </properties>\n</project>\n"
        );
        assert_eq!(
            add("<project>\r\n  <properties/>\r\n</project>"),
            "<project>\r\n  <properties>\r\n    <x.y>|</x.y>\r\n  </properties>\r\n</project>"
        );
        assert_eq!(
            add("<project><properties><a>1</a></properties></project>"),
            "<project><properties><a>1</a><x.y>|</x.y></properties></project>"
        );
        // Those of a profile, or in a comment, are not the project's.
        let profile = "<project>\n  <!-- <properties></properties> -->\n  <profiles><profile><properties></properties></profile></profiles>\n</project>\n";
        let before = profile.strip_suffix("</project>\n").unwrap();
        assert_eq!(add(profile), format!("{before}  <properties>\n    <x.y>|</x.y>\n  </properties>\n</project>\n"));
        assert_eq!(declare_property("<project>", "x"), None);
    }

    #[test]
    fn a_missing_child_goes_before_the_closing_tag() {
        let add = |text: &str| made(text, child(text, text.rfind("</").unwrap(), "version", "  "));
        assert_eq!(
            add("  <dependency>\n    <artifactId>a</artifactId>\n  </dependency>"),
            "  <dependency>\n    <artifactId>a</artifactId>\n    <version>|</version>\n  </dependency>"
        );
        assert_eq!(add("<dependency></dependency>"), "<dependency><version>|</version></dependency>");
    }
}
