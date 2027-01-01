//! Checks the GitHub workflows, actions and GitLab CI files of repositories:
//! `cargo run --release -p ide-formats --example ci -- <repository>…`. Prints `file:line: message` for each problem.

use ide_formats::DiskFiles;
use ide_formats::ci::{github, gitlab};
use std::path::{Path, PathBuf};

fn main() {
    let (mut workflows, mut actions, mut pipelines, mut lines) = (0, 0, 0, 0);
    let started = std::time::Instant::now();
    for root in std::env::args().skip(1).map(PathBuf::from) {
        let files = DiskFiles { root: root.clone() };
        let walk = ignore::WalkBuilder::new(&root).hidden(false).filter_entry(|e| e.file_name() != ".git").build();
        for path in walk.flatten().map(|e| e.into_path()).filter(|p| p.is_file()) {
            let name = path.strip_prefix(&root).unwrap_or(&path).to_string_lossy().replace('\\', "/");
            let (folder, file) = name.rsplit_once('/').unwrap_or(("", &name));
            let Some("yml" | "yaml") = Path::new(file).extension().and_then(|e| e.to_str()) else { continue };
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            let found = if folder == ".github/workflows" {
                workflows += 1;
                github::check(&text, github::Kind::Workflow, &files)
            } else if matches!(file, "action.yml" | "action.yaml") {
                actions += 1;
                github::check(&text, github::Kind::Action, &files)
            } else if let Some(found) = gitlab::check(&text, &name, &files) {
                pipelines += 1;
                found
            } else {
                continue;
            };
            lines += text.lines().count();
            for p in found {
                let line = text[..p.span.start].matches('\n').count() + 1;
                let message = p.values.iter().fold(p.message.to_owned(), |m, (k, v)| m.replace(&format!("{{{k}}}"), v));
                println!("{}:{line}: {message}", path.display());
            }
        }
    }
    let took = started.elapsed();
    eprintln!("{workflows} workflows, {actions} actions, {pipelines} GitLab CI files, {lines} lines in {took:.1?}");
}
