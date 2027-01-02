use super::page::{OFFSET, Page};
use super::reports::Reports;
use super::search::{PathScope, paths_param};
use super::tool::{Call, Output, Param, ParamType, Tool};
use crate::formats::{Check, CheckedText};
use ide_core::{Diagnostic, IdeError, IdeResult, Severity};
use serde_json::{Map, Value, json};
use std::time::Duration;

/// Problems `get_project_problems` lists by default.
const PROBLEMS_LIMIT: usize = 100;
/// How long `get_file_problems` waits for the IDE's own check, which may load a schema.
const OWN_CHECK_LIMIT: Duration = Duration::from_secs(20);
/// How long `get_file_problems` waits for a window to look at a file that no editor shows. The window itself gives up
/// on slow checks sooner.
const WINDOW_CHECK_LIMIT: Duration = Duration::from_secs(20);
/// How long a tool waits for the first report of a window that just opened.
const FIRST_REPORT_LIMIT: Duration = Duration::from_secs(5);

pub fn tools() -> Vec<Tool> {
    vec![
        Tool::new(
            "get_all_open_file_paths",
            "Returns active editor's and other open editors' file paths relative to the project root.

Use this tool to explore current open editors.",
            open_editors,
        )
        .param(paths_param()),
        Tool::new(
            "get_current_file",
            "Returns the focused editor's file and selection. When an agent tab is active, uses the last active text tab in the same window if still open.
`visible` is true when the file's tab is shown and false when that last text tab is returned instead.
Selection lines and UTF-16 columns are 1-based, end exclusive.
Selected text is limited to 65536 UTF-16 units.",
            current_file,
        ),
        Tool::new(
            "get_file_problems",
            "Returns the problems for a file as reported by the IDE's Problems view, including language servers
and inspections after profile filtering. A file that is not open is looked at without showing it.
Configuration files and Markdown, which the IDE checks without a language server, are checked now; `incomplete` is true when that check did not finish in time, `tooLarge` when the file is too long for it,
and `checkedLines` tells how many lines of a JSON Lines file were checked when it was not all of them.
Lines and UTF-16 columns are 1-based.",
            file_problems,
        )
        .param(Param::required("filePath", ParamType::String, "Path relative to the project root"))
        .param(Param::optional(
            "errorsOnly",
            ParamType::Boolean,
            "Whether to include only errors or include both errors and warnings",
        )),
        Tool::new(
            "get_project_problems",
            "Returns the project's problems as reported by the IDE's Problems view, including language servers
and inspections after profile filtering. This reflects what the Problems view shows, rather than a fresh analysis:
many checks only cover files open in the editor, so use check_files for the files you changed.
Lines and UTF-16 columns are 1-based.",
            project_problems,
        )
        .param(Param::optional("errorsOnly", ParamType::Boolean, "Only errors (default) or warnings too"))
        .param(paths_param())
        .param(Param::optional("limit", ParamType::Integer, "Problems to return at most (default 100)"))
        .param(Param::optional("offset", ParamType::Integer, OFFSET)),
    ]
}

/// [`Call::needs_window`] for the Problems view, which `check_files` stands in for.
async fn problems_reported_by_a_window(call: &Call) -> IdeResult<()> {
    let reported = match call.needs_window().await {
        Ok(()) => first_report(call, "problems", Reports::problems_reported).await,
        refused => refused,
    };
    reported.map_err(|mut error| {
        error.message.push_str(" Or use check_files for diagnostics.");
        error
    })
}

/// Waits for what a window that just opened tells soon after: until then an empty snapshot means
/// "not known", not "none".
async fn first_report(call: &Call, what: &str, reported: fn(&Reports, &str) -> bool) -> IdeResult<()> {
    let deadline = tokio::time::Instant::now() + FIRST_REPORT_LIMIT;
    // A window that stopped answering (its remote client left) tells nothing more.
    while call.has_window() && !reported(&call.host.mcp_reports, call.window()) {
        if tokio::time::Instant::now() >= deadline {
            return Err(IdeError::unavailable(format!(
                "the window of {} has not reported its {what} yet; retry in a few seconds.",
                call.root().display()
            )));
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(25)) => {}
            _ = call.cancel.cancelled() => return Err(IdeError::cancelled()),
        }
    }
    Ok(())
}

