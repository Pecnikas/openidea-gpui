//! The rewrites at the caret that no language server offers, in Show Context Actions (Alt+Enter) next to the servers'
//! actions. The analysis is `ide_language`'s, one file per language; this applies it to the editor.

use crate::backend::Backend;
use crate::editor::DocView;
use crate::prompt::{Choice, Level, Prompt};
use crate::pyintent::{action, perform, stamp};
use gpui_kit::component::input::{CodeActionProvider, EditorState};
use gpui_kit::*;
use ide_core::{IdeError, IdeResult, LanguageId, Pos, RequestId};
use ide_language::{FieldOrder, FieldOrderUse, IntentionStyle};
use std::collections::HashSet;
use std::path::PathBuf;

/// The languages with rewrites of their own; Python has its own provider.
pub fn applies(language: &str) -> bool {
    matches!(language, "go" | "php" | "ruby" | "shellscript")
}

/// Asks for the rewrites of a Cargo.toml instead of a language's.
pub const CARGO: &str = "cargo";

pub struct Intentions {
    pub backend: Backend,
    pub language: LanguageId,
    pub view: WeakEntity<DocView>,
}

/// `title` in the interface language; the catalog has `'{0}'` and `'{1}'` for what a title quotes of the code.
pub fn title(title: &str) -> String {
    let whole = crate::locale::text(title);
    if *whole != *title {
        return whole.to_string();
    }
    let mut parts = title.split('\'');
    let mut source = parts.next().unwrap_or_default().to_owned();
    let mut values = Vec::new();
    while let (Some(value), Some(rest)) = (parts.next(), parts.next()) {
        source += &format!("'{{{}}}'{rest}", values.len());
        values.push(value);
    }
    if *crate::locale::text(&source) == *source {
        return title.to_owned();
    }
    let names: Vec<String> = (0..values.len()).map(|i| i.to_string()).collect();
    let named: Vec<(&str, &str)> = names.iter().map(String::as_str).zip(values).collect();
    crate::locale::messages(&source, &named)
}

/// What an action that does more than edit the text carries to `perform_code_action`.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
enum Special {
    /// Opens explainshell.com with this command.
    ExplainShell(String),
    /// Reorders the fields of the Go struct at this offset once no usage depends on their order.
    StructLayout { at: usize, stamp: u64, name: String, before: u64, after: u64 },
}

fn special(title: String, what: Special) -> lsp_types::CodeAction {
    lsp_types::CodeAction {
        title,
        kind: Some(lsp_types::CodeActionKind::REFACTOR_REWRITE),
        data: serde_json::to_value(what).ok(),
        ..Default::default()
    }
}

fn special_of(action: &lsp_types::CodeAction) -> Option<Special> {
    serde_json::from_value(action.data.clone()?).ok()
}

impl CodeActionProvider for Intentions {
    fn id(&self) -> SharedString {
        "language-intentions".into()
    }

