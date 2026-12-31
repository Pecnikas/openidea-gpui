//! Every line of `corpus/broken` a language server reports is reported here too, and nothing in `corpus/valid` is.
//!
//! `corpus/servers.json` has the lines yaml-language-server 2.0.0, vscode-langservers-extracted 4.10, taplo 0.7,
//! dockerfile-language-server-nodejs, buf (without its lint rules) and LemMinX 0.29 report.

use ide_formats::schema::Schema;
use ide_formats::{Context, File, Format, Severity, check, own_schema};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The same mistake, shown at its other end.
const ELSEWHERE: [(&str, usize); 3] =
    [("broken/array-over-table.toml", 0), ("broken/duplicate.json", 1), ("broken/unclosed-object.json", 3)];

fn corpus() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus")
}

fn problems(file: &str) -> Vec<(usize, String, Severity)> {
    let path = corpus().join(file);
    let text = std::fs::read_to_string(&path).unwrap();
    let extension = path.extension().unwrap().to_str().unwrap();
    let format = Format::of(extension, &path).unwrap();
    let schema = own_schema(format, &text).map(|_| {
        let text = std::fs::read_to_string(corpus().join("schema.json")).unwrap();
        let value: Arc<serde_json::Value> = Arc::new(serde_json::from_str(&text).unwrap());
        Arc::new(Schema::load("file:///schema.json", &mut |_| Some(value.clone())).unwrap())
    });
    let found =
        check(File { format, path: &path, text: &text }, &Context { schema: &|_| schema.clone(), ..Context::NONE });
    found.into_iter().map(|p| (text[..p.span.start].matches('\n').count(), p.message, p.severity)).collect()
}

#[test]
fn finds_no_less_than_the_servers() {
    let text = std::fs::read_to_string(corpus().join("servers.json")).unwrap();
    let servers: BTreeMap<String, Vec<usize>> = serde_json::from_str(&text).unwrap();
    let mut missed = Vec::new();
    for (file, lines) in &servers {
        let found = problems(file);
        // Advice is no mistake.
        if file.starts_with("valid/") && found.iter().any(|(.., s)| *s != Severity::Hint) {
            missed.push(format!("{file}: {found:?} in a valid file"));
        }
        // A bracket never closed is reported where it opens or where that shows.
        let near = if file.contains("unclosed") { 2 } else { 1 };
        for line in lines {
            if !ELSEWHERE.contains(&(file.as_str(), *line)) && !found.iter().any(|(at, ..)| at.abs_diff(*line) <= near)
            {
                missed.push(format!("{file}:{}: the server reports it, here {found:?}", line + 1));
            }
        }
    }
    assert!(missed.is_empty(), "{}", missed.join("\n"));
}

#[test]
fn every_broken_file_has_an_expectation() {
    let text = std::fs::read_to_string(corpus().join("servers.json")).unwrap();
    let servers: BTreeMap<String, Vec<usize>> = serde_json::from_str(&text).unwrap();
    for file in std::fs::read_dir(corpus().join("broken")).unwrap() {
        let name = format!("broken/{}", file.unwrap().file_name().to_string_lossy());
        assert!(servers.contains_key(&name), "{name}");
        assert!(!problems(&name).is_empty(), "{name}");
    }
}
