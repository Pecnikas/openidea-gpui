//! golangci-lint (new, not in upstream; GoLand's golangci-lint plugin): Run golangci-lint lints the Go module,
//! shows each issue in Problems and the editor under the source `golangci-lint`, and Alt+Enter on one
//! offers to suppress it with `//nolint:<linter>`.

use ide_core::{Diagnostic, FileEdit, Pos, Range, Severity, TextEdit, WorkspaceEdit};
use ide_lsp::types::CodeAction;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

gpui_kit::actions!(go, [RunGolangciLint]);

pub const SOURCE: &str = "golangci-lint";

pub const INSTALL: &str = "go install github.com/golangci/golangci-lint/v2/cmd/golangci-lint@latest";

/// The issues of the last run, by file: what the editor's quick fixes look up.
static ISSUES: Mutex<BTreeMap<PathBuf, Vec<Diagnostic>>> = Mutex::new(BTreeMap::new());

/// The command line that lints every package below the folder it runs in, as JSON on stdout.
pub fn args() -> Vec<String> {
    [
        "run",
        "--output.json.path=stdout",
        "--show-stats=false",
        "--max-issues-per-linter=0",
        "--max-same-issues=0",
        "./...",
    ]
    .map(str::to_owned)
    .to_vec()
}

/// The folder golangci-lint runs in for `root`: its Go module (or workspace), else the project folder.
pub fn run_dir(root: &Path) -> PathBuf {
    let found = |name: &str| root.join(name).is_file();
    if found("go.work") || found("go.mod") {
        return root.to_path_buf();
    }
    std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .find(|d| d.join("go.mod").is_file())
        .unwrap_or_else(|| root.to_path_buf())
}

fn word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '.'
}

/// UTF-16 column of byte `at` in `line`.
fn utf16(line: &str, at: usize) -> u32 {
    line[..line.floor_char_boundary(at)].encode_utf16().count() as u32
}

/// The range an issue at 1-based `line` and byte `column` marks: the expression it points into, else the line.
fn range_at(text: &str, line: u32, column: u32) -> Range {
    let row = line.saturating_sub(1);
    let src = text.lines().nth(row as usize).unwrap_or_default();
    let indent = src.len() - src.trim_start().len();
    let whole = Range::new(Pos::new(row, utf16(src, indent)), Pos::new(row, utf16(src, src.trim_end().len())));
    if column == 0 {
        return whole;
    }
    let at = src.floor_char_boundary((column as usize - 1).min(src.len()));
    let start = src[..at].char_indices().rev().take_while(|(_, c)| word(*c)).last().map_or(at, |(i, _)| i);
    let end = at + src[at..].chars().take_while(|c| word(*c)).map(char::len_utf8).sum::<usize>();
    if start == end {
        return whole;
    }
    Range::new(Pos::new(row, utf16(src, start)), Pos::new(row, utf16(src, end)))
}

/// The issues of golangci-lint's JSON report (`dir` is where it ran), by file. `read` gives a file's text.
pub fn parse(json: &str, dir: &Path, read: impl Fn(&Path) -> Option<String>) -> BTreeMap<PathBuf, Vec<Diagnostic>> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Report {
        #[serde(default)]
        issues: Option<Vec<Issue>>,
    }
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Issue {
        from_linter: String,
        text: String,
        #[serde(default)]
        severity: String,
        pos: IssuePos,
    }
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct IssuePos {
        filename: String,
        line: u32,
        #[serde(default)]
        column: u32,
    }
    let Ok(report) = serde_json::from_str::<Report>(json) else { return BTreeMap::new() };
    let mut texts: BTreeMap<PathBuf, String> = BTreeMap::new();
    let mut out: BTreeMap<PathBuf, Vec<Diagnostic>> = BTreeMap::new();
    for issue in report.issues.unwrap_or_default() {
        let path = dir.join(&issue.pos.filename);
        let text = texts.entry(path.clone()).or_insert_with(|| read(&path).unwrap_or_default());
        let severity = match issue.severity.to_ascii_lowercase().as_str() {
            "error" => Severity::Error,
            "info" => Severity::Info,
            "hint" => Severity::Hint,
            _ => Severity::Warning,
        };
        out.entry(path).or_default().push(Diagnostic {
            range: range_at(text, issue.pos.line, issue.pos.column),
            severity,
            message: issue.text,
            source: Some(SOURCE.into()),
            code: Some(issue.from_linter),
            unnecessary: false,
            deprecated: false,
            server: Some(SOURCE.into()),
        });
    }
    out
}

