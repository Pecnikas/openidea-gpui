//! `check_files`: fresh diagnostics from the language servers and the IDE's own checks right after an
//! edit, and why a file could not be checked (no server for it, not installed, crashed, misconfigured…).

use crate::formats::{Check, CheckedText};
use crate::mcp::editors::problems;
use crate::mcp::run::timeout;
use crate::mcp::tool::{Call, Output, Param, ParamType, Tool};
use ide_core::error::ErrorKind;
use ide_core::{IdeError, IdeResult, Severity};
use ide_lsp::DocumentCheck;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const DEFAULT_TIMEOUT_MS: usize = 30_000;
const MAX_FILES: usize = 20;

pub fn check_files() -> Tool {
    Tool::new(
        "check_files",
        &format!(
            "Checks files with the language servers and the IDE's own checks now and returns their problems: call it after \
changing files \
(with any tool, inside or outside the IDE). Each file is synced from disk and saved to its servers, so checks that \
run on save (rust-analyzer's cargo check) run too; then the call waits until every server answered for the current \
text and finished the work it started, up to `timeout` milliseconds (default {DEFAULT_TIMEOUT_MS}) for all files. \
Unlike get_file_problems, this is a fresh analysis, before the inspection profile's filtering of what the servers \
report. Configuration files and Markdown (JSON, YAML, TOML, XML, Dockerfile, Compose, .gitignore, nginx…) need no \
server: the IDE checks them itself, by the inspection profile.

Per file, `status` says what the problems are worth:
- checked: every server answered; `problems` is complete (empty means no problems).
- checkedByIde: the IDE checked the whole file itself, no server is needed. With `missingSchema`, the JSON Schema at \
that address could not be loaded, or is no valid schema when `schemaProblem` says why, and only the rest was \
checked. With `checkedLines`, only so many lines of a JSON \
Lines file were, as it is very long or has too many problems. Some inspections run only in the editor (Maven \
models, EditorConfig values, tables of contents): get_file_problems has those of an open file.
- tooLarge: the IDE checks files of this kind itself, but not one this long: nothing was checked.
- incomplete: some server or the IDE's own check was still analysing when the wait ended, or could not check; call \
again or raise `timeout`.
- serverUnavailable: no server could check. `servers` gives each one's `status` (missing: not installed; \
misconfigured; crashed; starting: did not finish starting) and `message`; tell the user, since the IDE has to be \
fixed (Settings › Languages & Frameworks › Language Servers), and check another way meanwhile (a build or a compiler).
- noLanguageServer: no language server is configured for this kind of file and the IDE has no check of its own for \
it: nothing was checked.
- untrusted: the file needs a language server, and those don't run in an untrusted project.
- failed: the file could not be opened (`error`).
`unsavedInEditor` is true when the file has unsaved changes in the IDE: the problems are for the editor's text, not \
the file on disk. Lines and UTF-16 columns are 1-based."
        ),
        |call| async move {
            let raw = call.str_list("filePaths")?;
            if raw.is_empty() {
                return Err(IdeError::invalid("filePaths must name at least one file"));
            }
            if raw.len() > MAX_FILES {
                return Err(IdeError::invalid(format!("at most {MAX_FILES} files at a time")));
            }
            let errors_only = call.flag("errorsOnly", true)?;
            let limit = timeout(&call, DEFAULT_TIMEOUT_MS)?;
            let mut paths = Vec::new();
            for p in raw {
                paths.push(call.resolve_readable(&p).await?);
            }
            let checks = paths.into_iter().map(|path| check_one(&call, path, limit, errors_only));
            let files = futures::future::join_all(checks).await;
            Output::json(json!({ "files": files }))
        },
    )
    .param(Param::required("filePaths", ParamType::StringList, "Files to check, relative to the project root"))
    .param(Param::optional(
        "errorsOnly",
        ParamType::Boolean,
        "Whether to return only errors (default) or warnings and hints too",
    ))
    .param(Param::optional("timeout", ParamType::Integer, "Milliseconds to wait for the servers at most"))
}

async fn check_one(call: &Call, path: PathBuf, limit: Duration, errors_only: bool) -> Value {
    let mut out = json!({ "filePath": call.display(&path) });
    if !call.is_trusted() {
        match call.project().formats.check_file(&path, call.host().syntax(), limit, &call.cancel).await {
            Some(own) => {
                report_own(&mut out, own, &DocumentCheck::default(), errors_only);
                let docs = &call.project().documents;
                if docs.by_path(&path).is_some_and(|doc| docs.is_dirty(doc).unwrap_or(false)) {
                    out["unsavedInEditor"] = true.into();
                }
            }
            None => out["status"] = "untrusted".into(),
        }
        return out;
    }
    match check(call, &path, limit).await {
        Ok((check, own, dirty, text)) => {
            let servers: Vec<Value> = check
                .servers
                .iter()
                .map(|s| {
                    let mut v = json!({ "name": s.name, "status": s.status, "checked": s.checked });
                    if let Some(m) = &s.message {
                        v["message"] = m.clone().into();
                    }
                    if s.incomplete {
                        v["incomplete"] = true.into();
                    }
                    if let Some(e) = &s.error {
                        v["error"] = e.clone().into();
                    }
                    v
                })
                .collect();
            out["status"] = file_status(&check).into();
            let wanted = check.diagnostics.iter().filter(|d| !errors_only || d.severity == Severity::Error);
            out["problems"] = problems(wanted.cloned(), &text).into();
            if let Some(own) = own {
                report_own(&mut out, own, &check, errors_only);
            }
            out["servers"] = servers.into();
            if dirty {
                out["unsavedInEditor"] = true.into();
            }
        }
        Err(e) => {
            out["status"] = "failed".into();
            out["error"] = e.message.into();
        }
    }
    out
}

