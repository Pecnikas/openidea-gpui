//! The inspections of Markdown files: a generated table of contents that no longer lists the headings, a heading without
//! a space after its marker, and link definitions that nothing uses or that repeat an earlier label. Alt+Enter updates
//! the table and adds the space. Links that lead nowhere are the host's to find; they are only worded here.

use crate::app::locale::text as tr;
use crate::backend::Backend;
use crate::edit::editor::DocView;
use crate::lang::markup::mdreference::{label_end, span};
use crate::lang::py::pyintent::{Carried, stamp};
use gpui_kit::component::input::{CodeActionProvider, EditorState};
use gpui_kit::*;
use ide_core::{Diagnostic, Pos, Severity};
use ide_host::formats::markdown as links;
use markdown::mdast::Node;
use regex::Regex;
use std::collections::HashSet;
use std::ops::Range;
use std::sync::LazyLock;
use std::time::Duration;

pub const OUTDATED_TOC: &str = "markdown-outdated-toc";
pub const HEADER_SPACE: &str = "markdown-header-space";
pub const UNUSED_DEFINITION: &str = "markdown-unused-link-definition";
pub const DUPLICATE_DEFINITION: &str = "markdown-duplicate-link-definition";
pub const PRODUCERS: [&str; 4] = [OUTDATED_TOC, HEADER_SPACE, UNUSED_DEFINITION, DUPLICATE_DEFINITION];
/// Those the host reports, `ide_formats::markdown`.
const LINKS: [&str; 4] = [links::MISSING_FILE, links::MISSING_HEADING, links::UNDEFINED_LABEL, links::MISSING_NOTE];
const DELAY: Duration = Duration::from_millis(300);
const MAX_TEXT: usize = 100_000;

struct Problem {
    producer: &'static str,
    range: Range<usize>,
    /// Where Alt+Enter offers the fix, when that is more than the warning.
    reach: Range<usize>,
    fix: Option<(Range<usize>, String)>,
}

impl Problem {
    fn new(producer: &'static str, range: Range<usize>) -> Self {
        Self { producer, reach: range.clone(), range, fix: None }
    }
}

fn message(producer: &str) -> &'static str {
    match producer {
        OUTDATED_TOC => "The table of contents does not match the headings of the file",
        HEADER_SPACE => "A heading needs a space after the '#' marker",
        UNUSED_DEFINITION => "Unused link definition",
        _ => "Duplicate link definition",
    }
}

/// What the host says of links, in the language of the app: its messages quote one or two names.
fn worded(message: &str) -> Option<String> {
    const FORMS: [&str; 7] = [
        "File \"{name}\" does not exist",
        "Folder \"{name}\" does not exist",
        "There is no note \"{name}\"",
        "There is no heading \"{name}\" in \"{file}\"",
        "There is no heading \"{name}\"",
        "Link label \"{name}\" is not defined",
        "Change to \"{name}\"",
    ];
    FORMS.iter().find_map(|form| {
        let (before, after) = form.split_once("{name}")?;
        let rest = message.strip_prefix(before)?;
        let Some((between, end)) = after.split_once("{file}") else {
            return Some(crate::app::locale::message(form, "name", rest.strip_suffix(after)?));
        };
        let (name, file) = rest.strip_suffix(end)?.rsplit_once(between)?;
        Some(crate::app::locale::messages(form, &[("name", name), ("file", file)]))
    })
}

pub fn translate(source: &str, items: &mut [Diagnostic]) {
    if LINKS.contains(&source) {
        for item in items {
            item.message = worded(&item.message).unwrap_or_else(|| item.message.clone());
        }
    }
}

/// Leaves out the fixes of inspections that are off, and words the others.
pub fn tidy(backend: &Backend, actions: &mut Vec<ide_lsp::types::CodeAction>) {
    let of = |a: &ide_lsp::types::CodeAction| {
        let code = a.diagnostics.first()?.server.as_deref()?;
        LINKS.into_iter().find(|l| *l == code)
    };
    actions.retain(|a| of(a).is_none_or(|producer| crate::code::analysis::inspections::is_on_in(backend, producer)));
    for action in actions.iter_mut().filter(|a| of(a).is_some()) {
        action.title = worded(&action.title).unwrap_or_else(|| action.title.clone());
    }
}

#[derive(Default)]
struct Labels<'t> {
    /// The text of each label and what the parser compares, in the order of the file.
    defined: Vec<(Range<usize>, &'t str)>,
    used: HashSet<&'t str>,
}

