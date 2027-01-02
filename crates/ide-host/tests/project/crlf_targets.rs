//! Places in other files are the same whatever line ends either file has, also in unsaved text.

use crate::common;

use ide_core::{ChangeSet, DocId, Location, Pos, Range, RequestId, TextChange};
use ide_host::{Host, Project, ops};
use ide_lsp::types::GotoKind;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// What is asked at the caret.
#[derive(Clone, Copy, Debug)]
enum Ask {
    Goto,
    Usages,
    /// Navigate › Related Symbol.
    Koin,
    Jooq,
    Go,
}

/// GraphQL documents and Markdown files of all projects go together when one is closed: one test at a time.
static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The file and the place in it.
type Place = (String, Range);

/// The text without its marks, the caret and the marked places.
fn unmarked(marked: &str) -> (String, Option<Pos>, Vec<Range>) {
    let (mut text, mut caret, mut start, mut places) = (String::new(), None, Pos::default(), Vec::new());
    let mut at = Pos::default();
    for c in marked.chars() {
        match c {
            '¦' => caret = Some(at),
            '«' => start = at,
            '»' => places.push(Range::new(start, at)),
            c => {
                text.push(c);
                at =
                    if c == '\n' { Pos::new(at.line + 1, 0) } else { Pos::new(at.line, at.col + c.len_utf16() as u32) };
            }
        }
    }
    (text, caret, places)
}

struct Open {
    host: Host,
    root: PathBuf,
    _dir: tempfile::TempDir,
}

