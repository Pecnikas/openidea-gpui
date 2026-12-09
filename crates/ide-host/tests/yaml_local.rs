//! YAML answered from the syntax tree, without yaml-language-server: GitLab CI jobs across
//! local includes, Copy Reference, and the status bar's per-file schema choice.

mod common;

use ide_core::{Pos, Range, RequestId};
use ide_host::Host;
use ide_host::ops;
use ide_host::ops::yaml::{SchemaChoice, choose_schema, chosen_schema};
use ide_lsp::types::GotoKind;
use std::sync::Arc;

fn host(base: &std::path::Path) -> (Arc<Host>, std::path::PathBuf) {
    let root = base.join("app");
    std::fs::create_dir_all(&root).unwrap();
    let host = Arc::new(Host::new(common::host_config(base)));
    host.trust.decide(&root, true, false).unwrap();
    (host, root)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_choice_names_only_its_own_file() {
    let tmp = tempfile::tempdir().unwrap();
    let (host, root) = host(&dunce::canonicalize(tmp.path()).unwrap());
    host.open_project("main", &root).unwrap();
    let schema = SchemaChoice::Schema { name: "CI".into(), uri: "ci.json".into() };
    for file in ["config[1].yaml", "!settings.yaml", "a*b.yaml"] {
        choose_schema(&host, "main", &root.join(file), schema.clone()).unwrap();
        assert_eq!(chosen_schema(&host, "main", &root.join(file)).as_deref(), Some("ci.json"), "{file}");
    }
    for other in ["config1.yaml", "settings.yaml", "aXb.yaml"] {
        assert_eq!(chosen_schema(&host, "main", &root.join(other)), None, "{other}");
    }
    let settings = std::fs::read_to_string(root.join(".openidea/settings.toml")).unwrap();
    assert!(!settings.contains("\"!settings.yaml\""), "not an exclusion: {settings}");
}

#[tokio::test(flavor = "multi_thread")]
async fn choices_made_at_once_in_two_windows_all_stay() {
    let tmp = tempfile::tempdir().unwrap();
    let (host, root) = host(&dunce::canonicalize(tmp.path()).unwrap());
    host.open_project("a", &root).unwrap();
    host.open_project("b", &root).unwrap();
    let files: Vec<String> = (0..24).map(|i| format!("f{i}.yaml")).collect();
    let threads: Vec<_> = files
        .iter()
        .enumerate()
        .map(|(i, file)| {
            let (host, path) = (host.clone(), root.join(file));
            std::thread::spawn(move || {
                let window = if i % 2 == 0 { "a" } else { "b" };
                choose_schema(&host, window, &path, SchemaChoice::NoSchema).unwrap();
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    let lost: Vec<&String> = files.iter().filter(|f| chosen_schema(&host, "a", &root.join(f)).is_none()).collect();
    assert!(lost.is_empty(), "choices lost: {lost:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn gitlab_jobs_from_local_includes_navigate_and_complete() {
    let tmp = tempfile::tempdir().unwrap();
    let (host, root) = host(&dunce::canonicalize(tmp.path()).unwrap());
    std::fs::create_dir_all(root.join(".git")).unwrap();
    std::fs::create_dir_all(root.join("ci")).unwrap();
    std::fs::write(root.join("ci/base.yml"), "include: [{local: /ci/more.yml}]\n.base:\n  image: rust\n").unwrap();
    std::fs::write(root.join("ci/more.yml"), "include: [{local: /ci/base.yml}]\nlint:\n  script: [x]\n").unwrap();
    let ci = "include:\n  - local: /ci/base.yml\ntest:\n  extends: .base\n  needs: []\n  script: [cargo test]\n";
    std::fs::write(root.join(".gitlab-ci.yml"), ci).unwrap();
    host.open_project("main", &root).unwrap();
    let doc = ops::doc::doc_open(&host, "main", root.join(".gitlab-ci.yml")).await.unwrap().id;
    let found = ops::lsp::lsp_goto(&host, "main", doc, Pos::new(3, 12), GotoKind::Definition).await.unwrap();
    let found: Vec<_> = found.into_iter().map(|l| (std::path::PathBuf::from(&*l.path), l.range)).collect();
    let base = Range::new(Pos::new(1, 0), Pos::new(1, 5));
    assert_eq!(found, [(root.join("ci/base.yml"), base)], "`.base` from the included file");
    let items = ops::lsp::lsp_completion(&host, "main", RequestId(3), doc, Pos::new(4, 10), None).await.unwrap();
    let labels: Vec<_> = items.items.into_iter().map(|i| i.label).collect();
    assert!(labels.iter().any(|l| l == "lint"), "a job of a file included in turn: {labels:?}");
    assert!(!labels.iter().any(|l| l == ".base"), "`needs` takes no hidden job: {labels:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn copy_reference_reads_the_editor_text() {
    let tmp = tempfile::tempdir().unwrap();
    let (host, root) = host(&dunce::canonicalize(tmp.path()).unwrap());
    std::fs::write(root.join("config.yaml"), "foo: 1\n").unwrap();
    host.open_project("main", &root).unwrap();
    let doc = ops::doc::doc_open(&host, "main", root.join("config.yaml")).await.unwrap().id;
    let path = |text: &str| ops::yaml::key_path(&host, "main", doc, text, Pos::new(0, 1)).unwrap();
    assert_eq!(path("foo: 1\n").as_deref(), Some("foo"));
    assert_eq!(path("bar: 1\n").as_deref(), Some("bar"), "an edit the host has not received yet");
}
