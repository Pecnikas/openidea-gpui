//! The iOS Tools window: fastlane lanes, pods and Swift packages as the project's files say, and which of them have
//! newer versions, which only the tools know.

use crate::Host;
use ide_command::command;
use ide_core::cli_process::{CliTool, Decoding};
use ide_core::{IdeError, IdeResult, IpcPath, Pos, Range, RequestId};
use ide_language::apple::pods::Outdated;
use ide_language::apple::uitest;
use ide_run::ios::{IosTools, packages_outdated_command, pods_outdated_command};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Both tools fetch the newest index or repositories first.
const OUTDATED_TIMEOUT: Duration = Duration::from_secs(300);

/// The lines of a failed command that say why, at most.
const ERROR_LINES: usize = 3;

/// What the files of the project say. Nothing is run.
#[command(trust = always)]
pub async fn ios_tools(host: &Host, window: &str) -> IdeResult<IosTools> {
    let root = host.project(window)?.root.clone();
    host.blocking(move || Ok(ide_run::ios::scan(&root))).await
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PackageKind {
    Pods,
    Swift,
}

/// The pods (`pod outdated`) or Swift packages (`swift package update --dry-run`) of the project in `dir` that have a
/// newer version. Both commands run the project's own manifest.
#[command(trust = trusted)]
pub async fn ios_outdated(
    host: &Host,
    window: &str,
    dir: PathBuf,
    kind: PackageKind,
    request: RequestId,
) -> IdeResult<Vec<Outdated>> {
    host.require_trust(window)?;
    let root = host.project(window)?.root.clone();
    if !dir.starts_with(&root) {
        return Err(IdeError::invalid("The folder is outside the project"));
    }
    let cancel = host.begin_project_request(window, request);
    let result = host
        .blocking(move || {
            let (tool, (program, args)) = match kind {
                PackageKind::Pods => {
                    ("CocoaPods", pods_outdated_command(ide_run::ios::bundled(&dir, &root, "cocoapods")))
                }
                PackageKind::Swift => ("swift", packages_outdated_command()),
            };
            let output = run(tool, &program, &args, &dir, &cancel)?;
            Ok(match kind {
                PackageKind::Pods => ide_language::apple::pods::parse_outdated(&output),
                PackageKind::Swift => ide_language::apple::spm::parse_dry_run(&output),
            })
        })
        .await;
    host.end_request(request);
    result
}

fn run(
    tool: &'static str,
    program: &str,
    args: &[String],
    dir: &Path,
    cancel: &ide_core::CancellationToken,
) -> IdeResult<String> {
    let mut command = std::process::Command::new(program);
    command.args(args).current_dir(dir);
    let output = CliTool::new(tool, Decoding::ToolOutput).run(command, OUTDATED_TIMEOUT, Some(cancel))?;
    if output.success {
        return Ok(output.stdout);
    }
    let all = format!("{}\n{}", output.stdout, output.stderr);
    Err(IdeError::internal(why(&all)))
}

/// CocoaPods marks what went wrong with `[!]`, SwiftPM with `error:`; else the last lines say it.
fn why(output: &str) -> String {
    let plain = ide_core::output_encoding::strip_ansi(output);
    let lines: Vec<&str> = plain.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let marked: Vec<&str> = lines.iter().copied().filter(|l| l.starts_with("[!]") || l.starts_with("error:")).collect();
    let last = &lines[lines.len().saturating_sub(ERROR_LINES)..];
    let chosen = if marked.is_empty() { last } else { &marked[..marked.len().min(ERROR_LINES)] };
    chosen.join("\n")
}

/// Sources above this are generated.
const MAX_SOURCE: u64 = 1024 * 1024;

/// An accessibility identifier and where it is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentifierPlace {
    pub name: String,
    pub path: IpcPath,
    pub range: Range,
}

/// The accessibility identifiers of the project: those `declared` by the app's code, storyboards and xibs, or those its
/// UI tests look elements up by. Files with unsaved text count as they are in the editor.
#[command(trust = always)]
pub async fn ios_identifiers(host: &Host, window: &str, declared: bool) -> IdeResult<Vec<IdentifierPlace>> {
    let project = host.project(window)?;
    host.blocking(move || {
        let is = |path: &Path, all: &[&str]| path.extension().is_some_and(|e| all.iter().any(|own| e == *own));
        let wanted = |path: &Path| is(path, &["swift", "m", "mm"]) || declared && is(path, &["storyboard", "xib"]);
        // What a file with an identifier has at least.
        let word = if declared { "ccessibility" } else { "XCUI" };
        let read = |path: &Path| {
            project.documents.text_of(path).or_else(|| {
                std::fs::metadata(path).ok().filter(|m| m.len() <= MAX_SOURCE)?;
                std::fs::read_to_string(path).ok()
            })
        };
        let mut out = Vec::new();
        for path in project.index.files_where(wanted, usize::MAX) {
            let Some(text) = read(&path).filter(|t| t.contains(word)) else { continue };
            let found = match (declared, is(&path, &["storyboard", "xib"])) {
                (true, true) => uitest::declared_in_xml(&text),
                (true, false) => uitest::declared(&text),
                (false, _) => uitest::used(&text),
            };
            out.extend(found.into_iter().map(|i| IdentifierPlace {
                range: Range { start: pos_of(&text, i.span.start), end: pos_of(&text, i.span.end) },
                name: i.name,
                path: path.clone().into(),
            }));
        }
        Ok(out)
    })
    .await
}

