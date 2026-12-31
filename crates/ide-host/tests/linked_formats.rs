//! justfiles, GraphQL documents and requirements files, which are read together with other files of the project.

mod common;

use ide_core::{Diagnostic, DocId, IdeEvent, Pos, RequestId, Severity};
use ide_host::{Host, ops};
use ide_lsp::types::GotoKind;
use parking_lot::Mutex;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// What was reported, for which file.
type Reports = Arc<Mutex<Vec<(PathBuf, Vec<Diagnostic>)>>>;

/// The GraphQL documents of all projects go together when one is closed: one test at a time.
static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Fixture {
    host: Arc<Host>,
    root: PathBuf,
    events: Reports,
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
        let events = Reports::default();
        let mut config = common::host_config(&base);
        let seen = events.clone();
        config.sink_for = Box::new(move |_| {
            let seen = seen.clone();
            Arc::new(move |event: IdeEvent| {
                if let IdeEvent::Diagnostics { path, source, items } = event
                    && source.starts_with("openidea-")
                {
                    seen.lock().push((path.to_path_buf(), items));
                }
            })
        });
        let host = Arc::new(Host::new(config));
        host.trust.decide(&root, true, false).unwrap();
        host.open_project("main", &root).unwrap();
        Self { host, root, events, _dir: dir }
    }

    fn formats(&self) -> Arc<ide_host::formats::Formats> {
        self.host.project("main").unwrap().formats.clone()
    }

    async fn show(&self, name: &str) -> DocId {
        let doc = ops::doc::doc_open(&self.host, "main", self.root.join(name)).await.unwrap().id;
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

    async fn goto(&self, doc: DocId, line: u32, col: u32) -> Vec<(String, u32)> {
        let found = ops::lsp::lsp_goto(&self.host, "main", doc, Pos::new(line, col), GotoKind::Definition).await;
        let name = |path: PathBuf| path.strip_prefix(&self.root).unwrap().to_string_lossy().replace('\\', "/");
        found.unwrap_or_default().into_iter().map(|l| (name(l.path.to_path_buf()), l.range.start.line)).collect()
    }

    async fn completion(&self, doc: DocId, line: u32, col: u32) -> Vec<String> {
        let (pos, early) = (Pos::new(line, col), ops::Channel::new(|_| {}));
        let list = ops::lsp::lsp_completion(&self.host, "main", RequestId::next(), doc, pos, None, early).await;
        list.map(|l| l.items.into_iter().map(|i| i.label).collect()).unwrap_or_default()
    }

    async fn hover(&self, doc: DocId, line: u32, col: u32) -> String {
        let hover = ops::lsp::lsp_hover(&self.host, "main", RequestId::next(), doc, Pos::new(line, col)).await;
        hover.ok().flatten().map(|h| h.contents.value).unwrap_or_default()
    }

    fn edit(&self, doc: DocId, text: &str) {
        let project = self.host.project("main").unwrap();
        let version = project.documents.version(doc).unwrap();
        let len = project.documents.text_snapshot(doc).unwrap().text.encode_utf16().count() as u32;
        let changes = vec![ide_core::TextChange { from: 0, to: len, insert: text.into() }];
        project.documents.edit(doc, version, ide_core::ChangeSet { changes }).unwrap();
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

const SCHEMA: &str = "type Query {\n  \"Every film.\"\n  films: [Film!]!\n}\ntype Film {\n  id: ID!\n}\n";

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_read_until_a_file_is_shown_and_all_of_it_goes_with_the_last_one() {
    let _one = ONE.lock().await;
    let f = Fixture::new(&[
        ("schema.graphql", SCHEMA),
        ("q.graphql", "{ films { id } }\n"),
        ("justfile", "a:\n"),
        ("requirements.txt", "flask\n"),
    ]);
    let formats = f.formats();
    formats.set_release_after(Duration::from_millis(50));
    let project = f.host.project("main").unwrap();
    assert!(project.index.wait_idle(Duration::from_secs(20)));
    // Opened, but not on screen.
    let open = ops::doc::doc_open(&f.host, "main", f.root.join("q.graphql")).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!formats.state().started && !ide_formats::graphql::is_held(&f.root));

    // Another format doesn't wake GraphQL.
    let just = f.show("justfile").await;
    f.problems("justfile", &[]).await;
    assert!(formats.state().started && !ide_formats::graphql::is_held(&f.root));

    ops::doc::doc_shown(&f.host, "main", open.id).await.unwrap();
    f.problems("q.graphql", &[]).await;
    assert!(ide_formats::graphql::is_held(&f.root));

    project.documents.close(open.id);
    eventually(|| !ide_formats::graphql::is_held(&f.root), || format!("{:?}", formats.state())).await;
    assert!(formats.state().started);
    project.documents.close(just);
    eventually(|| !formats.state().started, || format!("{:?}", formats.state())).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_of_the_schema_reaches_the_operations() {
    let _one = ONE.lock().await;
    let f = Fixture::new(&[("schema.graphql", SCHEMA), ("q.graphql", "{ films { id title } }\n")]);
    let unknown = "Cannot query field \"title\" on type \"Film\".";
    let doc = f.show("q.graphql").await;
    f.problems("q.graphql", &[unknown]).await;
    assert_eq!(f.goto(doc, 0, 4).await, [("schema.graphql".to_owned(), 2)]);
    assert!(f.hover(doc, 0, 4).await.contains("Every film."));
    assert!(f.completion(doc, 0, 10).await.contains(&"id".to_owned()));

    // In the editor, not saved.
    let more = SCHEMA.replace("id: ID!", "id: ID!\n  title: String");
    let schema = f.show("schema.graphql").await;
    f.edit(schema, &more);
    f.problems("q.graphql", &[]).await;
    f.edit(schema, SCHEMA);
    f.problems("q.graphql", &[unknown]).await;

    // In another file, on disk.
    std::fs::write(f.root.join("more.graphql"), "extend type Film {\n  title: String\n}\n").unwrap();
    f.problems("q.graphql", &[]).await;
    std::fs::remove_file(f.root.join("more.graphql")).unwrap();
    f.problems("q.graphql", &[unknown]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_justfile_is_read_with_its_imports() {
    let _one = ONE.lock().await;
    let f = Fixture::new(&[
        ("justfile", "import 'more.just'\n\n# Everything.\nall target: lint tset\n    echo {{ target }}\n"),
        ("more.just", "lint:\n"),
    ]);
    let doc = f.show("justfile").await;
    f.problems("justfile", &["recipe `all` has unknown dependency `tset`"]).await;
    assert_eq!(f.goto(doc, 3, 14).await, [("more.just".to_owned(), 0)]);
    assert_eq!(f.goto(doc, 0, 10).await, [("more.just".to_owned(), 0)]);
    assert_eq!(f.goto(doc, 4, 14).await, [("justfile".to_owned(), 3)]);
    assert!(f.hover(doc, 3, 1).await.contains("Everything."));
    assert_eq!(f.completion(doc, 3, 13).await, ["lint"]);
    let more = f.show("more.just").await;
    f.edit(more, "lint:\ntset:\n");
    f.problems("justfile", &[]).await;
    // Not saved: closing it brings the file on disk back.
    f.host.project("main").unwrap().documents.close(more);
    f.problems("justfile", &["recipe `all` has unknown dependency `tset`"]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn requirements_are_read_with_what_they_include() {
    let _one = ONE.lock().await;
    let f = Fixture::new(&[
        ("requirements.txt", "-c limits.txt\r\nflask=3\r\nurllib3>=2\r\n"),
        ("limits.txt", "urllib3<2\r\n"),
        ("notes.txt", "just some = words\n"),
    ]);
    let doc = f.show("requirements.txt").await;
    let conflict = "No version of urllib3 fits both this and the constraint urllib3<2 in limits.txt.";
    f.problems("requirements.txt", &["There is no operator =; write flask==3.", conflict]).await;
    let place = f.events.lock().last().map(|(_, items)| (items[1].range.start, items[1].severity)).unwrap();
    assert_eq!(place, (Pos::new(2, 0), Severity::Error));
    assert_eq!(f.goto(doc, 0, 5).await, [("limits.txt".to_owned(), 0)]);
    f.show("notes.txt").await;
    assert_eq!(f.formats().state().documents, 1);
}

/// Turned on in the settings, graphql-lsp takes the IDE's place.
#[tokio::test(flavor = "multi_thread")]
async fn the_server_can_be_had_instead() {
    let _one = ONE.lock().await;
    let f = Fixture::new(&[("q.graphql", "{ films \n")]);
    f.show("q.graphql").await;
    f.problems("q.graphql", &["Expected `}`, got end of file."]).await;
    let servers = |f: &Fixture| {
        let project = f.host.project("main").unwrap();
        let config = project.languages.get(&ide_core::LanguageId::new("graphql")).unwrap();
        let all = ide_sdk::apply::language_servers("graphql", &config.language_servers, &project.settings.effective());
        all.into_iter().map(|s| s.name).collect::<Vec<_>>()
    };
    assert_eq!(servers(&f), ["biome"]);
    let user = ide_workspace::SettingsScope::Global;
    let on = serde_json::json!({ "enabled": true }).to_string();
    ops::project::settings_set(&f.host, "main", user, "languageServers.graphql-lsp".into(), on).unwrap();
    f.problems("q.graphql", &[]).await;
    assert_eq!(servers(&f), ["graphql-lsp", "biome"]);
    eventually(|| f.formats().state().documents == 0, || format!("{:?}", f.formats().state())).await;
}