async fn open_editors(call: Call) -> IdeResult<Output> {
    call.needs_window().await?;
    first_report(&call, "open editors", Reports::editors_reported).await?;
    let paths = PathScope::of(&call)?;
    let windows = call.host.mcp_windows(call.window_root());
    let open = call.host.mcp_reports.editors(&windows);
    let active = call.host.mcp_reports.focused(call.window()).filter(|e| paths.matches_path(&e.path.0));
    Output::json(json!({
        "activeFilePath": active.map(|e| call.display(&e.path.0)),
        "openFiles": open.iter().filter(|p| paths.matches_path(p)).map(|p| call.display(p)).collect::<Vec<_>>(),
    }))
}

async fn current_file(call: Call) -> IdeResult<Output> {
    call.needs_window().await?;
    first_report(&call, "open editors", Reports::editors_reported).await?;
    let editor = call.host.mcp_reports.current(call.window());
    Output::json(match editor {
        None => json!({}),
        Some(e) => json!({
            "filePath": call.display(&e.path.0), "visible": !e.agent_fallback, "selectedText": e.selected_text,
            "selection": {
                "startLine": e.selection.start.line + 1, "startColumn": e.selection.start.col + 1,
                "endLine": e.selection.end.line + 1, "endColumn": e.selection.end.col + 1,
            },
        }),
    })
}

/// The problems in `text` as the tools list them.
pub(super) fn problems(items: impl IntoIterator<Item = Diagnostic>, text: &CheckedText) -> Vec<Value> {
    let whole: Vec<&str> = match text {
        CheckedText::Whole(text) => text.lines().collect(),
        CheckedText::Lines(_) => Vec::new(),
    };
    let line = |d: &Diagnostic| match text {
        CheckedText::Whole(_) => whole.get(d.range.start.line as usize).copied(),
        CheckedText::Lines(lines) => lines.get(&d.range.start.line).map(String::as_str),
    };
    items.into_iter().map(|d| (line(&d).unwrap_or_default(), d)).map(|(line, d)| problem(d, line)).collect()
}

fn problem(d: Diagnostic, line: &str) -> Value {
    let col = d.range.start.col as usize;
    let line = super::search::snippet(line, col, col);
    json!({
        "severity": d.severity, "description": d.message,
        "lineContent": line,
        "line": d.range.start.line + 1, "column": d.range.start.col + 1, "source": d.source, "code": d.code,
    })
}

async fn file_problems(call: Call) -> IdeResult<Output> {
    problems_reported_by_a_window(&call).await?;
    let path = call.resolve_readable(&call.str("filePath")?).await?;
    let errors_only = call.flag("errorsOnly", true)?;
    let windows = call.host.mcp_windows(call.window_root());
    let mut items: Vec<Diagnostic> = match found_by_window(&call, &path, &windows).await? {
        Some(found) => found,
        None => {
            let files = call.host.mcp_reports.problems(&windows);
            files.into_iter().filter(|f| f.path.0 == path).flat_map(|f| f.items).collect()
        }
    };
    // The file watcher's reload of a change made outside the IDE may not have run.
    let (project, file) = (call.project.clone(), path.clone());
    let sync = move || {
        if project.documents.by_path(&file).is_some() {
            project.documents.on_disk_changed(&[file]);
        }
        Ok(())
    };
    call.host.blocking(sync).await?;
    let own = call.project.formats.check_file(&path, call.host.syntax(), OWN_CHECK_LIMIT, &call.cancel).await;
    let too_large = own.as_ref().is_some_and(|own| own.too_large);
    let checked_lines = own.as_ref().and_then(|own| own.checked_lines);
    let incomplete = own.as_ref().is_some_and(|own| !own.finished && !own.too_large);
    let text = match own {
        Some(own) => {
            if own.finished {
                items = with_fresh(items, &own);
            }
            with_lines_of(&call, &path, own.text, &items)
        }
        None => {
            let (project, file) = (call.project.clone(), path.clone());
            CheckedText::Whole(call.host.blocking(move || project.text_of(&file)).await.unwrap_or_default())
        }
    };
    let wanted = items.into_iter().filter(|d| !errors_only || d.severity == Severity::Error);
    let errors = problems(wanted, &text);
    let mut out = json!({"filePath": call.display(&path), "errors": errors});
    if incomplete {
        out["incomplete"] = true.into();
    }
    if let Some(lines) = checked_lines {
        out["checkedLines"] = lines.into();
    }
    if too_large {
        out["tooLarge"] = true.into();
    }
    Output::json(out)
}

