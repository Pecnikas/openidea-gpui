//! New Solution Folder, Rename and Remove in the Solution pane. Only the solution file changes, as one undoable edit;
//! an open editor's unsaved text is kept.

use crate::app::locale;
use crate::project::tree::solution::Place;
use crate::shell::workspace::Workspace;
use crate::ui::prompt::{Choice, Level, Prompt};
use gpui_kit::*;
use ide_core::text::{FileEdit, Range, TextEdit, WorkspaceEdit};
use ide_core::{IdeResult, Pos};
use ide_host::{Host, ops};
use ide_run::solution::folders::{self, INVALID_NAME_CHARS, NameProblem};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Operation {
    New,
    Rename,
    Remove,
}

impl Operation {
    fn failed(self) -> &'static str {
        match self {
            Operation::New => "Could not create the solution folder: {error}",
            Operation::Rename => "Could not rename the solution folder: {error}",
            Operation::Remove => "Could not remove the solution folder: {error}",
        }
    }
}

async fn read(host: &Host, window: &str, solution: &Path) -> IdeResult<String> {
    let text = ops::fs::fs_read_text(host, window, solution.to_path_buf()).await?;
    Ok(text.replace("\r\n", "\n").replace('\r', "\n"))
}

fn pos(text: &str, at: usize) -> Pos {
    let start = text[..at].rfind('\n').map_or(0, |i| i + 1);
    Pos::new(text[..start].matches('\n').count() as u32, text[start..at].encode_utf16().count() as u32)
}

pub fn run(ws: &mut Workspace, operation: Operation, place: Place, window: &mut Window, cx: &mut Context<Workspace>) {
    let solution = place.solution.clone();
    let task = ws.backend().call(cx, move |host, w| async move {
        let text = read(&host, &w, &solution).await?;
        Ok(ide_run::solution::parse(&solution, &text).folders)
    });
    cx.spawn_in(window, async move |this, cx| {
        let found = task.await;
        this.update_in(cx, |ws, window, cx| match found {
            Ok(folders) if operation == Operation::Remove => ask_remove(ws, place, &folders, window, cx),
            Ok(folders) => {
                let (parent, own) = match place.folder.split_last() {
                    Some((own, parent)) if operation == Operation::Rename => (parent, own.as_str()),
                    _ => (&place.folder[..], ""),
                };
                let siblings = folders::child_folders(&folders, parent).into_iter().filter(|name| *name != own);
                let siblings = siblings.map(str::to_owned).collect();
                ask_name(ws, operation, own.to_owned(), None, siblings, place, window, cx)
            }
            Err(e) => ws.notify(Level::Error, locale::message(operation.failed(), "error", &e.message), cx),
        })
        .ok();
    })
    .detach();
}

/// Asks for the name; a name that can't be is asked for again, with `problem` said.
#[allow(clippy::too_many_arguments)]
fn ask_name(
    ws: &mut Workspace,
    operation: Operation,
    initial: String,
    problem: Option<String>,
    siblings: Vec<String>,
    place: Place,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let (title, ok) = match operation {
        Operation::New => ("New Solution Folder", "Create"),
        _ => ("Rename Solution Folder", "Rename"),
    };
    let weak = cx.entity().downgrade();
    let chosen = Choice::new(ok, move |value, window, cx| {
        let typed = value.unwrap_or_default().trim().to_owned();
        let names: Vec<&str> = siblings.iter().map(String::as_str).collect();
        let problem = folders::name_problem(&typed, &names).map(|problem| match problem {
            NameProblem::Empty => locale::text("Enter a name").to_string(),
            NameProblem::Characters => locale::message(
                "The name can't contain any of these characters: {characters}",
                "characters",
                INVALID_NAME_CHARS,
            ),
            NameProblem::Taken => {
                locale::message("A solution folder named '{typed}' already exists here", "typed", &typed)
            }
        });
        weak.update(cx, |ws, cx| match problem {
            Some(_) => ask_name(ws, operation, typed, problem, siblings.clone(), place.clone(), window, cx),
            None if operation == Operation::Rename && place.folder.last() == Some(&typed) => {}
            None => edit(ws, operation, place.clone(), typed, cx),
        })
        .ok();
    });
    let prompt = Prompt {
        title: title.into(),
        body: problem.unwrap_or_else(|| "Name:".into()),
        input: Some(initial),
        choices: vec![chosen.primary(), Choice::cancel()],
    };
    ws.overlay().update(cx, |o, cx| o.ask(prompt, window, cx));
}