    fn code_actions(
        &self,
        state: Entity<EditorState>,
        range: std::ops::Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::CodeAction>>> {
        let shell = self.language.0 == "shellscript";
        if !range.is_empty() && !shell {
            return Task::ready(Ok(Vec::new()));
        }
        let text = state.read(cx).text().to_string();
        let (view, backend, language) = (self.view.clone(), self.backend.clone(), self.language.clone());
        cx.spawn(async move |cx| {
            // Show Quick Fixes asks from inside the view's own update: its indent is read once that is over.
            let unit = cx.update(|cx| view.upgrade().map(|v| v.read(cx).indent.unit()));
            let Some(unit) = unit else { return Ok(Vec::new()) };
            let task = cx.update(|cx| {
                backend.call(cx, move |host, w| async move {
                    if shell {
                        let command = host.syntax().shell_command(&language, &text, range);
                        return Ok(command
                            .map(|c| special("Explain shell".into(), Special::ExplainShell(c)))
                            .into_iter()
                            .collect());
                    }
                    if language.0 == CARGO {
                        let found = ide_language::cargo_specification(&text, range.start);
                        return Ok(found.into_iter().map(|i| action(i, stamp(&text))).collect());
                    }
                    let level = host.project(&w)?.settings.effective().languages.php.language_level;
                    let style = IntentionStyle { unit, php_level: Some(level).filter(|l| !l.is_empty()) };
                    let stamp = stamp(&text);
                    let found = host.syntax().intentions(&language, &text, range.start, &style);
                    let mut actions: Vec<_> = found.into_iter().map(|i| action(i, stamp)).collect();
                    if language.0 == "go"
                        && let Some(fix) = host.syntax().go_struct_layout(&text, range.start)
                    {
                        let ide_language::StructLayout { name, before, after, .. } = fix;
                        let what = Special::StructLayout { at: range.start, stamp, name, before, after };
                        actions.push(special(String::new(), what));
                    }
                    Ok(actions)
                })
            });
            let mut found: Vec<lsp_types::CodeAction> = task.await.unwrap_or_default();
            cx.update(|_| {
                for action in &mut found {
                    action.title = match special_of(action) {
                        Some(Special::StructLayout { name, before, after, .. }) => crate::locale::messages(
                            "Update struct '{name}' layout ({before} \u{2192} {after} bytes)",
                            &[("name", &name), ("before", &before.to_string()), ("after", &after.to_string())],
                        ),
                        _ => title(&action.title),
                    };
                }
            });
            Ok(found)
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
        let Some(what) = special_of(&action) else {
            perform(state, action, window, cx);
            return Task::ready(Ok(()));
        };
        let view = self.view.clone();
        // The kit calls this inside the editor state's update.
        window.defer(cx, move |window, cx| {
            view.update(cx, |view, cx| match what {
                Special::ExplainShell(command) => explain_shell(view, command, window, cx),
                Special::StructLayout { at, stamp: asked, .. } => {
                    if stamp(&view.text(cx)) == asked {
                        update_layout(view, at, window, cx);
                    }
                }
            })
            .ok();
        });
        Task::ready(Ok(()))
    }
}

/// Asks before the command leaves the IDE, then opens its explanation in the browser.
fn explain_shell(view: &mut DocView, command: String, window: &mut Window, cx: &mut Context<DocView>) {
    let mut url = String::from("https://explainshell.com/explain?cmd=");
    for byte in command.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => url.push(byte as char),
            _ => url += &format!("%{byte:02X}"),
        }
    }
    let prompt = Prompt {
        title: crate::locale::text("Explain shell").into(),
        body: crate::locale::message("This command will be sent to explainshell.com: {command}", "command", &command),
        input: None,
        choices: vec![
            Choice::new("Open in Browser", move |_, _, cx: &mut App| cx.open_url(&url)).primary(),
            Choice::cancel(),
        ],
    };
    view.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
}

/// Where the fields' order matters: the literals that list the values of the struct declared at `start` without field
/// names, also through the types made of it (`type Points []Point`). Another order would give their values to other
/// fields, without an error where the types allow it. An error when the search is incomplete.
async fn unkeyed_literals(
    host: &ide_host::Host,
    window: &str,
    path: PathBuf,
    start: Pos,
) -> IdeResult<Vec<(PathBuf, ide_core::Range)>> {
    let incomplete = || IdeError::invalid("the usages could not be searched");
    let mut breaking = Vec::new();
    let mut seen = HashSet::new();
    let mut queue = vec![(path, start, FieldOrder::Fields)];
    while let Some((path, at, order)) = queue.pop() {
        let doc = ide_host::ops::doc::doc_open(host, window, path).await?.id;
        let found = crate::hints::references(host, window, RequestId::next(), doc, at, false).await;
        ide_host::ops::doc::doc_close(host, window, doc).await?;
        let found = found?;
        if found.incomplete.is_some() {
            return Err(incomplete());
        }
        for usage in found.locations {
            let path = usage.path.to_path_buf();
            // As the server sees it: with the unsaved changes of an open file.
            let documents = &host.project(window)?.documents;
            let text = match documents.by_path(&path) {
                Some(doc) => documents.snapshot(doc)?.text.to_string(),
                None => crate::backend::read_text(host, &path)?,
            };
            let rope = gpui_kit::component::input::Rope::from(text.as_str());
            let offset = crate::lsp::offset_of(&rope, usage.range.start);
            match host.syntax().go_field_order_use(&text, offset, &order).ok_or_else(incomplete)? {
                FieldOrderUse::None => {}
                FieldOrderUse::Breaks => breaking.push((path, usage.range)),
                FieldOrderUse::Derived(name, order) => {
                    if seen.insert((path.clone(), name, order.clone())) {
                        queue.push((path, crate::lsp::pos_at(&rope, name), order));
                    }
                }
            }
        }
    }
    breaking.sort_by_key(|(path, range)| (path.clone(), range.start.line, range.start.col));
    breaking.dedup();
    Ok(breaking)
}

/// Reorders the fields once Find Usages shows that no literal depends on their order; otherwise says why not.
fn update_layout(view: &mut DocView, at: usize, window: &mut Window, cx: &mut Context<DocView>) {
    let text = view.text(cx);
    let Some(fix) = view.backend.host.syntax().go_struct_layout(&text, at).filter(|_| !view.read_only) else { return };
    let start = crate::lsp::pos_at(view.state.read(cx).text(), fix.at);
    let (path, origin) = (view.path.clone(), (view.path.clone(), start));
    let task = view.backend.call(cx, move |host, w| async move { unkeyed_literals(&host, &w, path, start).await });
    cx.spawn_in(window, async move |this, cx| {
        let found = task.await;
        this.update_in(cx, |view, window, cx| {
            let warn = |view: &DocView, source: &str, cx: &mut Context<DocView>| {
                view.say(Level::Warning, crate::locale::message(source, "name", &fix.name), cx)
            };
            match found {
                Err(_) => warn(view, "Cannot reorder the fields of '{name}': its usages could not be searched", cx),
                Ok(literals) if !literals.is_empty() => {
                    warn(view, "Cannot reorder the fields of '{name}': it is created without field names", cx);
                    let title = crate::locale::message("References to {name}", "name", &fix.name);
                    let access = vec![None; literals.len()];
                    let intel = view.intel.clone();
                    intel.update(cx, |i, cx| i.references_classified(title, literals, Some(origin), access, cx));
                }
                // The document may have changed during the search.
                Ok(_) if view.text(cx) != text || view.read_only => {}
                Ok(_) => view.state.update(cx, |s, cx| {
                    let caret = s.cursor();
                    s.edit_atomic(&fix.edits, &[(caret..caret, false)], window, cx);
                }),
            }
        })
        .ok();
    })
    .detach();
}

#[cfg(test)]
mod tests {
    #[test]
    fn titles_are_translated_with_the_code_they_quote() {
        crate::locale::set("ru");
        let flip = super::title("Flip '<' to '>'");
        let split = super::title("Split into 2 'if' statements");
        let style = super::title("Change field name style in tags to 'camelCase'");
        crate::locale::set("en");
        assert_eq!(style, "Изменить стиль имён полей в тегах на 'camelCase'");
        assert_eq!(flip, "Поменять местами операнды: '<' на '>'");
        assert_eq!(split, "Разделить на два оператора 'if'");
        assert_eq!(super::title("Flip '<' to '>'"), "Flip '<' to '>'");
    }
}