/// Runs golangci-lint on the Go module of `root` and reads its issues. Blocking.
pub fn run(root: &Path) -> ide_core::IdeResult<BTreeMap<PathBuf, Vec<Diagnostic>>> {
    let dir = run_dir(root);
    let out = ide_core::process::prepare(std::process::Command::new("golangci-lint").current_dir(&dir))
        .args(args())
        .output()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => {
                ide_core::IdeError::unavailable(format!("golangci-lint is not installed: {INSTALL}"))
            }
            _ => ide_core::IdeError::unavailable(format!("Cannot run golangci-lint: {e}")),
        })?;
    // 0: no issues, 1: issues found; anything else is a failure (bad config, a package that doesn't build).
    if !matches!(out.status.code(), Some(0 | 1)) {
        let text = String::from_utf8_lossy(&out.stderr);
        let first = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("it stopped with an error");
        return Err(ide_core::IdeError::invalid(format!("golangci-lint failed: {first}")));
    }
    Ok(parse(&String::from_utf8_lossy(&out.stdout), &dir, |p| std::fs::read_to_string(p).ok()))
}

/// Keeps the issues of a run for the quick fixes; the files whose issues the previous run had, for clearing.
pub fn remember(issues: &BTreeMap<PathBuf, Vec<Diagnostic>>) -> Vec<PathBuf> {
    let mut last = ISSUES.lock().unwrap_or_else(|e| e.into_inner());
    let gone = last.keys().filter(|p| !issues.contains_key(*p)).cloned().collect();
    *last = issues.clone();
    gone
}

/// The edit that adds `linter` to the `//nolint` comment of `row` (0-based) of `text`, or writes one.
fn nolint_edit(text: &str, row: u32, linter: &str) -> TextEdit {
    let line = text.lines().nth(row as usize).unwrap_or_default();
    let end = Pos::new(row, utf16(line, line.trim_end().len()));
    if let Some(at) = line.find("//nolint") {
        let rest = &line[at + "//nolint".len()..];
        let names_end = rest.find(|c: char| c.is_whitespace() || c == '/').unwrap_or(rest.len());
        let names = &rest[..names_end];
        if names.is_empty() || names.trim_start_matches(':').split(',').any(|n| n.trim() == linter) {
            // `//nolint` alone silences every linter already.
            let pos = Pos::new(row, utf16(line, at + "//nolint".len() + names_end));
            return TextEdit { range: Range::new(pos, pos), new_text: String::new() };
        }
        let pos = Pos::new(row, utf16(line, at + "//nolint".len() + names_end));
        return TextEdit { range: Range::new(pos, pos), new_text: format!(",{linter}") };
    }
    TextEdit { range: Range::new(end, end), new_text: format!(" //nolint:{linter}") }
}

/// Suppress actions for the golangci-lint issues of `path` on the lines of `range`.
pub fn suppress_actions(path: &Path, text: &str, range: Range, version: Option<i32>) -> Vec<CodeAction> {
    let issues = ISSUES.lock().unwrap_or_else(|e| e.into_inner()).get(path).cloned().unwrap_or_default();
    let mut seen = std::collections::BTreeSet::new();
    issues
        .into_iter()
        .filter(|d| d.range.start.line >= range.start.line && d.range.start.line <= range.end.line)
        .filter_map(|d| {
            let linter = d.code.clone()?;
            seen.insert((d.range.start.line, linter.clone())).then_some(())?;
            let edit = nolint_edit(text, d.range.start.line, &linter);
            Some(CodeAction {
                title: format!("Suppress '{linter}' for this line with //nolint"),
                diagnostics: vec![d],
                original_diagnostics: None,
                kind: Some("quickfix".into()),
                is_preferred: false,
                disabled_reason: None,
                edit: Some(WorkspaceEdit {
                    files: vec![FileEdit::Edit { path: path.to_path_buf().into(), edits: vec![edit], version }],
                    preconditions: Vec::new(),
                }),
                command: None,
                data: None,
                server: ide_core::ServerId(0),
            })
        })
        .collect()
}

