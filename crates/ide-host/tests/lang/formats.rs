//! Configuration files without language servers: what starts and when, problems, completion, hover, schemas.

use crate::common;

use ide_core::error::ErrorKind;
use ide_core::{Diagnostic, DocId, IdeEvent, Pos, RequestId};
use ide_host::Host;
use ide_host::formats::FormatsState;
use ide_host::ops;
use ide_host::ops::yaml::{SchemaChoice, choose_schema};
use parking_lot::Mutex;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

const CATALOG: &str = "https://www.schemastore.org/api/json/catalog.json";
const APP: &str = r#"{"type": "object", "required": ["name"], "additionalProperties": false, "properties": {
    "name": {"type": "string", "description": "The name of the app"},
    "level": {"enum": ["debug", "info"]}}}"#;

/// The diagnostics reported so far, a file at a time.
type Events = Arc<Mutex<Vec<(PathBuf, Vec<Diagnostic>)>>>;

struct Fixture {
    host: Arc<Host>,
    root: PathBuf,
    events: Events,
    _dir: tempfile::TempDir,
}

impl Fixture {
    /// A project with `files`; `app.*` is what the catalog maps to a schema, both already on disk.
    fn new(files: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(dir.path()).unwrap();
        let root = base.join("app");
        for (name, text) in files {
            let path = root.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let events: Events = Arc::default();
        let mut config = common::host_config(&base);
        let seen = events.clone();
        config.sink_for = Box::new(move |_| {
            let seen = seen.clone();
            Arc::new(move |event: IdeEvent| {
                if let IdeEvent::Diagnostics { path, source, items } = event
                    && source.starts_with("openidea-")
                    && source != ide_host::formats::DOCKERFILE_ADVICE
                {
                    seen.lock().push((path.to_path_buf(), items));
                }
            })
        });
        let cache = config.local_data_dir.join("cache").join("json-schemas");
        std::fs::create_dir_all(&cache).unwrap();
        let schema = "https://example.com/app.json";
        let catalog = format!(
            r#"{{"schemas": [{{"name": "App", "description": "An app", "url": "{schema}", "fileMatch": ["app.toml", "app.json", "app.yaml"]}}]}}"#
        );
        std::fs::write(ide_host::formats::copy_of(&cache, CATALOG), catalog).unwrap();
        std::fs::write(ide_host::formats::copy_of(&cache, schema), APP).unwrap();
        let host = Arc::new(Host::new(config));
        host.trust.decide(&root, true, false).unwrap();
        host.open_project("main", &root).unwrap();
        Self { host, root, events, _dir: dir }
    }

    fn state(&self) -> FormatsState {
        self.host.project("main").unwrap().formats.state()
    }

    async fn open(&self, name: &str) -> DocId {
        ops::doc::doc_open(&self.host, "main", self.root.join(name)).await.unwrap().id
    }

    async fn show(&self, name: &str) -> DocId {
        let doc = self.open(name).await;
        ops::doc::doc_shown(&self.host, "main", doc).await.unwrap();
        doc
    }

    /// The last problems reported for the file, once they are `wanted`.
    async fn problems(&self, name: &str, wanted: &[&str]) {
        let path = self.root.join(name);
        let last = || {
            let events = self.events.lock();
            let of = events.iter().rev().find(|(p, _)| *p == path);
            of.map(|(_, items)| items.iter().map(|d| d.message.clone()).collect::<Vec<_>>())
        };
        eventually(|| last().is_some_and(|l| l == wanted), || format!("{name}: {:?}, wanted {wanted:?}", last())).await;
    }

    async fn completion(&self, doc: DocId, line: u32, col: u32) -> Vec<String> {
        let (pos, early) = (Pos::new(line, col), ops::Channel::new(|_| {}));
        let list = ops::lsp::lsp_completion(&self.host, "main", RequestId::next(), doc, pos, None, early).await;
        list.map(|l| l.items.into_iter().map(|i| i.label).collect()).unwrap_or_default()
    }
}

async fn eventually(done: impl Fn() -> bool, why: impl Fn() -> String) {
    for _ in 0..200 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{}", why());
}

fn edit(project: &ide_host::Project, doc: DocId, text: &str) {
    let version = project.documents.version(doc).unwrap();
    let len = project.documents.text_snapshot(doc).unwrap().text.encode_utf16().count() as u32;
    let changes = vec![ide_core::TextChange { from: 0, to: len, insert: text.into() }];
    project.documents.edit(doc, version, ide_core::ChangeSet { changes }).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_starts_until_a_file_is_shown() {
    let f = Fixture::new(&[
        ("src/main.rs", "fn main() {}\n"),
        ("Cargo.toml", "[package]\nname = 1\n"),
        ("app.toml", "name = \"x\"\n"),
        ("app.json", "{\"name\": 1}"),
        ("ci.yaml", "a: 1\na: 2\n"),
    ]);
    let rust = f.show("src/main.rs").await;
    f.completion(rust, 0, 3).await;
    // Restored tabs nobody looks at, and edits to them by a refactoring.
    let hidden = f.open("app.toml").await;
    f.open("ci.yaml").await;
    edit(&f.host.project("main").unwrap(), hidden, "name = \n");
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(f.state(), FormatsState::default());
    assert!(f.events.lock().is_empty());

    // One format does not bring the others along.
    f.show("ci.yaml").await;
    f.problems("ci.yaml", &["Duplicate key \"a\"."]).await;
    let state = f.state();
    assert!(state.started);
    assert_eq!((state.documents, state.schemas), (1, vec![]));
}

#[tokio::test(flavor = "multi_thread")]
async fn schemas_come_with_the_file_that_needs_them_and_go_after_it() {
    let f = Fixture::new(&[("app.json", "{\"name\": 1}"), ("other.json", "{}")]);
    f.host.project("main").unwrap().formats.set_release_after(Duration::from_millis(300));
    let app = f.show("app.json").await;
    f.problems("app.json", &["Incorrect type. Expected \"string\"."]).await;
    assert_eq!(f.state().schemas, ["https://example.com/app.json"]);
    let other = f.show("other.json").await;
    ops::doc::doc_close(&f.host, "main", app).await.unwrap();
    f.problems("app.json", &[]).await;
    // The other file is still open: only its schemas stay, and it has none.
    eventually(|| f.state().schemas.is_empty(), || format!("{:?}", f.state())).await;
    assert!(f.state().started);
    ops::doc::doc_close(&f.host, "main", other).await.unwrap();
    eventually(|| f.state() == FormatsState::default(), || format!("{:?}", f.state())).await;
    // And back again.
    f.show("app.json").await;
    f.problems("app.json", &["Incorrect type. Expected \"string\"."]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn problems_completion_and_hover_follow_the_text() {
    let f = Fixture::new(&[("app.toml", "nmae = \"x\"\n"), ("app.yaml", "name: x\nlevel: \n")]);
    let doc = f.show("app.toml").await;
    f.problems("app.toml", &["Missing property \"name\".", "Property nmae is not allowed."]).await;
    edit(&f.host.project("main").unwrap(), doc, "name = \"x\"\nlevel = \n");
    let missing = |items: &[Diagnostic]| items.len() == 1 && items[0].range.start.line == 1;
    eventually(|| f.events.lock().last().is_some_and(|(_, i)| missing(i)), || format!("{:?}", f.events.lock().last()))
        .await;
    assert_eq!(f.completion(doc, 1, 8).await, ["debug", "info"]);
    let hover = ops::lsp::lsp_hover(&f.host, "main", RequestId::next(), doc, Pos::new(0, 1)).await.unwrap().unwrap();
    assert!(hover.contents.value.starts_with("The name of the app"), "{}", hover.contents.value);

    let yaml = f.show("app.yaml").await;
    assert_eq!(f.completion(yaml, 1, 7).await, ["debug", "info"]);
    let schemas = ops::yaml::schemas(&f.host, "main", yaml, false).await.unwrap().unwrap();
    assert_eq!(schemas.iter().map(|s| s.label()).collect::<Vec<_>>(), ["App"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_choice_of_the_status_bar_and_the_mappings_decide() {
    let f = Fixture::new(&[
        ("schemas/own.json", r#"{"properties": {"port": {"type": "integer"}}}"#),
        ("deploy/a.yaml", "port: x\n"),
        ("app.yaml", "port: x\n"),
        (
            ".openidea/settings.toml",
            "[[jsonSchemas]]\nname = \"Own\"\nschema = \"schemas/own.json\"\nfiles = [\"deploy/*.yaml\"]\n",
        ),
    ]);
    f.show("deploy/a.yaml").await;
    f.problems("deploy/a.yaml", &["Incorrect type. Expected \"integer\"."]).await;
    let app = f.show("app.yaml").await;
    f.problems("app.yaml", &["Missing property \"name\".", "Property port is not allowed."]).await;
    let choose = |choice| choose_schema(&f.host, "main", &f.root.join("app.yaml"), choice).unwrap();
    choose(SchemaChoice::NoSchema);
    f.problems("app.yaml", &[]).await;
    choose(SchemaChoice::Schema { name: "Own".into(), uri: "schemas/own.json".into() });
    f.problems("app.yaml", &["Incorrect type. Expected \"integer\"."]).await;
    let all = ops::yaml::schemas(&f.host, "main", app, true).await.unwrap().unwrap();
    assert!(all[0].used_for_current_file && all[0].uri.ends_with("/schemas/own.json"), "{all:?}");
    assert!(all.iter().any(|s| s.label() == "App" && !s.used_for_current_file), "{all:?}");
    // A schema of the project is read again when it changes.
    let schema = f.root.join("schemas/own.json");
    std::fs::write(&schema, r#"{"properties": {"port": {"type": "string"}}}"#).unwrap();
    let later = std::time::SystemTime::now() + Duration::from_secs(5);
    std::fs::File::options().write(true).open(&schema).unwrap().set_modified(later).unwrap();
    edit(&f.host.project("main").unwrap(), app, "port: y\n");
    f.problems("app.yaml", &[]).await;
}

/// The address with `..` used to be one that the schema itself did not know: nothing was checked then.
#[tokio::test(flavor = "multi_thread")]
async fn a_schema_in_a_folder_above_is_used() {
    let f = Fixture::new(&[
        ("own.json", r#"{"properties": {"port": {"type": "integer"}}}"#),
        ("deploy/a.yaml", "# yaml-language-server: $schema=../own.json\nport: x\n"),
        ("deploy/b.json", r#"{"$schema": "../own.json", "port": "x"}"#),
        ("deploy/c.toml", "#:schema ../own.json\nport = \"x\"\n"),
    ]);
    for name in ["deploy/a.yaml", "deploy/b.json", "deploy/c.toml"] {
        f.show(name).await;
        f.problems(name, &["Incorrect type. Expected \"integer\"."]).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_turned_on_in_settings_takes_over() {
    let f = Fixture::new(&[("app.toml", "a = \n")]);
    let doc = f.show("app.toml").await;
    let count = || f.events.lock().last().map(|(_, items)| items.len());
    eventually(|| count() == Some(1), || format!("{:?}", f.events.lock())).await;
    let servers = |on: bool| {
        let value = serde_json::json!({ "enabled": on }).to_string();
        let user = ide_workspace::SettingsScope::Global;
        ops::project::settings_set(&f.host, "main", user, "languageServers.taplo".into(), value)
    };
    servers(true).unwrap();
    eventually(|| count() == Some(0) && f.state().documents == 0, || format!("{:?}", f.events.lock())).await;
    assert_eq!(f.completion(doc, 0, 0).await, Vec::<String>::new());
    servers(false).unwrap();
    eventually(|| count() == Some(1), || format!("{:?}", f.events.lock())).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn formats_without_a_server_or_prettier() {
    let f = Fixture::new(&[("a.toml", "a=1\nb =  [1,2]\n"), ("b.toml", "a = \n")]);
    let options = || ide_lsp::types::FormatOptions { tab_size: 2, insert_spaces: true, on_save: false, tool: None };
    let doc = f.show("a.toml").await;
    let edits = ops::lsp::lsp_format(&f.host, "main", doc, None, options()).await.unwrap();
    assert!(!edits.is_empty());
    let broken = f.show("b.toml").await;
    let refused = ops::lsp::lsp_format(&f.host, "main", broken, None, options()).await;
    assert_eq!(refused.unwrap_err().message, "The file has syntax errors");
}

#[tokio::test(flavor = "multi_thread")]
async fn names_of_a_file_are_found_and_renamed() {
    let f = Fixture::new(&[("Dockerfile", "FROM a AS build\nFROM b\nCOPY --from=build /x /y\n")]);
    let doc = f.show("Dockerfile").await;
    f.problems("Dockerfile", &[]).await;
    let at = Pos::new(2, 14);
    let goto = ide_lsp::types::GotoKind::Definition;
    let found = ops::lsp::lsp_goto(&f.host, "main", doc, at, goto).await.unwrap();
    assert_eq!(found[0].range.start, Pos::new(0, 10));
    assert_eq!(ops::lsp::lsp_document_highlights(&f.host, "main", doc, at).await.unwrap().len(), 2);
    let renamed = ops::lsp::lsp_rename(&f.host, "main", RequestId::next(), doc, at, "stage".into()).await.unwrap();
    let ide_core::FileEdit::Edit { edits, .. } = &renamed.edit.files[0] else { panic!("{renamed:?}") };
    assert_eq!(edits.len(), 2);
}

const STAGED: &str = "FROM alpine AS build\nFROM b\nCOPY --from=build /x /y\n";
const BUILT: &str = "services:\n  app:\n    build:\n      context: .\n      target: build\n";

#[tokio::test(flavor = "multi_thread")]
async fn a_stage_is_renamed_with_the_compose_files_or_not_at_all() {
    let f = Fixture::new(&[("Dockerfile", STAGED), ("compose.yaml", BUILT)]);
    let project = f.host.project("main").unwrap();
    assert!(project.index.wait_idle(Duration::from_secs(20)));
    let doc = f.show("Dockerfile").await;
    let rename = async |name: &str| {
        ops::lsp::lsp_rename(&f.host, "main", RequestId::next(), doc, Pos::new(0, 16), name.into()).await
    };
    let refused = rename("not one").await.unwrap_err();
    assert_eq!((refused.kind, refused.message.as_str()), (ErrorKind::InvalidInput, "\"not one\" can't be a name here"));
    assert!(rename("build").await.unwrap().edit.files.is_empty());

    let request = RequestId::next();
    f.host.cancel_request(request);
    let at = Pos::new(0, 16);
    let cancelled = ops::lsp::lsp_rename(&f.host, "main", request, doc, at, "stage".into()).await;
    assert_eq!(cancelled.unwrap_err().kind, ErrorKind::Cancelled);

    let renamed = rename("stage").await.unwrap();
    ops::lsp::apply_workspace_edit(&f.host, "main", renamed.edit).await.unwrap();
    let text = |name: &str| project.text_of(&f.root.join(name)).unwrap();
    assert_eq!(text("Dockerfile"), STAGED.replace("build", "stage"));
    assert_eq!(text("compose.yaml"), BUILT.replace("target: build", "target: stage"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rename_that_takes_too_long_changes_nothing() {
    // So many that they are not read at once.
    let names: Vec<String> = (0..500).map(|n| format!("{n}/compose.yaml")).collect();
    let others = names.iter().map(|name| (name.as_str(), BUILT));
    let f = Fixture::new(&others.chain([("Dockerfile", STAGED), ("compose.yaml", BUILT)]).collect::<Vec<_>>());
    let project = f.host.project("main").unwrap();
    assert!(project.index.wait_idle(Duration::from_secs(20)));
    let doc = f.show("Dockerfile").await;
    project.formats.set_search_wait(Duration::ZERO);
    let renamed = ops::lsp::lsp_rename(&f.host, "main", RequestId::next(), doc, Pos::new(0, 16), "stage".into()).await;
    assert_eq!(renamed.unwrap_err().kind, ErrorKind::TimedOut);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rename_of_what_changed_since_is_refused() {
    let f = Fixture::new(&[("Dockerfile", STAGED), ("compose.yaml", BUILT)]);
    let project = f.host.project("main").unwrap();
    assert!(project.index.wait_idle(Duration::from_secs(20)));
    let doc = f.show("Dockerfile").await;
    let at = Pos::new(0, 16);
    let rename = async || {
        let name = "stage".to_owned();
        ops::lsp::lsp_rename(&f.host, "main", RequestId::next(), doc, at, name).await.unwrap().edit
    };
    let apply = async |edit| ops::lsp::apply_workspace_edit(&f.host, "main", edit).await.unwrap_err().kind;
    let other = format!("# One more line\n{BUILT}");

    // On disk, in a file nobody opened.
    let found = rename().await;
    std::fs::write(f.root.join("compose.yaml"), &other).unwrap();
    assert_eq!(apply(found).await, ErrorKind::OutOfSync);
    assert_eq!(std::fs::read_to_string(f.root.join("compose.yaml")).unwrap(), other);

    // In the editor the rename was asked from.
    let version = project.documents.version(doc).unwrap();
    let found = rename().await;
    let changed = format!("FROM alpine AS other\n{STAGED}");
    edit(&project, doc, &changed);
    assert_eq!(apply(found).await, ErrorKind::OutOfSync);
    assert_eq!(project.documents.text_snapshot(doc).unwrap().text, changed);

    // Between the request and the answer.
    let late = project.formats.renamed(doc, at, version, "stage").await;
    assert_eq!(late.unwrap_err().kind, ErrorKind::OutOfSync);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dockerfile_sees_the_project() {
    let text = "FROM a:1 AS build\r\nCOPY src/main.rs gone.txt /x/\r\nCOPY out /x\r\n";
    let f = Fixture::new(&[
        ("docker/Dockerfile", text),
        ("src/main.rs", ""),
        ("out/a", ""),
        (".dockerignore", "# none\nout\n"),
        (".gitignore", "*.tmp\n"),
    ]);
    let doc = f.show("docker/Dockerfile").await;
    let ignored = "`out` is kept out of the build by `out` in `.dockerignore`";
    f.problems("docker/Dockerfile", &["There is no `gone.txt` in the build context, the project folder", ignored])
        .await;
    // A file that comes and the unsaved text of the ignore file count at once.
    std::fs::write(f.root.join("gone.txt"), "").unwrap();
    f.problems("docker/Dockerfile", &[ignored]).await;
    let rules = f.open(".dockerignore").await;
    edit(&f.host.project("main").unwrap(), rules, "# none\n");
    f.problems("docker/Dockerfile", &[]).await;

    let labels = f.completion(doc, 1, 9).await;
    assert_eq!(labels, ["main.rs"]);
    let goto = ide_lsp::types::GotoKind::Definition;
    let found = ops::lsp::lsp_goto(&f.host, "main", doc, Pos::new(1, 12), goto).await.unwrap();
    assert_eq!(found.iter().map(|l| l.path.to_path_buf()).collect::<Vec<_>>(), [f.root.join("src/main.rs")]);
}

#[tokio::test(flavor = "multi_thread")]
async fn compose_and_its_dockerfile_know_each_other() {
    let compose = "services:\n  web:\n    build:\n      context: .\n      dockerfile: docker/Dockerfile\n      target: biuld\n    \
                   depends_on: [db]\n";
    let f = Fixture::new(&[
        ("compose.yaml", compose),
        ("docker/Dockerfile", "FROM a:1 AS build\nCOPY run.sh /x\n"),
        // Not in the context Compose gives.
        ("docker/run.sh", ""),
    ]);
    let doc = f.show("compose.yaml").await;
    let stage = "There is no stage `biuld` in `docker/Dockerfile`. Did you mean `build`?";
    f.problems("compose.yaml", &[stage, "There is no service `db`"]).await;
    let goto = ide_lsp::types::GotoKind::Definition;
    let found = ops::lsp::lsp_goto(&f.host, "main", doc, Pos::new(4, 20), goto).await.unwrap();
    assert_eq!(found[0].path.to_path_buf(), f.root.join("docker/Dockerfile"));
    f.show("docker/Dockerfile").await;
    let missing = "There is no `run.sh` in the build context, the project folder";
    f.problems("docker/Dockerfile", &[missing]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_misspelt_instruction_has_a_fix() {
    let f = Fixture::new(&[("Dockerfile", "FROM a:1\nRUM é && x\n")]);
    let doc = f.show("Dockerfile").await;
    f.problems("Dockerfile", &["Unknown instruction `RUM`. Did you mean `RUN`?"]).await;
    let at = ide_core::Range::point(Pos::new(1, 1));
    let actions = ops::lsp::lsp_code_actions(&f.host, "main", doc, at, Vec::new()).await.unwrap();
    assert_eq!(actions.iter().map(|a| a.title.as_str()).collect::<Vec<_>>(), ["Change to `RUN`"]);
    ops::lsp::lsp_apply_code_action(&f.host, "main", doc, actions[0].clone()).await.unwrap();
    let text = f.host.project("main").unwrap().documents.text_snapshot(doc).unwrap().text;
    assert_eq!(text, "FROM a:1\nRUN é && x\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn owners_and_ignore_rules_are_checked() {
    let f = Fixture::new(&[
        (".github/CODEOWNERS", "* @all\n/src/ @dev\n/old/ @dev\n"),
        (".gitignore", "build/\n!build/keep\n"),
        ("src/main.rs", ""),
    ]);
    let owners = f.show(".github/CODEOWNERS").await;
    f.problems(".github/CODEOWNERS", &["No file matches this path"]).await;
    let goto = ide_lsp::types::GotoKind::Definition;
    let found = ops::lsp::lsp_goto(&f.host, "main", owners, Pos::new(1, 2), goto).await.unwrap();
    assert_eq!(found[0].path.to_path_buf(), f.root.join("src/main.rs"));
    f.show(".gitignore").await;
    let closed = "Git does not look into `build/`, which `build/` on line 1 ignores. Ignore `build/*` instead";
    f.problems(".gitignore", &[closed]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_proto_sees_the_files_it_imports() {
    let common = "syntax = \"proto3\";\npackage common;\nmessage Money { int64 units = 1; }\n";
    let order = "syntax = \"proto3\";\nimport \"shop/common.proto\";\nmessage Order {\n  common.Money price = 1;\n  common.Many x = 2;\n}\n";
    let f = Fixture::new(&[("api/proto/shop/common.proto", common), ("api/proto/shop/order.proto", order)]);
    let doc = f.show("api/proto/shop/order.proto").await;
    f.problems("api/proto/shop/order.proto", &["Unknown type `common.Many`."]).await;
    let goto = ide_lsp::types::GotoKind::Definition;
    let found = ops::lsp::lsp_goto(&f.host, "main", doc, Pos::new(3, 11), goto).await.unwrap();
    assert!(found[0].path.ends_with("shop/common.proto"), "{found:?}");
    assert_eq!(found[0].range.start, Pos::new(2, 8));
    // The unsaved text of the other file counts.
    let other = f.open("api/proto/shop/common.proto").await;
    edit(
        &f.host.project("main").unwrap(),
        other,
        "syntax = \"proto3\";\npackage common;\nmessage Money {}\nmessage Many {}\n",
    );
    edit(&f.host.project("main").unwrap(), doc, &order.replace("x = 2", "y = 2"));
    f.problems("api/proto/shop/order.proto", &[]).await;
}

#[cfg(target_os = "linux")]
fn resident_kb() -> u64 {
    ide_core::memory::release_free_pages();
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|l| l.starts_with("RssAnon:")).unwrap();
    line.split_whitespace().nth(1).unwrap().parse().unwrap()
}

/// `cargo test -p ide-host --test lang memory -- --ignored --nocapture`
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "measurement: needs the network for SchemaStore"]
async fn memory_before_while_open_and_after() {
    let deployment = "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: a\nspec:\n  replicas: two\n";
    let files = [
        ("src/main.rs", "fn main() {}\n"),
        ("Cargo.toml", "[package]\nname = 1\n"),
        ("pyproject.toml", "[project]\nname = 1\n"),
        ("package.json", "{\"name\": 1}\n"),
        ("tsconfig.json", "{\"compilerOptions\": 1}\n"),
        (".github/workflows/ci.yml", "on: push\njobs: 1\n"),
        ("compose.yaml", "services: 1\n"),
        ("k8s/api.yaml", deployment),
    ];
    let f = Fixture::new(&files);
    // Only the real catalog knows these files.
    let cache = f._dir.path().canonicalize().unwrap().join("data/cache/json-schemas");
    std::fs::remove_file(ide_host::formats::copy_of(&cache, CATALOG)).unwrap();
    let formats = f.host.project("main").unwrap().formats.clone();
    formats.set_release_after(Duration::from_millis(500));
    f.show("src/main.rs").await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(f.state(), FormatsState::default());
    let start = resident_kb();
    println!("a Rust file open: {start} KB");
    let mut open = Vec::new();
    for (name, _) in &files[1..] {
        let before = f.events.lock().len();
        open.push(f.show(name).await);
        let path = f.root.join(name);
        let wrong = |d: &Diagnostic| d.message.starts_with("Incorrect type");
        let found = || f.events.lock()[before..].iter().any(|(p, items)| *p == path && items.iter().any(wrong));
        eventually(found, || format!("{name}: {:?}", f.events.lock().last())).await;
        println!("+ {name}: {} KB more than at the start", resident_kb().saturating_sub(start));
    }
    println!("{:?}", f.state());
    for doc in open {
        ops::doc::doc_close(&f.host, "main", doc).await.unwrap();
    }
    eventually(|| f.state() == FormatsState::default(), || format!("{:?}", f.state())).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    println!("all closed: {} KB more than at the start", resident_kb().saturating_sub(start));
}

/// HOCON, nginx and systemd units are read with the files around them.
#[tokio::test(flavor = "multi_thread")]
async fn a_configuration_of_several_files_is_one() {
    let f = Fixture::new(&[
        ("conf/application.conf", "db.host = a\nurl = ${db.host}\n"),
        ("conf/application.dev.conf", "db.hots = b\nurl = ${db.hosst}\n"),
        ("nginx/nginx.conf", "http {\n  include conf.d/*.conf;\n}\n"),
        ("nginx/conf.d/a.conf", "upstream shop { server a:1; }\n"),
        ("nginx/conf.d/b.conf", "server {\n  listen 80\n  location / { proxy_pass http://shop; }\n}\n"),
        ("units/a.service", "[Unit]\nAfter=b.service\n[Service]\nRestart=allways\n"),
        ("units/b.service", "[Unit]\nDescription=B\n"),
        ("plain.conf", "[a]\nb = 1\n"),
    ]);
    let dev = f.show("conf/application.dev.conf").await;
    let unknown = "No key `db.hosst` in this configuration; did you mean `db.host`?";
    f.problems("conf/application.dev.conf", &["`db.hots` is not in application.conf", unknown]).await;
    // The unsaved text of the other layer counts, and the problems follow it.
    let main = f.show("conf/application.conf").await;
    f.problems("conf/application.conf", &[]).await;
    let project = f.host.project("main").unwrap();
    edit(&project, main, "db.host = a\ndb.hots = c\ndb.hosst = d\nurl = ${db.host}\n");
    f.problems("conf/application.dev.conf", &[]).await;

    let line = |l: &ide_core::Location| (l.path.file_name().unwrap().to_str().unwrap().to_owned(), l.range.start.line);
    let goto = async |doc, line, col| {
        ops::lsp::lsp_goto(&f.host, "main", doc, Pos::new(line, col), ide_lsp::types::GotoKind::Definition).await
    };
    let found = goto(dev, 1, 12).await.unwrap();
    assert_eq!(found.iter().map(line).collect::<Vec<_>>(), [("application.conf".to_owned(), 2)]);
    assert!(f.completion(dev, 1, 8).await.contains(&"db.host".to_owned()));

    // On a key that several layers set: the other ones.
    let found = goto(dev, 0, 4).await.unwrap();
    assert_eq!(found.iter().map(line).collect::<Vec<_>>(), [("application.conf".to_owned(), 1)]);
    let marks = ops::lsp::lsp_document_highlights(&f.host, "main", main, Pos::new(0, 4)).await.unwrap();
    assert_eq!(marks.iter().map(|m| m.range.start.line).collect::<Vec<_>>(), [0, 3]);

    let site = f.show("nginx/conf.d/b.conf").await;
    f.problems("nginx/conf.d/b.conf", &["`;` is missing after `listen 80`"]).await;
    let found = goto(site, 2, 35).await.unwrap();
    assert_eq!(found.iter().map(line).collect::<Vec<_>>(), [("a.conf".to_owned(), 0)]);
    assert_eq!(f.completion(site, 2, 33).await, ["shop"]);

    let unit = f.show("units/a.service").await;
    f.problems("units/a.service", &["Unknown value `allways` of `Restart`; did you mean `always`?"]).await;
    let found = goto(unit, 1, 8).await.unwrap();
    assert_eq!(found.iter().map(line).collect::<Vec<_>>(), [("b.service".to_owned(), 0)]);

    let formats = project.formats.clone();
    formats.set_release_after(Duration::from_millis(50));
    for doc in [dev, main, site, unit] {
        ops::doc::doc_close(&f.host, "main", doc).await.unwrap();
    }
    eventually(|| f.state() == FormatsState::default(), || format!("{:?}", f.state())).await;
}

/// Checks publish while edits come in: neither may wait for the other for ever.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn edits_and_checks_do_not_block_each_other() {
    let f = Fixture::new(&[("app.yaml", "name: x\n")]);
    let doc = f.show("app.yaml").await;
    let project = f.host.project("main").unwrap();
    let edits = tokio::task::spawn_blocking(move || {
        for i in 0..2000 {
            edit(&project, doc, &format!("name: x{i}\n"));
            project.formats.reconfigure();
        }
    });
    tokio::time::timeout(Duration::from_secs(60), edits).await.expect("a deadlock").unwrap();
}

const MAPPED: &str = "[[jsonSchemas]]\nname = \"Event\"\nschema = \"event.json\"\nfiles = [\"*.jsonl\"]\n";
const EVENT: &str = r#"{"properties": {"id": {"type": "integer", "description": "Its number"}}, "required": ["id"]}"#;

#[tokio::test(flavor = "multi_thread")]
async fn records_are_checked_line_by_line() {
    let text = "\u{feff}{\"имя\": \"Ж\", \"n\": 1}\r\n\r\n{\"имя\": \"Ж\" \"n\": 2}\r\n{\"n\": 3";
    let f = Fixture::new(&[("log.ndjson", text), ("log.jsonl", "{}\n{\"id\": \"x\"}\n"), ("event.json", EVENT)]);
    let doc = f.show("log.ndjson").await;
    f.problems("log.ndjson", &["Expected comma.", "The last record is not complete yet."]).await;
    let at = f.events.lock().last().unwrap().1[0].range;
    assert_eq!((at.start, at.end), (Pos::new(2, 10), Pos::new(2, 11)));
    // Keys of the other records, and an edit that settles one line.
    edit(&f.host.project("main").unwrap(), doc, "{\"имя\": \"Ж\", \"n\": 1}\n{\"\"}\n");
    f.problems("log.ndjson", &["Colon expected."]).await;
    assert_eq!(f.completion(doc, 1, 2).await, ["имя", "n"]);
    let hover = ops::lsp::lsp_hover(&f.host, "main", RequestId::next(), doc, Pos::new(0, 0)).await.unwrap().unwrap();
    assert_eq!(hover.contents.value, "```json\n{\n  \"имя\": \"Ж\",\n  \"n\": 1\n}\n```");
    // A file that no mapping names has no schema.
    f.show("log.jsonl").await;
    f.problems("log.jsonl", &[]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mapped_schema_describes_every_record() {
    let text = "{\"id\": 1}\n{\"id\": \"x\"}\n\n{}\n";
    let f = Fixture::new(&[("log.jsonl", text), ("event.json", EVENT), (".openidea/settings.toml", MAPPED)]);
    let doc = f.show("log.jsonl").await;
    f.problems("log.jsonl", &["Incorrect type. Expected \"integer\".", "Missing property \"id\"."]).await;
    let schemas = ops::yaml::schemas(&f.host, "main", doc, false).await.unwrap().unwrap();
    assert_eq!(schemas.iter().map(|s| s.label()).collect::<Vec<_>>(), ["Event"]);
    let project = f.host.project("main").unwrap();
    edit(&project, doc, "{\"id\": 1}\n{\"id\": 2}\n\n{|}\n".replace('|', "").as_str());
    f.problems("log.jsonl", &["Missing property \"id\"."]).await;
    assert_eq!(f.completion(doc, 3, 1).await, ["id"]);
    // The schema changed: lines nobody touched are wrong now.
    let schema = f.root.join("event.json");
    std::fs::write(&schema, EVENT.replace("integer", "string")).unwrap();
    let later = std::time::SystemTime::now() + Duration::from_secs(5);
    std::fs::File::options().write(true).open(&schema).unwrap().set_modified(later).unwrap();
    edit(&project, doc, "{\"id\": 1}\n{\"id\": 2}\n\n{\"id\": \"a\"}\n");
    let wrong = "Incorrect type. Expected \"string\".";
    f.problems("log.jsonl", &[wrong, wrong]).await;
}

/// A log is written by another program while it is open, also one too large to be edited.
#[tokio::test(flavor = "multi_thread")]
async fn a_growing_log_of_any_size_is_checked() {
    use std::io::Write;
    for (name, megabytes) in [("small.jsonl", 0), ("large.jsonl", 6), ("huge.jsonl", 51)] {
        let f = Fixture::new(&[("README.md", "")]);
        let path = f.root.join(name);
        std::fs::write(&path, format!("{{\"a\": \"{}\"}}\n{{\"a\": 1,}}\n", "x".repeat(megabytes << 20))).unwrap();
        let doc = f.show(name).await;
        f.problems(name, &["Trailing comma."]).await;
        let project = f.host.project("main").unwrap();
        let grow = |more: &str| {
            std::fs::File::options().append(true).open(&path).unwrap().write_all(more.as_bytes()).unwrap();
            project.documents.on_disk_changed(std::slice::from_ref(&path));
        };
        grow("{\"msg\": \"нача");
        f.problems(name, &["Trailing comma.", "The last record is not complete yet."]).await;
        grow("ло\"}\n");
        f.problems(name, &["Trailing comma."]).await;
        grow("{\"msg\": }\n");
        f.problems(name, &["Trailing comma.", "Value expected."]).await;
        let line = f.events.lock().last().unwrap().1[1].range.start.line;
        assert_eq!(line, 3, "{name}");
        ops::doc::doc_close(&f.host, "main", doc).await.unwrap();
        f.problems(name, &[]).await;
        assert_eq!(f.state().documents, 0, "{name}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_record_is_formatted_on_its_line() {
    let f = Fixture::new(&[("a.jsonl", "{\"a\" :  1}  \n{\"b\": }\n"), ("b.jsonl", "{\"a\": 1}\n{\"a\":1}\n")]);
    let options = || ide_lsp::types::FormatOptions { tab_size: 2, insert_spaces: true, on_save: false, tool: None };
    let doc = f.show("a.jsonl").await;
    let edits = ops::lsp::lsp_format(&f.host, "main", doc, None, options()).await.unwrap();
    assert!(
        !edits.is_empty() && edits.iter().all(|e| e.range.end.line == 0 && !e.new_text.contains('\n')),
        "{edits:?}"
    );
    let tidy = f.show("b.jsonl").await;
    assert_eq!(ops::lsp::lsp_format(&f.host, "main", tidy, None, options()).await.unwrap(), []);
    let outline = ops::doc::commands::doc_outline(&f.host, "main", tidy).await.unwrap();
    assert_eq!(outline.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(), ["1", "2"]);
    assert!(ops::doc::commands::doc_folding(&f.host, "main", tidy).await.unwrap().is_empty());
    // Of a longer file the first records are listed, not the keys of them all.
    std::fs::write(f.root.join("c.jsonl"), "{\"a\": {\"b\": 1}}\n".repeat(260_000)).unwrap();
    let long = f.show("c.jsonl").await;
    assert_eq!(ops::doc::commands::doc_outline(&f.host, "main", long).await.unwrap().len(), 501);
}

/// Keys of Spring Boot from a jar in the local Maven repository: nothing is asked of a server or the network.
#[tokio::test(flavor = "multi_thread")]
async fn spring_boot_explains_its_keys_from_the_jars_that_are_here() {
    let pom = "<project><parent><groupId>org.springframework.boot</groupId>\
               <artifactId>spring-boot-starter-parent</artifactId><version>3.4.1</version></parent></project>";
    let metadata = r#"{"properties": [
        {"name": "server.port", "type": "java.lang.Integer", "description": "Server HTTP port.", "defaultValue": 8080},
        {"name": "server.address", "type": "java.net.InetAddress"}]}"#;
    let f = Fixture::new(&[
        ("pom.xml", pom),
        ("src/main/resources/application.yml", "server:\n  port: many\n  \n"),
        ("src/main/resources/application-dev.yml", "server:\n  port: ${PORT:8080}\nother:\n  key: 1\n"),
        ("src/main/resources/application.properties", "server.\n"),
        ("src/main/resources/messages.properties", "server.\n"),
    ]);
    let repository = f.root.join("../m2");
    let folder = repository.join("org/springframework/boot/spring-boot/3.4.1");
    std::fs::create_dir_all(&folder).unwrap();
    let mut jar = zip::ZipWriter::new(std::fs::File::create(folder.join("spring-boot-3.4.1.jar")).unwrap());
    jar.start_file("META-INF/spring-configuration-metadata.json", zip::write::SimpleFileOptions::default()).unwrap();
    std::io::Write::write_all(&mut jar, metadata.as_bytes()).unwrap();
    jar.finish().unwrap();
    let setting = serde_json::json!(repository.to_string_lossy()).to_string();
    let scope = ide_workspace::settings::SettingsScope::Global;
    ops::project::settings_set(&f.host, "main", scope, "languages.java.maven.localRepository".into(), setting).unwrap();

    let yaml = f.show("src/main/resources/application.yml").await;
    f.problems("src/main/resources/application.yml", &["Incorrect type. Expected \"integer\"."]).await;
    assert_eq!(f.completion(yaml, 2, 2).await, ["address"]);
    f.show("src/main/resources/application-dev.yml").await;
    f.problems("src/main/resources/application-dev.yml", &[]).await;
    let properties = f.show("src/main/resources/application.properties").await;
    assert_eq!(f.completion(properties, 0, 7).await, ["server.address", "server.port"]);
    let other = f.show("src/main/resources/messages.properties").await;
    assert_eq!(f.completion(other, 0, 7).await, [""; 0]);
}