fn pos_of(text: &str, offset: usize) -> Pos {
    let before = &text[..offset];
    let line = before.rfind('\n').map_or(0, |i| i + 1);
    Pos::new(before.matches('\n').count() as u32, before[line..].encode_utf16().count() as u32)
}

/// A file that a test attached to its results.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestAttachment {
    /// `test://…`, as the results name the test.
    pub test: String,
    pub name: String,
    pub file: PathBuf,
}

/// Exporting a long recording takes its time.
const EXPORT_TIMEOUT: Duration = Duration::from_secs(120);

/// Exports what the tests of an `xcodebuild test` result bundle attached: screenshots, recordings, files. They replace
/// those of the run before.
#[command(trust = trusted)]
pub async fn ios_test_attachments(host: &Host, window: &str, bundle: PathBuf) -> IdeResult<Vec<TestAttachment>> {
    host.require_trust(window)?;
    if bundle.extension().is_none_or(|e| e != "xcresult") {
        return Err(IdeError::invalid("Not an Xcode result bundle"));
    }
    let project = host.project(window)?;
    let (root, dir) = (project.root.clone(), project.cache_dir.join("xcode-attachments"));
    host.blocking(move || {
        if dir.exists() {
            std::fs::remove_dir_all(&dir)?;
        }
        std::fs::create_dir_all(&dir)?;
        let mut command = std::process::Command::new("xcrun");
        command.args(["xcresulttool", "export", "attachments", "--path"]).arg(&bundle).arg("--output-path").arg(&dir);
        // The project's Xcode reads the bundle its `xcodebuild` wrote.
        command.current_dir(&root);
        let output = CliTool::new("xcresulttool", Decoding::Utf8Lossy).run(command, EXPORT_TIMEOUT, None)?;
        if !output.success {
            return Err(IdeError::internal(why(&output.stderr)));
        }
        let manifest = std::fs::read_to_string(dir.join("manifest.json"))?;
        Ok(attachments(&manifest, &dir))
    })
    .await
}

/// The attachments that `manifest.json` lists of the files in `dir`.
fn attachments(manifest: &str, dir: &Path) -> Vec<TestAttachment> {
    let tests: Vec<serde_json::Value> = serde_json::from_str(manifest).unwrap_or_default();
    let of_test = |test: &serde_json::Value| {
        let url = test["testIdentifierURL"].as_str().unwrap_or_default().to_owned();
        let files = test["attachments"].as_array().cloned().unwrap_or_default();
        files.into_iter().filter_map(move |a| {
            let file = a["exportedFileName"].as_str().filter(|f| !f.is_empty() && !f.contains(['/', '\\']))?;
            let name = a["suggestedHumanReadableName"].as_str().unwrap_or(file).to_owned();
            Some(TestAttachment { test: url.clone(), name, file: dir.join(file) })
        })
    };
    tests.iter().flat_map(of_test).collect()
}

ide_command::domain!(ios_tools: ios_tools, ios_outdated, ios_identifiers, ios_test_attachments);

#[cfg(test)]
mod tests {
    use super::why;

    #[test]
    fn attachments_are_read_from_the_manifest() {
        let manifest = r#"[{"testIdentifier":"LoginTests/testLogin()","testIdentifierURL":"test://com.apple.xcode/Shop/ShopUITests/LoginTests/testLogin",
            "attachments":[{"exportedFileName":"1.png","suggestedHumanReadableName":"Login.png","isAssociatedWithFailure":true},{"exportedFileName":"../x"}]}]"#;
        let found = super::attachments(manifest, std::path::Path::new("/d"));
        assert_eq!(found.len(), 1, "a name that leaves the folder is none");
        assert_eq!((found[0].name.as_str(), found[0].file.as_path()), ("Login.png", std::path::Path::new("/d/1.png")));
        assert!(super::attachments("no json", std::path::Path::new("/d")).is_empty());
    }

    #[test]
    fn a_failure_says_what_the_tool_marked() {
        assert_eq!(why("Updating\n\u{1b}[31m[!] No `Podfile.lock' found\u{1b}[0m\n\n"), "[!] No `Podfile.lock' found");
        assert_eq!(why("a\nb\nc\nd\n"), "b\nc\nd");
        assert_eq!(why(""), "");
    }
}
