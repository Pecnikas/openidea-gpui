//! justfiles, GraphQL documents, requirements files and Markdown, which are read together with other files of the project.

use crate::common;

use ide_core::{Diagnostic, DocId, IdeEvent, Pos, RequestId, Severity};
use ide_host::{Host, ops};
use ide_lsp::types::GotoKind;
use parking_lot::Mutex;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// What was reported, for which file.
type Reports = Arc<Mutex<Vec<(PathBuf, Vec<Diagnostic>)>>>;

/// The messages of the last report of each inspection of Markdown.
type Links = Arc<Mutex<BTreeMap<(PathBuf, String), Vec<String>>>>;

/// The GraphQL documents and Markdown files of all projects go together when one is closed: one test at a time.
static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Fixture {
    host: Arc<Host>,
    root: PathBuf,
    events: Reports,
    links: Links,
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
        let links = Links::default();
        let (seen, linked) = (events.clone(), links.clone());
        config.sink_for = Box::new(move |_| {
            let (seen, linked) = (seen.clone(), linked.clone());
            Arc::new(move |event: IdeEvent| {
                if let IdeEvent::Diagnostics { path, source, items } = &event
                    && source.starts_with("markdown-")
                {
                    let messages = items.iter().map(|d| d.message.clone()).collect();
                    linked.lock().insert((path.to_path_buf(), source.clone()), messages);
                }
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
        Self { host, root, events, links, _dir: dir }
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

    /// The last problems of the file's links, once they are `wanted`: the inspection and the message.
    async fn links(&self, name: &str, wanted: &[(&str, &str)]) {
        let path = self.root.join(name);
        let last = || {
            let links = self.links.lock();
            let of = links.iter().filter(|((p, _), _)| *p == path);
            of.flat_map(|((_, source), all)| all.iter().map(|m| (source.clone(), m.clone()))).collect::<Vec<_>>()
        };
        let checked = || self.links.lock().keys().any(|(p, _)| *p == path);
        let same = |found: Vec<(String, String)>| {
            found.iter().map(|(a, b)| (a.as_str(), b.as_str())).eq(wanted.iter().copied())
        };
        eventually(|| checked() && same(last()), || format!("{name}: {:?}, wanted {wanted:?}", last())).await;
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

const FILE: &str = "markdown-missing-file";
const HEADING: &str = "markdown-missing-heading";

#[tokio::test(flavor = "multi_thread")]
async fn no_markdown_is_read_until_one_is_shown_and_all_of_it_goes_with_the_last_one() {
    let _one = ONE.lock().await;
    let f = Fixture::new(&[("README.md", "# A\n\n[b](b.md#b)\n"), ("b.md", "# B\n"), ("justfile", "a:\n")]);
    let formats = f.formats();
    formats.set_release_after(Duration::from_millis(50));
    let project = f.host.project("main").unwrap();
    assert!(project.index.wait_idle(Duration::from_secs(20)));
    let open = ops::doc::doc_open(&f.host, "main", f.root.join("README.md")).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!formats.state().started && !ide_formats::markdown::is_held(&f.root));
    // Neither another format nor a changed file wakes it.
    let just = f.show("justfile").await;
    f.problems("justfile", &[]).await;
    std::fs::write(f.root.join("b.md"), "# B\n\ntext\n").unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!ide_formats::markdown::is_held(&f.root));

    ops::doc::doc_shown(&f.host, "main", open.id).await.unwrap();
    f.links("README.md", &[]).await;
    assert!(ide_formats::markdown::is_held(&f.root));
    project.documents.close(open.id);
    eventually(|| !ide_formats::markdown::is_held(&f.root), || format!("{:?}", formats.state())).await;
    assert!(formats.state().started);
    project.documents.close(just);
    eventually(|| !formats.state().started, || format!("{:?}", formats.state())).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn links_follow_the_files_they_lead_to() {
    let _one = ONE.lock().await;
    let f = Fixture::new(&[
        ("README.md", "# A\r\n\r\n[b](docs/b.md#two) [c](docs/c.png) [d][e]\r\n"),
        ("docs/b.md", "# One\n\nText.\n"),
    ]);
    let no_heading = (HEADING, "There is no heading \"two\" in \"docs/b.md\"");
    let no_file = (FILE, "File \"docs/c.png\" does not exist");
    let no_label = ("markdown-undefined-label", "Link label \"e\" is not defined");
    let doc = f.show("README.md").await;
    f.links("README.md", &[no_file, no_heading, no_label]).await;
    assert_eq!(f.goto(doc, 2, 8).await, [("docs/b.md".to_owned(), 0)]);

    // In the editor, not saved.
    let other = f.show("docs/b.md").await;
    f.edit(other, "# One\n\n## Two\n\nMore.\n");
    f.links("README.md", &[no_file, no_label]).await;
    assert_eq!(f.goto(doc, 2, 8).await, [("docs/b.md".to_owned(), 2)]);
    assert!(f.hover(doc, 2, 8).await.contains("More."));
    assert_eq!(f.completion(doc, 2, 14).await, ["one", "two"]);
    f.host.project("main").unwrap().documents.close(other);
    f.links("README.md", &[no_file, no_heading, no_label]).await;

    // On disk.
    std::fs::write(f.root.join("docs/c.png"), "").unwrap();
    f.links("README.md", &[no_heading, no_label]).await;
    std::fs::rename(f.root.join("docs"), f.root.join("other")).unwrap();
    f.links("README.md", &[(FILE, "File \"docs/b.md\" does not exist"), no_file, no_label]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_heading_is_renamed_in_the_files_that_link_to_it() {
    let _one = ONE.lock().await;
    let f = Fixture::new(&[
        ("guide.md", "# Guide\n\n[x](#set-up)\n\n## Set up\n"),
        ("docs/a.md", "[x](../guide.md#set-up) [y](../guide.md#gudie)\n"),
    ]);
    let doc = f.show("guide.md").await;
    f.links("guide.md", &[]).await;
    let (at, partial) = (Pos::new(4, 5), ops::Channel::new(|_| {}));
    let found =
        ops::lsp::lsp_references(&f.host, "main", RequestId::next(), doc, at, false, true, false, partial).await;
    let found: Vec<_> = found.unwrap().locations.into_iter().map(|l| (l.path.to_path_buf(), l.range.start)).collect();
    assert_eq!(found, [(f.root.join("docs/a.md"), Pos::new(0, 16)), (f.root.join("guide.md"), Pos::new(2, 5))]);

    let range = ops::lsp::lsp_prepare_rename(&f.host, "main", doc, at).await.unwrap().unwrap();
    assert_eq!((range.start, range.end), (Pos::new(4, 3), Pos::new(4, 9)));
    let renamed =
        ops::lsp::lsp_rename(&f.host, "main", RequestId::next(), doc, range.start, "Установка".into()).await.unwrap();
    ops::lsp::apply_workspace_edit(&f.host, "main", renamed.edit).await.unwrap();
    let project = f.host.project("main").unwrap();
    let text = |name: &str| project.text_of(&f.root.join(name)).unwrap();
    assert_eq!(text("guide.md"), "# Guide\n\n[x](#установка)\n\n## Установка\n");
    assert_eq!(text("docs/a.md"), "[x](../guide.md#установка) [y](../guide.md#gudie)\n");

    // The fix says which inspection it is of.
    let other = f.show("docs/a.md").await;
    f.links("docs/a.md", &[(HEADING, "There is no heading \"gudie\" in \"../guide.md\"")]).await;
    let at = Pos::new(0, 44);
    let actions = ops::lsp::lsp_code_actions(&f.host, "main", other, ide_core::Range::new(at, at), Vec::new()).await;
    let actions: Vec<_> = actions.unwrap().into_iter().map(|a| (a.title, a.diagnostics[0].server.clone())).collect();
    assert_eq!(actions, [("Change to \"guide\"".to_owned(), Some(HEADING.to_owned()))]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_heading_that_moved_since_is_not_renamed() {
    let _one = ONE.lock().await;
    let f = Fixture::new(&[("guide.md", "# Old\n")]);
    let doc = f.show("guide.md").await;
    f.links("guide.md", &[]).await;
    let at = Pos::new(0, 3);
    let renamed = ops::lsp::lsp_rename(&f.host, "main", RequestId::next(), doc, at, "Title".into()).await.unwrap().edit;
    f.edit(doc, "# New\n# Old\n");
    let refused = ops::lsp::apply_workspace_edit(&f.host, "main", renamed).await.unwrap_err();
    assert_eq!(refused.kind, ide_core::error::ErrorKind::OutOfSync);
    let project = f.host.project("main").unwrap();
    assert_eq!(project.documents.text_snapshot(doc).unwrap().text, "# New\n# Old\n");
}

/// A server that the settings name takes the IDE's place, whichever of the two it is.
#[tokio::test(flavor = "multi_thread")]
async fn a_markdown_server_can_be_had_instead() {
    let _one = ONE.lock().await;
    for name in ["marksman", "markdown-oxide"] {
        let f = Fixture::new(&[("README.md", "[a](b.md)\n")]);
        let servers = || {
            let project = f.host.project("main").unwrap();
            let config = project.languages.get(&ide_core::LanguageId::new("markdown")).unwrap();
            let all = &config.language_servers;
            let all = ide_sdk::apply::language_servers("markdown", all, &project.settings.effective());
            all.into_iter().map(|s| s.name).collect::<Vec<_>>()
        };
        assert_eq!(servers(), <[&str; 0]>::default());
        f.show("README.md").await;
        f.links("README.md", &[(FILE, "File \"b.md\" does not exist")]).await;
        let user = ide_workspace::SettingsScope::Global;
        let on = serde_json::json!({ "enabled": true }).to_string();
        ops::project::settings_set(&f.host, "main", user, format!("languageServers.{name}"), on).unwrap();
        f.links("README.md", &[]).await;
        assert_eq!(servers(), [name]);
        eventually(|| f.formats().state().documents == 0, || format!("{:?}", f.formats().state())).await;
    }
}