/// What is in the folder is never removed: it moves up a level.
fn ask_remove(
    ws: &mut Workspace,
    place: Place,
    folders: &[ide_run::solution::Folder],
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let Some(name) = place.folder.last() else { return };
    if let Some(conflict) = folders::move_up_conflict(folders, &place.folder) {
        const CONFLICT: &str =
            "The level above already has a solution folder named '{conflict}'. Rename one of them first.";
        return ws.notify(Level::Error, locale::message(CONFLICT, "conflict", conflict), cx);
    }
    let mut own = folders.iter().filter(|f| f.path == place.folder);
    let files = own.clone().any(|f| !f.files.is_empty());
    let filled =
        files || own.any(|f| !f.projects.is_empty()) || !folders::child_folders(folders, &place.folder).is_empty();
    if !filled {
        return edit(ws, Operation::Remove, place, String::new(), cx);
    }
    let question = if files && place.folder.len() == 1 {
        "Remove '{name}' from the solution? Its projects and folders move up a level, and its solution items are removed from the solution. No files are deleted from disk."
    } else {
        "Remove '{name}' from the solution? Its content moves up a level. No files are deleted from disk."
    };
    let prompt = |remove: Choice| Prompt {
        title: "Remove Solution Folder".into(),
        body: locale::message(question, "name", name),
        input: None,
        choices: vec![remove.primary(), Choice::cancel()],
    };
    let (weak, place) = (cx.entity().downgrade(), place.clone());
    let prompt = prompt(Choice::new("Remove", move |_, _, cx| {
        weak.update(cx, |ws, cx| edit(ws, Operation::Remove, place.clone(), String::new(), cx)).ok();
    }));
    ws.overlay().update(cx, |o, cx| o.ask(prompt, window, cx));
}

fn edit(ws: &mut Workspace, operation: Operation, place: Place, name: String, cx: &mut Context<Workspace>) {
    let Place { solution, folder } = place;
    let file = solution.clone();
    let task = ws.backend().call(cx, move |host, w| async move {
        let text = read(&host, &w, &file).await?;
        let next = match operation {
            Operation::New => folders::add_folder(&file, &text, &folder, &name),
            Operation::Rename => folders::rename_folder(&file, &text, &folder, &name),
            Operation::Remove => folders::remove_folder(&file, &text, &folder),
        }?;
        let (range, new_text) = folders::replacement(&text, &next);
        let edit = TextEdit {
            range: Range::new(pos(&text, range.start), pos(&text, range.end)),
            new_text: new_text.to_owned(),
        };
        let files = vec![FileEdit::Edit { path: file.into(), edits: vec![edit], version: None }];
        ops::lsp::apply_workspace_edit(&host, &w, WorkspaceEdit { files, ..Default::default() }).await?;
        Ok(next)
    });
    cx.spawn(async move |this, cx| {
        let done = task.await;
        this.update(cx, |ws, cx| match done {
            Ok(text) => ws.tree().clone().update(cx, |t, cx| t.reread_solution(&solution, &text, cx)),
            Err(e) => {
                let error = locale::text(&e.message);
                ws.notify(Level::Error, locale::message(operation.failed(), "error", &error), cx)
            }
        })
        .ok();
    })
    .detach();
}