fn walk<'t>(text: &str, node: &'t Node, labels: &mut Labels<'t>, out: &mut Vec<Problem>) {
    // `#12` is an issue number, and `#` with U+FE0F or U+20E3 the start of a keycap emoji.
    static MISSING_SPACE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(#{1,6})[^#\s\d\u{FE0F}\u{20E3}]\S*").expect("a valid pattern"));
    match node {
        Node::Paragraph(_) => {
            let at = span(node).start;
            if let Some(found) = MISSING_SPACE.captures(&text[at..]) {
                let space = at + found[1].len();
                let fix = Some((space..space, " ".to_owned()));
                out.push(Problem { fix, ..Problem::new(HEADER_SPACE, at..at + found[0].len()) });
            }
        }
        // `[//]: # (…)` and `[comment]: <> (…)` are comments.
        Node::Definition(d) if !matches!(d.url.as_str(), "" | "#") => {
            let open = span(node).start;
            labels.defined.extend(label_end(text, open).map(|end| (open + 1..end, d.identifier.as_str())));
        }
        Node::LinkReference(r) => {
            labels.used.insert(&r.identifier);
        }
        Node::ImageReference(r) => {
            labels.used.insert(&r.identifier);
        }
        _ => {}
    }
    for child in node.children().into_iter().flatten() {
        walk(text, child, labels, out);
    }
}

fn problems(syntax: &ide_language::Syntax, text: &str) -> Vec<Problem> {
    let mut out = Vec::new();
    if text.len() > MAX_TEXT {
        return out;
    }
    for table in syntax.markdown_outdated_toc(text) {
        out.push(Problem { reach: table.all, fix: Some(table.edit), ..Problem::new(OUTDATED_TOC, table.marker) });
    }
    // Most files have neither and are not parsed again.
    if text.contains("]:") || text.contains('#') {
        let tree = crate::lang::markup::mdexport::parse(text);
        let mut labels = Labels::default();
        walk(text, &tree, &mut labels, &mut out);
        let mut seen = HashSet::new();
        for (range, id) in labels.defined {
            if !seen.insert(id) {
                out.push(Problem::new(DUPLICATE_DEFINITION, range));
            } else if !labels.used.contains(id) {
                out.push(Problem::new(UNUSED_DEFINITION, range));
            }
        }
    }
    out
}

fn position(text: &str, at: usize) -> Pos {
    let start = text[..at].rfind('\n').map_or(0, |i| i + 1);
    Pos { line: text[..at].matches('\n').count() as u32, col: text[start..at].encode_utf16().count() as u32 }
}

/// Checks the file again once its text has rested (`now`: at once).
pub fn schedule(view: &mut DocView, now: bool, cx: &mut Context<DocView>) {
    if view.language != "markdown" {
        return;
    }
    view.mdproblems = Some(cx.spawn(async move |this, cx| {
        if !now {
            cx.background_executor().timer(DELAY).await;
        }
        let Ok((host, text)) = this.update(cx, |v, cx| (v.backend.host.clone(), v.text(cx))) else { return };
        let of = stamp(&text);
        let found = cx.background_executor().spawn(async move {
            let diagnostic = |p: Problem| Diagnostic {
                range: ide_core::Range { start: position(&text, p.range.start), end: position(&text, p.range.end) },
                severity: Severity::Warning,
                message: tr(message(p.producer)).to_string(),
                source: Some("Markdown".into()),
                code: None,
                unnecessary: p.producer == UNUSED_DEFINITION,
                deprecated: false,
                server: None,
            };
            let found = problems(&host.syntax(), &text);
            found.into_iter().map(|p| (p.producer, diagnostic(p))).collect::<Vec<_>>()
        });
        let found = found.await;
        this.update(cx, |v, cx| {
            if stamp(&v.text(cx)) != of {
                return;
            }
            for producer in PRODUCERS {
                let items = found.iter().filter(|(p, _)| *p == producer).map(|(_, d)| d.clone()).collect();
                let path = v.path.clone();
                v.intel.clone().update(cx, |i, cx| i.publish(path, producer, items, cx));
            }
        })
        .ok();
    }));
}

/// The title and the edit of the fixes that `at` touches, of the inspections `on` keeps.
fn fixes(
    syntax: &ide_language::Syntax,
    text: &str,
    at: Range<usize>,
    on: impl Fn(&str) -> bool,
) -> Vec<(&'static str, Carried)> {
    let hit = |p: &Problem| at.start <= p.reach.end && p.reach.start <= at.end && on(p.producer);
    let fix = |p: Problem| {
        let (range, insert) = p.fix?;
        let title =
            if p.producer == OUTDATED_TOC { "Update Table of Contents" } else { "Insert space after header marker" };
        let edits = [(range, insert)];
        let select = (ide_language::moved(at.start, &edits), ide_language::moved(at.end, &edits));
        let edits = edits.into_iter().map(|(r, t)| (r.start, r.end, t)).collect();
        Some((title, Carried { stamp: stamp(text), edits, select, also: None }))
    };
    problems(syntax, text).into_iter().filter(hit).filter_map(fix).collect()
}