/// The file and issue a suppress action of [`suppress_actions`] silences.
pub fn suppressing(action: &CodeAction) -> Option<(PathBuf, Diagnostic)> {
    let issue = action.diagnostics.first().filter(|d| d.source.as_deref() == Some(SOURCE))?;
    let path = action.edit.as_ref()?.files.iter().find_map(|f| match f {
        FileEdit::Edit { path, .. } => Some(path.to_path_buf()),
        _ => None,
    })?;
    Some((path, issue.clone()))
}

/// Forgets `issue` of `path` (its linter on its line); the issues of the file left.
pub fn forget(path: &Path, issue: &Diagnostic) -> (PathBuf, Vec<Diagnostic>) {
    let mut all = ISSUES.lock().unwrap_or_else(|e| e.into_inner());
    let list = all.entry(path.to_path_buf()).or_default();
    list.retain(|d| d.range.start.line != issue.range.start.line || d.code != issue.code);
    (path.to_path_buf(), list.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    const JSON: &str = r#"{"Issues":[
        {"FromLinter":"errcheck","Text":"Error return value of `errors.New` is not checked","Severity":"",
         "Pos":{"Filename":"main.go","Offset":67,"Line":2,"Column":12}},
        {"FromLinter":"staticcheck","Text":"SA4006: x","Severity":"error","Pos":{"Filename":"sub/a.go","Line":1,"Column":0}}
    ],"Report":{}}"#;

    #[test]
    fn issues_mark_the_expression_they_point_into() {
        let read = |p: &Path| {
            Some(if p.ends_with("main.go") { "package main\n\terrors.New(\"é\")\n" } else { "  var x = 1  \n" }.into())
        };
        let got = parse(JSON, Path::new("/m"), read);
        let main = &got[Path::new("/m/main.go")][0];
        assert_eq!((main.range.start, main.range.end), (Pos::new(1, 1), Pos::new(1, 11)), "errors.New");
        assert_eq!(
            (main.code.as_deref(), main.source.as_deref(), main.severity),
            (Some("errcheck"), Some(SOURCE), Severity::Warning)
        );
        let a = &got[Path::new("/m/sub/a.go")][0];
        assert_eq!((a.range.start, a.range.end, a.severity), (Pos::new(0, 2), Pos::new(0, 11), Severity::Error));
        assert!(parse("not json", Path::new("/m"), read).is_empty());
        assert!(parse(r#"{"Issues":null}"#, Path::new("/m"), read).is_empty());
    }

    #[test]
    fn nolint_comments_are_written_or_extended() {
        let text = "a()\nb() //nolint:errcheck\nc() //nolint\nd() // note\n";
        let e = nolint_edit(text, 0, "errcheck");
        assert_eq!((e.range.start, e.new_text.as_str()), (Pos::new(0, 3), " //nolint:errcheck"));
        let e = nolint_edit(text, 1, "staticcheck");
        assert_eq!((e.range.start, e.new_text.as_str()), (Pos::new(1, 21), ",staticcheck"));
        assert!(nolint_edit(text, 1, "errcheck").new_text.is_empty());
        assert!(nolint_edit(text, 2, "errcheck").new_text.is_empty());
        assert_eq!(nolint_edit(text, 3, "errcheck").new_text, " //nolint:errcheck");
    }

    #[test]
    fn suppress_actions_come_from_the_last_run() {
        let path = Path::new("/sup/main.go");
        let text = "package main\n\terrors.New(\"x\")\n";
        let issues = parse(JSON, Path::new("/sup"), |_| Some(text.into()));
        remember(&issues);
        let at = Range::new(Pos::new(1, 3), Pos::new(1, 3));
        let actions = suppress_actions(path, text, at, Some(4));
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].title, "Suppress 'errcheck' for this line with //nolint");
        assert!(suppress_actions(path, text, Range::new(Pos::new(0, 0), Pos::new(0, 0)), None).is_empty());
        assert_eq!(suppressing(&actions[0]).map(|(p, _)| p), Some(path.to_path_buf()));
        let (_, left) = forget(path, &actions[0].diagnostics[0]);
        assert!(left.is_empty());
        assert!(suppress_actions(path, text, at, None).is_empty());
        assert_eq!(remember(&BTreeMap::new()), [PathBuf::from("/sup/main.go"), PathBuf::from("/sup/sub/a.go")]);
    }
}