/// Adds what the IDE's own check says to `out`, which has the answers of `servers`.
fn report_own(out: &mut Value, own: Check, servers: &DocumentCheck, errors_only: bool) {
    out["status"] = own_status(&own, servers).into();
    if let Some(lines) = own.checked_lines {
        out["checkedLines"] = lines.into();
    }
    if let Some(schema) = own.missing_schema {
        out["missingSchema"] = schema.url.into();
        if let Some(problem) = schema.problem {
            out["schemaProblem"] = problem.into();
        }
    }
    let wanted = own.problems.into_iter().filter(|d| !errors_only || d.severity == Severity::Error);
    let found = problems(wanted, &own.text);
    match out["problems"].as_array_mut() {
        Some(problems) => problems.extend(found),
        None => out["problems"] = found.into(),
    }
}

/// The status of a file the IDE checks itself, next to the `servers` some other tool may have for it.
fn own_status(own: &Check, servers: &DocumentCheck) -> &'static str {
    match file_status(servers) {
        "noLanguageServer" if own.too_large => "tooLarge",
        "noLanguageServer" if own.finished && own.whole => "checkedByIde",
        status if own.finished && (status == "checked" || !own.whole) => status,
        _ => "incomplete",
    }
}

fn file_status(check: &DocumentCheck) -> &'static str {
    if check.servers.is_empty() {
        "noLanguageServer"
    } else if !check.servers.iter().any(|s| s.checked) {
        "serverUnavailable"
    } else if check.servers.iter().all(|s| s.checked && !s.incomplete) {
        "checked"
    } else {
        "incomplete"
    }
}

/// The servers' check of `path`, the IDE's own, whether it has unsaved changes in the IDE, and its text.
async fn check(
    call: &Call,
    path: &std::path::Path,
    limit: Duration,
) -> IdeResult<(DocumentCheck, Option<Check>, bool, CheckedText)> {
    let project = call.project().clone();
    let (formats, p) = (project.formats.clone(), path.to_owned());
    if call.host().blocking(move || Ok(formats.reads_only_beginning(&p))).await? {
        let own = project.formats.check_file(path, call.host().syntax(), limit, &call.cancel).await;
        return Ok((DocumentCheck::default(), own, false, CheckedText::Whole(String::new())));
    }
    let docs = project.documents.clone();
    let p = path.to_owned();
    let at = Instant::now();
    // Synced now: the file watcher's reload of a change made outside the IDE may not have run.
    let (doc, changed, dirty) = call
        .host()
        .blocking(move || {
            let before = docs.by_path(&p).and_then(|d| docs.version(d).ok().map(|v| (d, v)));
            docs.on_disk_changed(std::slice::from_ref(&p));
            let doc = docs.open(&p)?.id;
            let changed = before.is_none_or(|(d, v)| d != doc || docs.version(d).is_ok_and(|now| now != v));
            Ok((doc, changed, docs.is_dirty(doc).unwrap_or(false)))
        })
        .await?;
    let (result, own) = tokio::join!(
        project.lsp.check_document(doc, changed.then_some(at), limit, &call.cancel),
        project.formats.check_file(path, call.host().syntax(), limit, &call.cancel),
    );
    // Only the problems of the servers are shown with it.
    let asked = result.as_ref().is_ok_and(|servers| !servers.diagnostics.is_empty());
    let text = asked.then(|| project.documents.text_snapshot(doc).map(|t| t.text).unwrap_or_default());
    let text = CheckedText::Whole(text.unwrap_or_default());
    let docs = project.documents.clone();
    let _ = call
        .host()
        .blocking(move || {
            docs.close(doc);
            Ok(())
        })
        .await;
    let servers = match result {
        // The servers are not told of very long files.
        Err(e) if own.is_some() && e.kind == ErrorKind::NotFound => DocumentCheck::default(),
        result => result?,
    };
    Ok((servers, own, dirty, text))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ide_core::event::ServerStatus;
    use ide_lsp::CheckedServer;

    fn server(status: ServerStatus, checked: bool, incomplete: bool) -> CheckedServer {
        CheckedServer { name: "s".into(), status, message: None, checked, incomplete, error: None }
    }

    #[test]
    fn statuses_say_whether_the_problems_are_complete() {
        let check = |servers| file_status(&DocumentCheck { diagnostics: Vec::new(), servers });
        assert_eq!(check(vec![]), "noLanguageServer");
        assert_eq!(check(vec![server(ServerStatus::Missing, false, false)]), "serverUnavailable");
        assert_eq!(check(vec![server(ServerStatus::Ready, true, false)]), "checked");
        assert_eq!(check(vec![server(ServerStatus::Busy, true, true)]), "incomplete");
        assert_eq!(
            check(vec![server(ServerStatus::Ready, true, false), server(ServerStatus::Crashed, false, false)]),
            "incomplete"
        );
    }
}