/// The quick fixes in Show Context Actions (Alt+Enter).
pub struct Fixes {
    pub backend: Backend,
}

impl CodeActionProvider for Fixes {
    fn id(&self) -> SharedString {
        "markdown-fixes".into()
    }

    fn code_actions(
        &self,
        state: Entity<EditorState>,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::CodeAction>>> {
        let text = state.read(cx).text().to_string();
        let on = |producer: &str| crate::code::analysis::inspections::is_on_in(&self.backend, producer);
        let found = fixes(&self.backend.host.syntax(), &text, range, on);
        let action = |(title, carried): (&'static str, Carried)| lsp_types::CodeAction {
            title: tr(title).to_string(),
            kind: Some(lsp_types::CodeActionKind::QUICKFIX),
            data: serde_json::to_value(carried).ok(),
            ..Default::default()
        };
        Task::ready(Ok(found.into_iter().map(action).collect()))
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

    fn found(text: &str) -> Vec<(&'static str, String)> {
        let found = problems(&crate::edit::literals::SYNTAX, text);
        found.into_iter().map(|p| (p.producer, text[p.range].to_owned())).collect()
    }

    /// The text after the first fix at `¦`.
    fn fixed(marked: &str) -> Option<String> {
        let at = marked.find('¦').unwrap();
        let text = marked.replacen('¦', "", 1);
        let (_, carried) = fixes(&crate::edit::literals::SYNTAX, &text, at..at, |_| true).into_iter().next()?;
        let edits: Vec<_> = carried.edits.into_iter().map(|(a, b, t)| (a..b, t)).collect();
        let mut out = crate::edit::actions::splice(&text, &edits);
        out.insert(carried.select.0, '¦');
        Some(out)
    }

    #[test]
    fn what_the_host_says_of_links_is_translated() {
        crate::app::locale::set("ru");
        let shown = [
            "File \"a \"b\".md\" does not exist",
            "There is no heading \"x\" in \"план.md\"",
            "There is no heading \"x\"",
            "Change to \"docs/{name}.md\"",
        ]
        .map(|m| worded(m).unwrap());
        crate::app::locale::set("en");
        assert_eq!(
            shown,
            [
                "Файл «a \"b\".md» не существует",
                "В «план.md» нет заголовка «x»",
                "Нет заголовка «x»",
                "Заменить на «docs/{name}.md»"
            ]
        );
        assert_eq!(worded("Something else"), None);
    }

    #[test]
    fn a_heading_without_a_space_is_reported() {
        assert_eq!(
            found("##Title here\n\n> - #Б\n\n#12\n\n#️⃣ x\n\n# ok\n\ntext\n#x\n\n```\n#no\n```\n"),
            [(HEADER_SPACE, "##Title".to_owned()), (HEADER_SPACE, "#Б".to_owned())]
        );
        assert_eq!(found("---\n#a: b\n---\n"), []);
        assert_eq!(fixed("##Ti¦tle\n").as_deref(), Some("## Ti¦tle\n"));
    }

    #[test]
    fn link_definitions_that_are_unused_or_repeated_are_reported() {
        assert_eq!(
            found("[a] ![i][B  c]\n\n[a]: u\n[b c]: v\n[A]: w\n[d]: x\n[//]: # (c)\n[comment]: <> (c)\n\n[^n]: f\n"),
            [(DUPLICATE_DEFINITION, "A".to_owned()), (UNUSED_DEFINITION, "d".to_owned())]
        );
        assert_eq!(found("text\n[a]: u\n\n```\n[b]: u\n```\n"), []);
    }

    #[test]
    fn an_outdated_table_of_contents_is_reported_and_updated() {
        let text = "<!-- TOC -->\n* [A](#a)\n¦<!-- TOC -->\n\n# A\n\n## B\n";
        assert_eq!(found(&text.replace('¦', "")), [(OUTDATED_TOC, "<!-- TOC -->".to_owned())]);
        let done = fixed(text).unwrap().replace('¦', "");
        assert_eq!(done, "<!-- TOC -->\n* [A](#a)\n  * [B](#b)\n<!-- TOC -->\n\n# A\n\n## B\n");
        assert_eq!(found(&done), []);
        // A formatter marks and indents the entries another way.
        assert_eq!(found(&done.replace("* [", "- [").replace("  - ", "    - ")), []);
    }
}
