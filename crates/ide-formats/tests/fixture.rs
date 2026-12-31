//! `fixtures/docker-app`: the project is sound, and `broken/` shows what is reported.

use ide_formats::{Context, DiskFiles, File, Files, Format, Project, Severity};
use std::path::{Path, PathBuf};

fn problems(path: &str) -> Vec<String> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/docker-app");
    let files = DiskFiles { root };
    let text = files.read(path).unwrap();
    let language = match path.rsplit('/').next().unwrap() {
        "Dockerfile" => "dockerfile",
        "compose.yaml" => "yaml",
        "CODEOWNERS" => "codeowners",
        _ => "ignore",
    };
    let format = Format::of(language, Path::new(path)).unwrap();
    let project = Project { files: &files, path, contexts: &[] };
    let file = File { format, path: Path::new(path), text: &text };
    let found = ide_formats::check(file, &Context { project: Some(project), ..Context::NONE });
    let line = |at: usize| text[..at].matches('\n').count() + 1;
    let sign = |s| match s {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Hint => "hint",
    };
    found.into_iter().map(|p| format!("{} {} {}", line(p.span.start), sign(p.severity), p.message)).collect()
}

#[test]
fn the_project_is_sound() {
    assert_eq!(
        problems("Dockerfile"),
        ["12 warning Add `ARG TARGETARCH` to this stage: without it the variable is empty"]
    );
    for file in ["compose.yaml", ".dockerignore", "CODEOWNERS"] {
        assert_eq!(problems(file), Vec::<String>::new(), "{file}");
    }
}

#[test]
fn the_broken_folder_is_wrong_everywhere() {
    let lines = |file: &str| {
        let found = problems(&format!("broken/{file}")).into_iter();
        found.map(|p| p.split_whitespace().next().unwrap().parse().unwrap()).collect::<Vec<u32>>()
    };
    assert_eq!(lines("Dockerfile"), [2, 4, 5, 5, 6, 7]);
    assert_eq!(lines(".dockerignore"), [2]);
    assert_eq!(lines(".gitignore"), [2, 4, 5]);
    assert_eq!(lines("CODEOWNERS"), [1, 2, 2]);
    assert_eq!(lines("compose.yaml"), [5, 6, 6, 8, 10, 12, 13]);
}
