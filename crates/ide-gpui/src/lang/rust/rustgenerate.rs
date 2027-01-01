//! Generate (Alt+Insert) on a Rust struct with named fields, on one of its fields or in an inherent impl of it: the
//! getters, mutable getters and setters rust-analyzer writes, for the fields chosen in a list, and its constructor.
//! They go into the impl Generate was invoked in.

use crate::edit::actions::{Out, Sel};
use crate::edit::editor::DocView;
use crate::ui::prompt::Level;
use gpui_kit::component::input::Rope;
use gpui_kit::*;
use ide_core::{DocId, IdeResult, text::FileEdit};
use ide_host::{Host, ops};
use ide_language::{RustField, RustStruct};
use ide_lsp::types::CodeAction;
use std::ops::Range;

const KIND: &str = "source.generate.rust";
const NEW: &str = "Generate `new`";

struct Accessor {
    assist: &'static str,
    title: &'static str,
    method: fn(&str) -> String,
}

const ACCESSORS: [Accessor; 3] = [
    Accessor {
        assist: "Generate a getter method",
        title: "Choose Fields to Generate Getters For",
        method: |name| name.to_owned(),
    },
    Accessor {
        assist: "Generate a mut getter method",
        title: "Choose Fields to Generate Getters For",
        method: |name| format!("{name}_mut"),
    },
    Accessor {
        assist: "Generate a setter method",
        title: "Choose Fields to Generate Setters For",
        method: |name| format!("set_{name}"),
    },
];

/// The server's action for a run of adjacent fields; none for the constructor, which is about them all.
#[derive(Clone)]
struct Request {
    action: CodeAction,
    fields: Range<usize>,
}

/// A row of Generate with what it asks the server for.
#[derive(Clone)]
pub struct Offer {
    title: &'static str,
    requests: Vec<Request>,
}

/// The struct Generate was invoked on and the rows of its own.
#[derive(Clone)]
pub struct Plan {
    text: String,
    item: RustStruct,
    offers: Vec<Offer>,
}

fn bare(field: &RustField) -> &str {
    field.name.trim_start_matches("r#")
}

/// The fields without the method of `accessor`.
fn available(item: &RustStruct, accessor: &Accessor) -> Vec<usize> {
    let lacks = |i: &usize| !item.taken.contains(&(accessor.method)(bare(&item.fields[*i])));
    (0..item.fields.len()).filter(lacks).collect()
}

/// `indices` as runs of adjacent ones.
fn runs(indices: &[usize]) -> Vec<Range<usize>> {
    let mut runs: Vec<Range<usize>> = Vec::new();
    for &i in indices {
        match runs.last_mut() {
            Some(run) if run.end == i => run.end += 1,
            _ => runs.push(i..i + 1),
        }
    }
    runs
}

fn range(text: &str, at: &Range<usize>) -> ide_core::Range {
    let rope = Rope::from(text);
    ide_core::Range::new(crate::code::lsp::pos_at(&rope, at.start), crate::code::lsp::pos_at(&rope, at.end))
}

/// Takes what is about the fields of `item` out of `actions`, the server's answer for the whole struct.
pub async fn plan(
    host: &Host,
    window: &str,
    doc: DocId,
    text: String,
    item: RustStruct,
    actions: &mut Vec<CodeAction>,
) -> IdeResult<Plan> {
    let mut offers = Vec::new();
    for accessor in &ACCESSORS {
        let batch = actions.iter().position(|a| a.title == accessor.assist).map(|i| actions.remove(i));
        let batch = batch.filter(|a| a.disabled_reason.is_none());
        let free = available(&item, accessor);
        if free.is_empty() {
            continue;
        }
        let mut requests = Vec::new();
        match batch {
            Some(action) => requests.push(Request { action, fields: 0..item.fields.len() }),
            // rust-analyzer leaves the assist out when its first impl has one of the methods: ask for the others.
            None if free.len() < item.fields.len() => {
                for run in runs(&free) {
                    let at = item.fields[run.start].range.start..item.fields[run.end - 1].range.end;
                    let offered = ops::lsp::lsp_code_actions(host, window, doc, range(&text, &at), Vec::new()).await?;
                    let found = offered.into_iter().find(|a| a.title == accessor.assist && a.disabled_reason.is_none());
                    requests.extend(found.map(|action| Request { action, fields: run }));
                }
            }
            None => {}
        }
        if !requests.is_empty() {
            offers.push(Offer { title: accessor.assist, requests });
        }
    }
    let new = actions.iter().position(|a| a.title == NEW);
    if let Some(i) = new.filter(|_| item.target.is_some() || item.taken.contains("new")) {
        let action = actions.remove(i);
        if !item.taken.contains("new") {
            offers.push(Offer { title: NEW, requests: vec![Request { action, fields: 0..0 }] });
        }
    }
    Ok(Plan { text, item, offers })
}

pub fn entries(plan: &Plan) -> Vec<lsp_types::CodeAction> {
    let row =
        |o: &Offer| lsp_types::CodeAction { title: o.title.to_owned(), kind: Some(KIND.into()), ..Default::default() };
    plan.offers.iter().map(row).collect()
}

pub fn is_entry(action: &lsp_types::CodeAction) -> bool {
    action.kind.as_ref().is_some_and(|k| k.as_str() == KIND)
}

