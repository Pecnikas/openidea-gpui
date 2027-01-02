//! What agents get for the files the IDE checks without a language server: the problems of the Problems window, also of
//! files no editor shows, and a status that says the file was checked.

use crate::common;

use ide_core::{CancellationToken, ChangeSet, Diagnostic, IdeEvent, TextChange};
use ide_host::mcp::Registry;
use ide_host::{Host, ops};
use ide_mcp::ToolRegistry;
use ide_workspace::SettingsScope;
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

const CATALOG: &str = "https://www.schemastore.org/api/json/catalog.json";
const SCHEMA: &str = "https://example.com/app.json";
const APP: &str = r#"{"type": "object", "additionalProperties": false, "properties": {
    "name": {"type": "string"}, "level": {"enum": ["debug", "info"]}}}"#;

/// What was last reported for each file and source.
type Reported = Arc<Mutex<BTreeMap<(PathBuf, String), Vec<Diagnostic>>>>;

struct Fixture {
    host: Arc<Host>,
    root: PathBuf,
    reported: Reported,
    _dir: tempfile::TempDir,
}

impl Fixture {
    fn new(files: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(dir.path()).unwrap();
        let root = base.join("app");
        for (name, text) in files {
            let path = root.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let reported = Reported::default();
        let mut config = common::host_config(&base);
        let seen = reported.clone();
        config.sink_for = Box::new(move |_| {
            let seen = seen.clone();
            Arc::new(move |event: IdeEvent| {
                if let IdeEvent::Diagnostics { path, source, items } = event {
                    seen.lock().insert((path.to_path_buf(), source), items);
                }
            })
        });
        let cache = config.local_data_dir.join("cache").join("json-schemas");
        std::fs::create_dir_all(&cache).unwrap();
        let catalog =
            json!({"schemas": [{"name": "App", "description": "", "url": SCHEMA, "fileMatch": ["app.yaml"]}]});
        let write = |url: &str, text: &str| std::fs::write(ide_host::formats::copy_of(&cache, url), text).unwrap();
        write(CATALOG, &catalog.to_string());
        write(SCHEMA, APP);
        write(ide_language::COMPOSE_SCHEMA_URL, r#"{"type": "object"}"#);
        let host = Arc::new(Host::new(config));
        // No test waits for the network.
        host.global_settings.set(SettingsScope::Global, "general.blockBackgroundRequests", json!(true)).unwrap();
        host.trust.decide(&root, true, false).unwrap();
        host.open_project("main", &root).unwrap();
        // The window has opened its project and takes no requests, so that no call waits for it to open.
        host.mcp_requests.set_ready("main", false);
        Self { host, root, reported, _dir: dir }
    }

    fn set(&self, key: &str, value: Value) {
        ops::project::settings_set(&self.host, "main", SettingsScope::Global, key.into(), value.to_string()).unwrap();
    }

    async fn call(&self, tool: &str, args: Value) -> String {
        let (host, root, tool) = (self.host.clone(), self.root.clone(), tool.to_owned());
        tokio::task::spawn_blocking(move || {
            Registry::new(host).call(&root, &tool, &args.to_string(), CancellationToken::new())
        })
        .await
        .unwrap()
        .unwrap()
    }

    async fn json(&self, tool: &str, args: Value) -> Value {
        serde_json::from_str(&self.call(tool, args).await).unwrap()
    }

    /// The problems `get_file_problems` lists, which `check_files` has to list too.
    async fn problems(&self, name: &str) -> Vec<Value> {
        let found = self.json("get_file_problems", json!({"filePath": name, "errorsOnly": false})).await;
        assert!(found.get("incomplete").is_none(), "{found}");
        let checked = self.check(name).await;
        assert_eq!(checked["status"], "checkedByIde", "{checked}");
        assert_eq!(checked["problems"], found["errors"], "{name}");
        found["errors"].as_array().unwrap().clone()
    }

    async fn check(&self, name: &str) -> Value {
        let args = json!({"filePaths": [name], "errorsOnly": false, "timeout": 20000});
        self.json("check_files", args).await["files"][0].clone()
    }

    /// Opens the file as a tab does, and waits for what the editor is told.
    async fn shown(&self, name: &str) -> Vec<Value> {
        let path = self.root.join(name);
        let doc = ops::doc::doc_open(&self.host, "main", path.clone()).await.unwrap().id;
        ops::doc::doc_shown(&self.host, "main", doc).await.unwrap();
        let of = |reported: &Reported| {
            let mut all: Vec<Diagnostic> =
                reported.lock().iter().filter(|((p, _), _)| *p == path).flat_map(|(_, i)| i.clone()).collect();
            all.sort_by_key(|d| (d.range.start, d.range.end));
            all
        };
        for _ in 0..200 {
            if !of(&self.reported).is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let found = of(&self.reported);
        self.host.project("main").unwrap().documents.close(doc);
        let item =
            |d: Diagnostic| json!([d.range.start.line + 1, d.range.start.col + 1, d.severity, d.message, d.code]);
        found.into_iter().map(item).collect()
    }
}

fn brief(problems: &[Value]) -> Vec<Value> {
    let item = |p: &Value| json!([p["line"], p["column"], p["severity"], p["description"], p["code"]]);
    problems.iter().map(item).collect()
}

fn lines(problems: &[Value]) -> Vec<u64> {
    problems.iter().map(|p| p["line"].as_u64().unwrap()).collect()
}

fn docker_app(name: &str) -> String {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/docker-app");
    std::fs::read_to_string(fixtures.join(name)).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dockerfile_and_a_compose_file_have_the_problems_the_editor_shows() {
    let (dockerfile, compose) = (docker_app("broken/Dockerfile"), docker_app("broken/compose.yaml"));
    let f = Fixture::new(&[("broken/Dockerfile", &dockerfile), ("broken/compose.yaml", &compose)]);
    for name in ["broken/Dockerfile", "broken/compose.yaml"] {
        let problems = f.problems(name).await;
        assert!(problems.len() > 3, "{name}: {problems:?}");
        let mut shown = f.shown(name).await;
        let mut told = brief(&problems);
        shown.sort_by_key(Value::to_string);
        told.sort_by_key(Value::to_string);
        assert_eq!(told, shown, "{name}");
    }
    let docker = f.problems("broken/Dockerfile").await;
    for line in [2, 4, 5, 6, 7] {
        assert!(lines(&docker).contains(&line), "line {line}: {docker:?}");
    }
    assert_eq!(
        docker[0]["lineContent"],
        dockerfile.lines().nth(docker[0]["line"].as_u64().unwrap() as usize - 1).unwrap()
    );
    let errors = f.json("get_file_problems", json!({"filePath": "broken/Dockerfile"})).await;
    let errors = errors["errors"].as_array().unwrap();
    assert!(!errors.is_empty() && errors.len() < docker.len() && errors.iter().all(|e| e["severity"] == "error"));
}

#[tokio::test(flavor = "multi_thread")]
async fn yaml_is_checked_against_its_schema_and_says_when_that_is_missing() {
    let own = "# yaml-language-server: $schema=https://example.com/gone.json\nname: 1\n";
    let f = Fixture::new(&[("app.yaml", "name: 1\nlevel: loud\nother: x\n"), ("own.yaml", own)]);
    let problems = f.problems("app.yaml").await;
    assert_eq!(lines(&problems), [1, 2, 3], "{problems:?}");
    assert!(f.check("app.yaml").await.get("missingSchema").is_none());
    std::fs::write(f.root.join("app.yaml"), "name: x\n").unwrap();
    assert!(f.problems("app.yaml").await.is_empty());
    let missing = f.check("own.yaml").await;
    assert_eq!(missing["missingSchema"], "https://example.com/gone.json", "{missing}");
    assert!(missing.get("schemaProblem").is_none(), "{missing}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_schema_that_is_none_is_named_with_what_is_wrong_in_it() {
    let f = Fixture::new(&[
        ("broken.json", r#"{"type": "nonexistent"}"#),
        ("good.json", r#"{"required": ["b"]}"#),
        ("a.json", r#"{"$schema": "./broken.json", "a": 1}"#),
        ("b.json", r#"{"$schema": "./good.json", "a": 1}"#),
        ("c.yaml", "# yaml-language-server: $schema=./broken.json\na: 1\n"),
    ]);
    for name in ["a.json", "c.yaml"] {
        let checked = f.check(name).await;
        assert_eq!((&checked["status"], &checked["problems"]), (&json!("checkedByIde"), &json!([])), "{checked}");
        assert!(checked["missingSchema"].as_str().is_some_and(|url| url.ends_with("/broken.json")), "{checked}");
        assert!(checked["schemaProblem"].as_str().is_some_and(|p| p.contains("nonexistent")), "{checked}");
    }
    let checked = f.check("b.json").await;
    assert_eq!(checked["problems"].as_array().unwrap().len(), 1, "{checked}");
    assert!(checked.get("missingSchema").is_none() && checked.get("schemaProblem").is_none(), "{checked}");
}

#[tokio::test(flavor = "multi_thread")]
async fn markdown_problems_follow_the_inspection_profile() {
    let f = Fixture::new(&[("README.md", "# Title\n\n[a](gone.md)\n\n[b](#nowhere)\n")]);
    let problems = f.problems("README.md").await;
    assert_eq!(lines(&problems), [3, 5], "{problems:?}");
    assert!(problems.iter().all(|p| p["severity"] == "warning"), "{problems:?}");
    f.set(
        "inspections.default",
        json!({
            "builtin:markdown-missing-file": {"enabled": false},
            "builtin:markdown-missing-heading": {"severity": "error"},
        }),
    );
    let problems = f.problems("README.md").await;
    assert_eq!(lines(&problems), [5], "{problems:?}");
    assert_eq!(problems[0]["severity"], "error");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_with_crlf_has_the_places_of_the_editor() {
    let text = "# Заголовок\r\n\r\nсм. 😀 [a](gone.md)\r\n";
    let f = Fixture::new(&[("crlf.md", text), ("crlf.toml", "a = 1\r\nb = \r\nc = 2\r\n")]);
    let problems = f.problems("crlf.md").await;
    assert_eq!(lines(&problems), [3], "{problems:?}");
    assert_eq!(problems[0]["lineContent"], "см. 😀 [a](gone.md)");
    assert_eq!(brief(&problems), f.shown("crlf.md").await);
    let problems = f.problems("crlf.toml").await;
    assert_eq!(lines(&problems), [2], "{problems:?}");
    assert_eq!(brief(&problems), f.shown("crlf.toml").await);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_unsaved_text_of_an_open_file_is_checked() {
    let f = Fixture::new(&[("a.json", "{\"a\": 1}")]);
    assert!(f.problems("a.json").await.is_empty());
    let project = f.host.project("main").unwrap();
    let doc = project.documents.open(&f.root.join("a.json")).unwrap();
    let changes = vec![TextChange { from: 0, to: 8, insert: "{\n\"a\": }".into() }];
    project.documents.edit(doc.id, doc.version, ChangeSet { changes }).unwrap();
    let problems = f.problems("a.json").await;
    assert_eq!(lines(&problems), [2], "{problems:?}");
    assert_eq!(f.check("a.json").await["unsavedInEditor"], true);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_on_disk_to_an_open_file_is_seen_at_once() {
    let f = Fixture::new(&[("a.json", "{\"a\": }")]);
    f.host.project("main").unwrap().documents.open(&f.root.join("a.json")).unwrap();
    assert_eq!(f.problems("a.json").await.len(), 1);
    std::fs::write(f.root.join("a.json"), "{\"a\": 12345}").unwrap();
    let found = f.json("get_file_problems", json!({"filePath": "a.json", "errorsOnly": false})).await;
    assert_eq!(found["errors"], json!([]));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_without_trust_is_checked_by_the_ide_too() {
    let f = Fixture::new(&[("a.json", "{\"a\": }"), ("a.rs", "fn main() {}\n")]);
    f.host.set_project_trust(&f.root, false, false).await.unwrap();
    assert_eq!(f.problems("a.json").await.len(), 1);
    assert_eq!(f.check("a.rs").await["status"], "untrusted");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_ide_is_silent_about_a_format_whose_server_is_on() {
    let f = Fixture::new(&[("a.toml", "a = \n")]);
    assert_eq!(f.problems("a.toml").await.len(), 1);
    f.set("languageServers.taplo", json!({"enabled": true, "command": "no-such-taplo"}));
    let found = f.json("get_file_problems", json!({"filePath": "a.toml", "errorsOnly": false})).await;
    assert_eq!(found["errors"], json!([]));
    let checked = f.check("a.toml").await;
    assert_eq!((&checked["status"], &checked["problems"]), (&json!("serverUnavailable"), &json!([])), "{checked}");
}

#[tokio::test(flavor = "multi_thread")]
async fn every_format_with_a_check_of_its_own_is_reported() {
    let files = [
        ("a.json", "{\"a\": }"),
        ("a.xml", "<a><b></a>"),
        ("a.proto", "syntax = \"proto3\";\nmessage A { string a = 1; string b = 1; }\n"),
        ("application.conf", "a = ${missing.key}\n"),
        ("nginx.conf", "http {\n  sever { }\n}\n"),
        ("app.service", "[Service]\nExecStrat=/bin/true\n"),
        ("justfile", "a: missing\n    echo\n"),
        ("schema.graphql", "type Query { a: Missing }\n"),
        ("CODEOWNERS", "*.md nobody\n"),
        ("requirements.txt", "flask==1.0\nflask==2.0\n"),
        ("Makefile", "a:\n    echo\n"),
        (".env", "A=1\nA=2\n"),
        ("a.properties", "a=1\na=2\n"),
    ];
    let f = Fixture::new(&files);
    for (name, _) in files {
        let problems = f.problems(name).await;
        assert!(!problems.is_empty(), "{name}");
    }
    // Nothing of it reached the windows.
    assert!(f.reported.lock().values().all(Vec::is_empty), "{:?}", f.reported.lock());
}

#[tokio::test(flavor = "multi_thread")]
async fn names_of_a_dockerfile_are_described_found_and_renamed() {
    let text = "FROM alpine AS go-build\nRUN echo\nFROM alpine\nCOPY --from=go-build /a /b\n";
    let f = Fixture::new(&[("Dockerfile", text), ("a.toml", "a   =   1\n")]);
    let instruction = f.json("get_symbol_info", json!({"filePath": "Dockerfile", "line": 2, "column": 1})).await;
    assert!(!instruction["documentation"].as_str().unwrap().is_empty(), "{instruction}");
    let at = json!({"filePath": "Dockerfile", "line": 4, "column": 13});
    let stage = f.json("get_symbol_info", at.clone()).await;
    assert_eq!(stage["symbolInfo"]["declarationLine"], 1, "{stage}");
    let declared = f.json("get_symbol_info", json!({"filePath": "Dockerfile", "line": 1, "column": 16})).await;
    assert_eq!(declared["symbolInfo"]["declarationLine"], 1, "{declared}");
    let by_name =
        json!({"pathInProject": "Dockerfile", "symbolName": "go-build", "newName": "builder", "preview": true});
    let preview = f.json("rename_refactoring", by_name).await;
    assert_eq!((&preview["ok"], &preview["affects"]["usages"]), (&json!(true), &json!(2)), "{preview}");
    assert_eq!(f.json("find_references", at).await["total"], 2);
    let args =
        json!({"pathInProject": "Dockerfile", "symbolName": "go-build", "newName": "builder", "line": 4, "column": 13});
    let renamed = f.json("rename_refactoring", args).await;
    assert_eq!(renamed["applied"], true, "{renamed}");
    assert_eq!(std::fs::read_to_string(f.root.join("Dockerfile")).unwrap(), text.replace("go-build", "builder"));
    f.call("reformat_file", json!({"files": ["a.toml"]})).await;
    assert_eq!(std::fs::read_to_string(f.root.join("a.toml")).unwrap(), "a = 1\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_renamed_stage_is_renamed_in_texts_too() {
    let text = "FROM alpine AS gobuild\nRUN echo\n";
    let f = Fixture::new(&[("Dockerfile", text), ("notes.txt", "gobuild is the first stage\n")]);
    assert!(f.host.project("main").unwrap().index.wait_idle(Duration::from_secs(20)));
    let args = json!({"pathInProject": "Dockerfile", "symbolName": "gobuild", "newName": "builder", "line": 1,
        "column": 16, "searchInText": true});
    let renamed = f.json("rename_refactoring", args).await;
    assert_eq!(renamed["applied"], true, "{renamed}");
    assert_eq!(std::fs::read_to_string(f.root.join("Dockerfile")).unwrap(), text.replace("gobuild", "builder"));
    assert_eq!(std::fs::read_to_string(f.root.join("notes.txt")).unwrap(), "builder is the first stage\n");
}

const GITLAB: &str = "stages: [build, test]\ncompile:\n  stage: biuld\n  script: make\n";
const WORKFLOW: &str = "on: push\njobs:\n  a:\n    needs: [b]\n    runs-on: ubuntu-latest\n    steps:\n      \
- run: echo ${{ github.repositry }}\n";

#[tokio::test(flavor = "multi_thread")]
async fn names_in_ci_pipelines_are_checked_by_their_inspections() {
    let workflow = ".github/workflows/ci.yml";
    let f = Fixture::new(&[(".gitlab-ci.yml", GITLAB), (workflow, WORKFLOW)]);
    let problems = f.problems(".gitlab-ci.yml").await;
    assert_eq!(
        brief(&problems),
        [json!([3, 10, "error", "The pipeline has no stage 'biuld'", null])],
        "only the stage is wrong"
    );
    let problems = f.problems(workflow).await;
    assert_eq!(lines(&problems), [4, 7], "{problems:?}");
    assert_eq!(problems[0]["description"], "The workflow has no job 'b'");
    assert!(problems[1]["description"].as_str().unwrap().contains("repositry"), "{problems:?}");
    assert_eq!((&problems[0]["severity"], &problems[1]["severity"]), (&json!("error"), &json!("warning")));
    let off = json!({"enabled": false});
    f.set(
        "inspections.default",
        json!({
            "builtin:gitlab-ci-undefined-stage": off,
            "builtin:github-workflow-undefined-needs": off,
            "builtin:github-workflow-undefined-property": {"severity": "error"},
        }),
    );
    assert!(f.problems(".gitlab-ci.yml").await.is_empty());
    let problems = f.problems(workflow).await;
    assert_eq!((lines(&problems), &problems[0]["severity"]), (vec![7], &json!("error")), "{problems:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn names_in_ci_pipelines_are_checked_next_to_a_server() {
    let f = Fixture::new(&[(".gitlab-ci.yml", GITLAB), ("other.yaml", "a: 1\na: 2\n")]);
    f.set("languageServers.yaml-language-server", json!({"enabled": true, "command": "no-such-server"}));
    for (name, found) in [(".gitlab-ci.yml", 1), ("other.yaml", 0)] {
        let checked = f.check(name).await;
        assert_eq!(checked["status"], "serverUnavailable", "{checked}");
        assert_eq!(checked["problems"].as_array().unwrap().len(), found, "{checked}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_too_long_to_be_checked_says_so() {
    let f = Fixture::new(&[("big.json", &format!("[{}", "1,\n".repeat(2 << 20)))]);
    let checked = f.check("big.json").await;
    assert_eq!((&checked["status"], &checked["problems"]), (&json!("tooLarge"), &json!([])), "{checked}");
    let found = f.json("get_file_problems", json!({"filePath": "big.json"})).await;
    assert_eq!(found["tooLarge"], true, "{found}");
}

#[tokio::test(flavor = "multi_thread")]
async fn json_lines_are_checked_line_by_line_at_any_size() {
    let good = "{\"a\": 1}\n";
    // Longer than what is checked of other files, and than what an editor takes for small.
    let big = format!("{}{{\"a\": }}\n{good}", good.repeat(3 << 20));
    let many = "{\"a\": }\n".repeat(1500);
    let f =
        Fixture::new(&[("a.jsonl", "{\"a\": 1}\n{\"a\" 1}\n[1,\n{}\n"), ("big.jsonl", &big), ("many.ndjson", &many)]);
    let problems = f.problems("a.jsonl").await;
    assert_eq!(lines(&problems), [2, 3], "{problems:?}");
    assert_eq!(problems[0]["lineContent"], "{\"a\" 1}");
    assert_eq!(brief(&problems), f.shown("a.jsonl").await);
    assert_eq!(lines(&f.problems("big.jsonl").await), [(3 << 20) + 1]);
    let checked = f.json("check_files", json!({"filePaths": ["many.ndjson"]})).await["files"][0].clone();
    assert_eq!(checked["status"], "checkedByIde");
    assert_eq!(checked["checkedLines"], 1000, "said also when only errors are asked for");
    let found = f.json("get_file_problems", json!({"filePath": "many.ndjson"})).await;
    assert_eq!(found["checkedLines"], 1000);
}

/// The most memory the process has had, in MB.
#[cfg(target_os = "linux")]
fn peak() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find_map(|l| l.strip_prefix("VmHWM:")).unwrap();
    line.trim().trim_end_matches(" kB").parse::<u64>().unwrap() / 1024
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn only_the_beginning_of_long_json_lines_is_held() {
    let schema = r#"{"type": "object", "properties": {"a": {"type": "string"}}}"#;
    let f = Fixture::new(&[("record.json", schema)]);
    f.set("jsonSchemas", json!([{"name": "Record", "schema": "record.json", "files": ["*.jsonl"]}]));
    let record = format!("{{\"a\": \"{}\"}}\n", "x".repeat(1 << 20));
    let names: Vec<String> = (0..4).map(|n| format!("{n}.jsonl")).collect();
    for name in &names {
        let text = format!("{{\"a\": 1}}\n{}", record.repeat(24));
        std::fs::write(f.root.join(name), text).unwrap();
        // The rest takes no place on the disk.
        std::fs::File::options().write(true).open(f.root.join(name)).unwrap().set_len(400 << 20).unwrap();
    }
    let before = peak();
    let args = json!({"filePaths": names, "errorsOnly": false, "timeout": 60000});
    let checked = f.json("check_files", args).await;
    for file in checked["files"].as_array().unwrap() {
        assert_eq!((&file["status"], &file["checkedLines"]), (&json!("checkedByIde"), &json!(21)), "{file}");
        let problems = file["problems"].as_array().unwrap();
        assert_eq!((lines(problems), &problems[0]["lineContent"]), (vec![1, 22], &json!("{\"a\": 1}")), "{file}");
    }
    let taken = peak() - before;
    assert!(taken < 300, "{taken} MB");
}