/// What the checks that run in a window find in a file that no editor shows; `None` for an open file, whose problems
/// are reported already, and when the window does not say.
async fn found_by_window(
    call: &Call,
    path: &std::path::Path,
    windows: &[String],
) -> IdeResult<Option<Vec<Diagnostic>>> {
    if call.host.mcp_reports.editors(windows).iter().any(|open| open == path) {
        return Ok(None);
    }
    let request = ide_core::event::McpUiRequest::FileProblems { path: path.to_path_buf().into() };
    let answer = tokio::select! {
        answer = tokio::time::timeout(WINDOW_CHECK_LIMIT, call.ask_value(request)) => answer,
        _ = call.cancel.cancelled() => return Err(IdeError::cancelled()),
    };
    Ok(match answer {
        Ok(Ok(Some(found))) => serde_json::from_str(&found).ok(),
        _ => None,
    })
}

/// `text` with the lines that only problems of others are in, a server's for one.
fn with_lines_of(call: &Call, path: &std::path::Path, mut text: CheckedText, items: &[Diagnostic]) -> CheckedText {
    let documents = &call.project.documents;
    if let CheckedText::Lines(lines) = &mut text
        && let Some(doc) = documents.by_path(path)
    {
        for line in items.iter().map(|d| d.range.start.line) {
            lines.entry(line).or_insert_with(|| documents.line(doc, line).ok().flatten().unwrap_or_default());
        }
    }
    text
}

/// What the window `reported`, with the problems of the IDE's own check as they are now: the window hears of them a
/// little later, and only of files it shows.
fn with_fresh(mut items: Vec<Diagnostic>, own: &Check) -> Vec<Diagnostic> {
    items.retain(|d| !own.replaces(d));
    items.extend(own.problems.iter().cloned());
    items.sort_by_key(|d| (d.range.start, d.range.end));
    items
}

async fn project_problems(call: Call) -> IdeResult<Output> {
    problems_reported_by_a_window(&call).await?;
    let page = Page::of(&call, PROBLEMS_LIMIT)?;
    let errors_only = call.flag("errorsOnly", true)?;
    let paths = PathScope::of(&call)?;
    let files = call.host.mcp_reports.problems(&call.host.mcp_windows(call.window_root()));
    let problems: Vec<(String, Value)> = files
        .into_iter()
        .filter(|f| paths.matches_path(&f.path.0))
        .flat_map(|f| {
            let path = call.display(&f.path.0);
            let wanted = f.items.into_iter().filter(|d| !errors_only || d.severity == Severity::Error);
            wanted.map(move |d| (path.clone(), problem(d, "")))
        })
        .collect();
    let mut out = Map::new();
    let mut files: Vec<Value> = Vec::new();
    for (path, problem) in page.take(problems, &mut out) {
        match files.last_mut() {
            Some(file) if file["filePath"] == path.as_str() => {
                file["problems"].as_array_mut().expect("built as an array").push(problem)
            }
            _ => files.push(json!({ "filePath": path, "problems": [problem] })),
        }
    }
    out.insert("files".into(), files.into());
    Output::json(Value::Object(out))
}