/// What the server writes for one request: its edit and the functions in that, those of the chosen fields apart.
struct Written {
    range: ide_core::Range,
    code: String,
    around: Range<usize>,
    functions: Vec<String>,
}

async fn write(
    host: &Host,
    window: &str,
    doc: DocId,
    request: Request,
    chosen: Option<&[usize]>,
) -> IdeResult<Option<Written>> {
    let action = ops::lsp::lsp_resolve_code_action(host, window, doc, request.action).await?;
    let files = action.edit.filter(|_| action.command.is_none()).map(|e| e.files).unwrap_or_default();
    let Ok([FileEdit::Edit { edits, .. }]) = <[FileEdit; 1]>::try_from(files) else { return Ok(None) };
    let Ok([edit]) = <[ide_core::TextEdit; 1]>::try_from(edits) else { return Ok(None) };
    let functions = host.syntax().rust_functions(&edit.new_text);
    let (Some(first), Some(last)) = (functions.first(), functions.last()) else { return Ok(None) };
    let around = first.start..last.end;
    if functions.len() != request.fields.len().max(1) {
        return Ok(None);
    }
    let wanted = |i: usize| chosen.is_none_or(|c| c.contains(&(request.fields.start + i)));
    let kept = functions.iter().enumerate().filter(|(i, _)| wanted(*i));
    let functions = kept.map(|(_, r)| edit.new_text[r.clone()].to_owned()).collect();
    Ok(Some(Written { range: edit.range, code: edit.new_text, around, functions }))
}

/// Runs the row `title` of `plan`.
pub fn run(view: &mut DocView, plan: Plan, title: &str, window: &mut Window, cx: &mut Context<DocView>) {
    if view.read_only {
        return view.say(Level::Info, "Cannot modify a read-only file".into(), cx);
    }
    if view.state.read(cx).text() != &Rope::from(plan.text.as_str()) {
        return;
    }
    let Some(offer) = plan.offers.iter().find(|o| o.title == title).cloned() else { return };
    let Some(accessor) = ACCESSORS.iter().find(|a| a.assist == title) else {
        return generate(view, plan, offer.requests, None, window, cx);
    };
    let covered = |i: &usize| offer.requests.iter().any(|r| r.fields.contains(i));
    let free: Vec<usize> = available(&plan.item, accessor).into_iter().filter(covered).collect();
    let rows = free.iter().map(|i| (plan.item.fields[*i].name.clone(), plan.item.fields[*i].ty.clone())).collect();
    let title = crate::app::locale::text(accessor.title).to_string().into();
    let done = move |view: &mut DocView, picked: Vec<usize>, window: &mut Window, cx: &mut Context<DocView>| {
        let chosen: Vec<usize> = picked.into_iter().map(|i| free[i]).collect();
        let mut requests = offer.requests;
        requests.retain(|r| chosen.iter().any(|i| r.fields.contains(i)));
        generate(view, plan, requests, Some(chosen), window, cx);
    };
    crate::code::refactor::fieldchooser::open(view, title, rows, (true, true), done, window, cx);
}

fn generate(
    view: &mut DocView,
    plan: Plan,
    requests: Vec<Request>,
    chosen: Option<Vec<usize>>,
    window: &mut Window,
    cx: &mut Context<DocView>,
) {
    view.ask(
        move |host, w, _, doc, _| async move {
            let mut written = Vec::new();
            for request in requests {
                match write(&host, &w, doc, request, chosen.as_deref()).await? {
                    Some(one) => written.push(one),
                    None => return Ok(Vec::new()),
                }
            }
            Ok(written)
        },
        move |view, written, window, cx| {
            let text = Rope::from(plan.text.as_str());
            if view.state.read(cx).text() != &text {
                return;
            }
            let Some(first) = written.first() else {
                return view.say(Level::Info, crate::app::locale::text("Nothing to generate here").to_string(), cx);
            };
            let functions: Vec<String> = written.iter().flat_map(|w| w.functions.clone()).collect();
            let (range, new) = match &plan.item.target {
                Some(target) => target.insertion(&functions, &view.indent.unit()),
                None => {
                    let (before, after) = (&first.code[..first.around.start], &first.code[first.around.end..]);
                    let indent = &before[before.trim_end_matches([' ', '\t']).len()..];
                    let at = crate::code::lsp::offset_of(&text, first.range.start)
                        ..crate::code::lsp::offset_of(&text, first.range.end);
                    (at, format!("{before}{}{after}", functions.join(&format!("\n\n{indent}"))))
                }
            };
            let caret = range.start + functions.first().and_then(|f| new.find(f.as_str())).unwrap_or(0);
            view.state.update(cx, |s, cx| {
                crate::edit::actions::apply(
                    s,
                    Out { edits: vec![(range, new)], sels: vec![Sel::caret(caret)] },
                    window,
                    cx,
                );
            });
        },
        window,
        cx,
    );
}

#[cfg(test)]
mod tests {
    #[test]
    fn adjacent_fields_are_asked_about_together() {
        assert_eq!(super::runs(&[0, 1, 3, 5, 6]), [0..2, 3..4, 5..7]);
        assert!(super::runs(&[]).is_empty());
    }
}