impl Open {
    /// A trusted project with these files, as they are given.
    fn new(files: &[(&str, String)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(dir.path()).unwrap();
        let root = base.join("app");
        for (name, text) in files {
            let path = root.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let host = Host::new(common::host_config(&base));
        host.trust.decide(&root, true, false).unwrap();
        host.open_project("main", &root).unwrap();
        Self { host, root, _dir: dir }
    }

    fn project(&self) -> Arc<Project> {
        self.host.project("main").unwrap()
    }

    async fn open(&self, name: &str) -> DocId {
        ops::doc::doc_open(&self.host, "main", self.root.join(name)).await.unwrap().id
    }

    fn insert(&self, doc: DocId, text: &str) {
        let documents = &self.project().documents;
        let changes = vec![TextChange { from: 0, to: 0, insert: text.into() }];
        documents.edit(doc, documents.version(doc).unwrap(), ChangeSet { changes }).unwrap();
    }

    /// What is found at `pos` in other files.
    async fn ask(&self, ask: Ask, name: &str, doc: DocId, pos: Pos) -> Vec<Place> {
        let (host, path) = (&self.host, self.root.join(name));
        let text = self.project().documents.text_of(&path).unwrap();
        let point = |path: &ide_core::IpcPath, pos| Location::file(path.to_path_buf(), Range::point(pos));
        let found = match ask {
            Ask::Goto => ops::lsp::lsp_goto(host, "main", doc, pos, GotoKind::Definition).await.unwrap_or_default(),
            Ask::Usages => {
                let (id, sink) = (RequestId::next(), ops::Channel::new(|_| {}));
                let found = ops::lsp::lsp_references(host, "main", id, doc, pos, false, true, false, sink).await;
                found.map(|f| f.locations).unwrap_or_default()
            }
            Ask::Koin => {
                let found = ops::koin::koin_related(host, "main", path.clone().into(), text, pos).await.unwrap();
                found.iter().map(|p| point(&p.path, p.pos)).collect()
            }
            Ask::Jooq => {
                let found = ops::jooq::jooq_migrations(host, "main", path.clone().into(), text, pos).await.unwrap();
                found.iter().map(|p| point(&p.path, p.pos)).collect()
            }
            Ask::Go => {
                assert!(self.project().index.wait_idle(Duration::from_secs(30)));
                ops::go_related::go_related(host, "main", path.clone().into(), text, pos.line).await.unwrap()
            }
        };
        let others = found.into_iter().filter(|l| l.path.to_path_buf() != path);
        let name = |l: &Location| l.path.strip_prefix(&self.root).unwrap().to_string_lossy().replace('\\', "/");
        let mut others: Vec<Place> = others.map(|l| (name(&l), l.range)).collect();
        others.sort();
        others
    }
}

fn crlf(text: &str) -> String {
    text.replace('\n', "\r\n")
}

/// Asks the first file at its caret `¦` for the places `«…»` in the others: with every mix of line ends, then with the other files opened and lines added above.
async fn same_places(ask: Ask, marked: &[(&str, &str)]) {
    let files: Vec<_> = marked.iter().map(|(name, text)| (*name, unmarked(text))).collect();
    let (asked, caret) = (files[0].0, files[0].1.1.expect("a caret"));
    let places = |added: u32| {
        let moved = |p: Pos| Pos::new(p.line + added, p.col);
        // An empty place at the start is the file, not a text in it.
        let place = |r: &Range| if *r == Range::default() { *r } else { Range::new(moved(r.start), moved(r.end)) };
        let of = files.iter().flat_map(|(name, (_, _, places))| places.iter().map(|r| (name.to_string(), place(r))));
        let mut places: Vec<Place> = of.collect();
        places.sort();
        places
    };
    for (own, other) in [(false, false), (true, true), (true, false), (false, true)] {
        let why = format!("{asked}, CRLF there: {own}, in the others: {other}");
        let written: Vec<(&str, String)> = files
            .iter()
            .map(|(name, (text, ..))| {
                let windows = if *name == asked { own } else { other };
                (*name, if windows { crlf(text) } else { text.clone() })
            })
            .collect();
        let app = Open::new(&written);
        let doc = app.open(asked).await;
        assert_eq!(app.ask(ask, asked, doc, caret).await, places(0), "{why}");

        for (name, _) in &files[1..] {
            let doc = app.open(name).await;
            app.insert(doc, "\n\n\n");
        }
        assert_eq!(app.ask(ask, asked, doc, caret).await, places(3), "{why}, not saved");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_heading_is_renamed_in_files_with_windows_line_ends() {
    let _one = ONE.lock().await;
    let files = ["README.md", "docs/guide.md", "docs/план работ.md", "notes/index.md", "notes/Keeper.md", "broken.md"];
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/markdown-app");
    let text = |name: &str| std::fs::read_to_string(fixture.join(name)).unwrap().replace("\r\n", "\n");
    for (own, other) in [(true, true), (true, false), (false, true)] {
        let end = |name: &str, text: String| {
            let windows = if name == "docs/guide.md" { own } else { other };
            if windows { crlf(&text) } else { text }
        };
        let written: Vec<(&str, String)> = files.iter().map(|name| (*name, end(name, text(name)))).collect();
        let app = Open::new(&written);
        let doc = app.open("docs/guide.md").await;
        let line = text("docs/guide.md").lines().position(|l| l == "## Set up").unwrap() as u32;
        let (id, name) = (RequestId::next(), "Установка".to_owned());
        let renamed = ops::lsp::lsp_rename(&app.host, "main", id, doc, Pos::new(line, 4), name).await.unwrap();
        ops::lsp::apply_workspace_edit(&app.host, "main", renamed.edit).await.unwrap();
        app.project().documents.save_all().unwrap();
        for file in files {
            let wanted =
                text(file).replace("## Set up", "## Установка").replace("guide.md#set-up)", "guide.md#установка)");
            let found = std::fs::read(app.root.join(file)).unwrap();
            assert_eq!(String::from_utf8(found).unwrap(), end(file, wanted), "{file}, CRLF: {own}, {other}");
        }
    }
}

/// An editor does not show the mark at the start of a file; on its first line it takes no column.
#[tokio::test(flavor = "multi_thread")]
async fn a_byte_order_mark_moves_nothing() {
    let _one = ONE.lock().await;
    let app = Open::new(&[
        ("guide.md", "# Set up\r\n".to_owned()),
        ("README.md", "\u{feff}[x](guide.md#set-up) y\r\n".to_owned()),
    ]);
    let doc = app.open("guide.md").await;
    let id = RequestId::next();
    let renamed = ops::lsp::lsp_rename(&app.host, "main", id, doc, Pos::new(0, 4), "Start".into()).await.unwrap();
    ops::lsp::apply_workspace_edit(&app.host, "main", renamed.edit).await.unwrap();
    app.project().documents.save_all().unwrap();
    let found = std::fs::read_to_string(app.root.join("README.md")).unwrap();
    assert_eq!(found, "\u{feff}[x](guide.md#start) y\r\n");
}

#[tokio::test(flavor = "multi_thread")]
async fn markdown() {
    let _one = ONE.lock().await;
    let guide = "# Guide\n\ntext\n\n## «Set up»\n";
    same_places(Ask::Goto, &[("README.md", "# A\n\n[x](docs/guide.md#set-¦up)\n"), ("docs/guide.md", guide)]).await;
    let readme = "# A\n\ntext\n\n[x](docs/guide.md#«set-up»)\n";
    same_places(Ask::Usages, &[("docs/guide.md", "# Guide\n\n## Set¦ up\n"), ("README.md", readme)]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn compose() {
    let dockerfile = "# One\n\nFROM a:1 AS «build»\nARG «VERSION»=1\n";
    let compose = |target: &str, arg: &str| {
        format!(
            "services:\n  web:\n    build:\n      context: .\n      target: {target}\n      args:\n        {arg}: 2\n"
        )
    };
    let stage = dockerfile.replace("«VERSION»", "VERSION");
    same_places(Ask::Goto, &[("compose.yaml", &compose("bu¦ild", "VERSION")), ("Dockerfile", &stage)]).await;
    let arg = dockerfile.replace("«build»", "build");
    same_places(Ask::Goto, &[("compose.yaml", &compose("build", "VER¦SION")), ("Dockerfile", &arg)]).await;

    let image = "services:\n  web:\n    image: a:${T¦AG}\n";
    same_places(Ask::Goto, &[("compose.yaml", image), (".env", "# Tags\n\nA=1\n«TAG»=2\n")]).await;
    let extends = "services:\n  web:\n    extends:\n      file: base.yaml\n      service: ba¦se\n";
    let base = "# Shared\nservices:\n  other:\n    image: a\n  «base»:\n    image: b\n";
    same_places(Ask::Goto, &[("compose.yaml", extends), ("base.yaml", base)]).await;
}

/// The name of a stage is the same in its Dockerfile and in every Compose file that builds it, wherever Rename starts.
#[tokio::test(flavor = "multi_thread")]
async fn a_stage_is_renamed_with_the_targets_of_compose() {
    let dockerfile = "# One\n\nFROM a:1 AS build\nRUN x\n\nFROM b:1\nCOPY --from=build /x /x\n";
    let service = |context: &str| format!("    build:\n      context: {context}\n      target: build\n");
    let compose = format!("# Shop\nservices:\n  web:\n{}  other:\n{}", service("."), service("other"));
    let quoted = "services:\n  web:\n    build: { context: .., target: \"build\" }\n  job:\n    build:\n      context: ..\n      target: ${STAGE}\n";
    let files = [
        ("Dockerfile", dockerfile),
        ("compose.yaml", &compose),
        ("deploy/docker-compose.prod.yml", quoted),
        ("other/Dockerfile", "FROM a:1 AS build\n"),
        ("notes.yaml", "target: build\n"),
    ];
    let wanted = [
        dockerfile.replace("AS build", "AS stage1").replace("--from=build", "--from=stage1"),
        compose.replacen("target: build", "target: stage1", 1),
        quoted.replace("\"build\"", "\"stage1\""),
        files[3].1.to_owned(),
        files[4].1.to_owned(),
    ];
    let starts = [("Dockerfile", Pos::new(2, 14)), ("Dockerfile", Pos::new(6, 14)), ("compose.yaml", Pos::new(5, 16))];
    for (asked, pos) in starts {
        for (own, other) in [(false, false), (true, true), (true, false), (false, true)] {
            let end = |name: &str, text: &str| {
                if if name == asked { own } else { other } { crlf(text) } else { text.to_owned() }
            };
            let written: Vec<_> = files.iter().map(|(name, text)| (*name, end(name, text))).collect();
            let app = Open::new(&written);
            let doc = app.open(asked).await;
            let why = format!("{asked}:{pos:?}, CRLF there: {own}, in the others: {other}");
            let range = ops::lsp::lsp_prepare_rename(&app.host, "main", doc, pos).await.unwrap().expect(&why);
            assert_eq!(range.end.col - range.start.col, 5, "{why}");
            let id = RequestId::next();
            let renamed = ops::lsp::lsp_rename(&app.host, "main", id, doc, pos, "stage1".into()).await.unwrap();
            ops::lsp::apply_workspace_edit(&app.host, "main", renamed.edit).await.unwrap();
            app.project().documents.save_all().unwrap();
            for ((name, _), wanted) in files.iter().zip(&wanted) {
                let found = std::fs::read_to_string(app.root.join(name)).unwrap();
                assert_eq!(found, end(name, wanted), "{name}; {why}");
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn usages_of_a_stage() {
    let compose = "# Shop\nservices:\n  web:\n    build:\n      context: .\n      target: «build»\n";
    same_places(Ask::Usages, &[("Dockerfile", "FROM a:1 AS bu¦ild\n"), ("compose.yaml", compose)]).await;
    let asked = compose.replace("«build»", "bu¦ild");
    let dockerfile = "# One\n\nFROM a:1 AS build\n\nFROM «build»\n";
    same_places(Ask::Usages, &[("compose.yaml", &asked), ("Dockerfile", dockerfile)]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn dockerfile_and_its_ignore_file() {
    let copy = "FROM a:1\nCOPY no¦tes.txt /x/\n";
    let ignore = "# Not in the image\n\n*.log\n«notes.txt»\n";
    same_places(Ask::Goto, &[("Dockerfile", copy), (".dockerignore", ignore), ("notes.txt", "«»a\n")]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn hocon() {
    let base = "# Shared\n\ndb {\n  «host» = a\n}\n";
    same_places(Ask::Goto, &[("application.conf", "include \"base.conf\"\nurl = ${db.ho¦st}\n"), ("base.conf", base)])
        .await;
    let uses = "# Developers\n\nurl = ${«db.host»}\n";
    same_places(Ask::Usages, &[("application.conf", "db {\n  ho¦st = a\n}\n"), ("application.dev.conf", uses)]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn nginx() {
    let site = "server {\n  location / { proxy_pass http://sh¦op; }\n}\n";
    let main = "events {}\nhttp {\n  include conf.d/*.conf;\n}\n";
    let shop = "# Servers\n\nupstream «shop» {\n  server a:1;\n}\n";
    same_places(Ask::Goto, &[("nginx/conf.d/b.conf", site), ("nginx/nginx.conf", main), ("nginx/conf.d/a.conf", shop)])
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn systemd() {
    let unit = "[Unit]\nAfter=b.ser¦vice\n";
    same_places(Ask::Goto, &[("units/a.service", unit), ("units/b.service", "«»[Unit]\nDescription=B\n")]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn justfiles() {
    let _one = ONE.lock().await;
    let more = "# More\n\nversion := '1'\n\n«lint»:\n    echo\n";
    same_places(Ask::Goto, &[("justfile", "import 'more.just'\n\nall: li¦nt\n"), ("more.just", more)]).await;
    same_places(Ask::Goto, &[("justfile", "mod more\n\nall: more::li¦nt\n"), ("more.just", more)]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn graphql() {
    let _one = ONE.lock().await;
    let schema = "type Query {\n  films: [Film!]!\n}\n\ntype Film {\n  «id»: ID!\n}\n";
    same_places(Ask::Goto, &[("q.graphql", "{\n  films {\n    i¦d\n  }\n}\n"), ("schema.graphqls", schema)]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn requirements() {
    let _one = ONE.lock().await;
    let files = [("requirements.txt", "flask==3\n-c lim¦its.txt\n"), ("limits.txt", "«»# Limits\nurllib3<2\n")];
    same_places(Ask::Goto, &files).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn proto() {
    let order = "syntax = \"proto3\";\nimport \"common.proto\";\nmessage Order {\n  common.Mo¦ney price = 1;\n}\n";
    let common = "syntax = \"proto3\";\npackage common;\n\nmessage «Money» {\n  int64 units = 1;\n}\n";
    same_places(Ask::Goto, &[("order.proto", order), ("common.proto", common)]).await;
}

/// A `$ref` into the file with the schemas, and back.
#[tokio::test(flavor = "multi_thread")]
async fn schemas_of_openapi() {
    let api = "openapi: 3.0.3\npaths:\n  /pets:\n    $ref: 'common.yaml#/Pe¦t'\n";
    let common = "# Shared\n\nError:\n  type: object\n«Pet»:\n  type: object\n";
    same_places(Ask::Goto, &[("openapi.yaml", api), ("common.yaml", common)]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn ktor_and_its_configuration() {
    let imports = "package com.example\n\nimport io.ktor.server.application.*\n\n";
    let code = format!("{imports}fun Application.module() {{\n    environment.config.property(\"db.u¦rl\")\n}}\n");
    let conf = "# Shop\n\ndb {\n  «url» = a\n}\n";
    let (app, file) = ("src/main/kotlin/App.kt", "src/main/resources/application.conf");
    same_places(Ask::Goto, &[(app, &code), (file, conf)]).await;
    let code = code.replace("\"db.u¦rl\"", "«\"db.url\"»");
    same_places(Ask::Usages, &[(file, "db {\n  u¦rl = a\n}\n"), (app, &code)]).await;
    let code = format!("{imports}fun Application.«module»() {{ }}\n");
    same_places(Ask::Goto, &[(file, "ktor.application.modules = [ com.example.AppKt.mod¦ule ]\n"), (app, &code)]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn jooq_and_its_migrations() {
    let code = "package com.example\n\nimport com.example.db.tables.references.ORDERS\n\nval a = ORDERS.STA¦TUS\n";
    let (create, alter) = (
        "-- Orders\n\ncreate table orders (\n    id bigint,\n    «»status int\n);\n",
        "-- Longer\n\nalter table orders\n    alter column «»status type bigint;\n",
    );
    let migrations = "src/main/resources/db/migration";
    let (v1, v2) = (format!("{migrations}/V1__a.sql"), format!("{migrations}/V2__b.sql"));
    same_places(Ask::Jooq, &[("src/main/kotlin/Orders.kt", code), (&v1, create), (&v2, alter)]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn koin() {
    let screen = "package com.example\n\nimport org.koin.core.component.*\n\nclass Api\n\nclass Screen : KoinComponent {\n    \
                  val api: Api by inj¦ect()\n}\n";
    let module = "package com.example\n\nimport org.koin.dsl.module\n\nval m = module {\n    «»single { Api() }\n}\n";
    let files = [("src/main/kotlin/Screen.kt", screen), ("src/main/kotlin/Modules.kt", module)];
    same_places(Ask::Koin, &files).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn grpc_in_go() {
    let proto = "syntax = \"proto3\";\n\nservice Library {\n  rpc Get¦Book(Id) returns (Book);\n}\n";
    let server = "package server\n\nimport pb \"example.com/a/gen/library\"\n\ntype Server struct {\n\t\
                  pb.UnimplementedLibraryServer\n}\n\nfunc (s *Server) «GetBook»() error {\n\treturn nil\n}\n";
    same_places(Ask::Go, &[("library.proto", proto), ("server/server.go", server)]).await;
}

/// The columns come from a struct in another file; the places are in the file itself.
#[tokio::test(flavor = "multi_thread")]
async fn go_jet_aliases() {
    let query = "package store\n\nimport . \"github.com/go-jet/jet/v2/postgres\"\n\n\
                 func (s *S) F(ctx context.Context) error {\n\
                 \tstmt := SELECT(table.Book.ID.AS(\"id\"), COUNT(STAR).AS(\"n\")).FROM(table.Book)\n\
                 \tquery, args := stmt.Sql()\n\tvar out Row\n\treturn s.db.Get(ctx, &out, query, args...)\n}\n";
    let row = "package store\n\ntype Row struct {\n\tID int `db:\"id\"`\n}\n";
    for row in [row.to_owned(), crlf(row)] {
        let app = Open::new(&[("store.go", crlf(query)), ("row.go", row)]);
        app.open("store.go").await;
        let path = app.root.join("store.go");
        let text = app.project().documents.text_of(&path).unwrap();
        let found = ops::gojet::go_jet_aliases(&app.host, "main", path.into(), text.clone()).await.unwrap();
        let found: Vec<_> = found.iter().map(|a| &text[a.from as usize..a.to as usize]).collect();
        assert_eq!(found, ["n"]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn sass_members() {
    let own = "@use 'colors';\n.a { color: colors.$accent; }\n";
    let (colors, _, places) = unmarked("// Colours\n\n$other: red;\n$«accent»: blue;\n");
    for (own, colors) in [(own.to_owned(), colors.clone()), (crlf(own), crlf(&colors)), (own.to_owned(), crlf(&colors))]
    {
        let app = Open::new(&[("a.scss", own), ("_colors.scss", colors)]);
        let doc = app.open("a.scss").await;
        let found = ops::nav::web_sass_members(&app.host, "main", doc).await.unwrap();
        let accent: Vec<_> = found.iter().filter(|m| m.name == "accent").map(|m| m.location.range).collect();
        assert_eq!(accent, places);
    }
}
