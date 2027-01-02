use super::*;
use crate::ops;
use ide_core::RequestId;
use ide_lsp::types::GotoKind;

struct Shop {
    host: Host,
    root: PathBuf,
    _tmp: tempfile::TempDir,
}

const IMPORTS: &str = "package com.example\nimport io.ktor.server.application.*\n";

/// A trusted project with these files.
fn shop(files: &[(&str, &str)]) -> Shop {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap().join("shop");
    for (name, text) in files {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let host = Host::new(crate::HostConfig::for_test(tmp.path()));
    host.trust.decide(&root, true, false).unwrap();
    host.open_project("main", &root).unwrap();
    Shop { host, root, _tmp: tmp }
}

impl Shop {
    /// The document and the position after `before` in it.
    async fn at(&self, file: &str, before: &str) -> (DocId, Pos) {
        let path = self.root.join(file);
        let doc = ops::doc::doc_open(&self.host, "main", path.clone()).await.unwrap().id;
        let text = std::fs::read_to_string(path).unwrap();
        let offset = text.find(before).unwrap_or_else(|| panic!("{before}")) + before.len();
        (doc, TextIndex::new(&text).pos(offset))
    }

    fn shown(&self, found: Vec<Location>) -> Vec<String> {
        let place = |l: &Location| {
            let path = l.path.0.strip_prefix(&self.root).unwrap().to_string_lossy().replace('\\', "/");
            format!("{path}:{}:{}-{}", l.range.start.line, l.range.start.col, l.range.end.col)
        };
        found.iter().map(place).collect()
    }

    async fn definition(&self, file: &str, before: &str) -> Vec<String> {
        let (doc, pos) = self.at(file, before).await;
        let found = ops::lsp::lsp_goto(&self.host, "main", doc, pos, GotoKind::Definition).await;
        self.shown(found.unwrap_or_default())
    }

    async fn usages(&self, file: &str, before: &str) -> Vec<String> {
        let (doc, pos) = self.at(file, before).await;
        let sink = ops::Channel::new(|_| {});
        let id = RequestId::next();
        let found = ops::lsp::lsp_references(&self.host, "main", id, doc, pos, false, true, false, sink).await;
        self.shown(found.map(|f| f.locations).unwrap_or_default())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_key_and_the_code_that_reads_it_lead_to_each_other() {
    let app = format!(
        "{IMPORTS}fun Application.module() {{\n    val url = environment.config.property(\"db.url\")\n    val user = environment.config.config(\"db\").property(\"user\")\n    val none = environment.config.property(\"db.none\")\n}}\n"
    );
    let shop = shop(&[
        ("app/src/main/kotlin/App.kt", &app),
        ("app/src/main/resources/application.conf", "db {\n  url = \"a\"\n  user = b\n}\n"),
        ("app/src/main/resources/application-dev.conf", "db.url = \"c\"\n"),
        ("other/src/main/resources/application.conf", "db.url = other\ndb.none = 1\n"),
        ("other/src/main/kotlin/Other.kt", &app),
    ]);
    let source = "app/src/main/kotlin/App.kt";
    let conf = "app/src/main/resources/application.conf";
    let dev = "app/src/main/resources/application-dev.conf";
    let both = [format!("{conf}:1:2-5"), format!("{dev}:0:3-6")];
    assert_eq!(shop.definition(source, "property(\"db").await, both);
    assert_eq!(shop.definition(source, "property(\"us").await, [format!("{conf}:2:2-6")]);
    assert_eq!(shop.definition(source, "config(\"d").await, [format!("{conf}:0:0-2")]);
    // Only the other module has this one, and it runs by itself.
    assert_eq!(shop.definition(source, "property(\"db.no").await, Vec::<String>::new());
    assert_eq!(shop.definition(source, "environment.con").await, Vec::<String>::new());

    let user = format!("{source}:4:56-62");
    assert_eq!(shop.usages(conf, "  us").await, [format!("{conf}:2:2-6"), user.clone()]);
    assert_eq!(shop.definition(conf, "  us").await, [user]);
    let used = shop.usages(conf, "  ur").await;
    assert!(used.contains(&format!("{source}:3:42-50")) && used.contains(&format!("{dev}:0:3-6")), "{used:?}");
    assert!(!used.iter().any(|u| u.starts_with("other/")), "{used:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_keys_and_modules_of_a_yaml_configuration_are_connected() {
    let app = format!("{IMPORTS}fun Application.module() {{\n    environment.config.property(\"db.url\")\n}}\n");
    let yaml =
        "ktor:\n  application:\n    modules:\n      - com.example.AppKt.module\ndb:\n  url: \"$DB_URL:jdbc:x\"\n";
    let shop = shop(&[
        ("app/src/main/kotlin/App.kt", &app),
        ("app/src/main/resources/application.yaml", yaml),
        ("app/src/main/resources/application-dev.yaml", "db:\n  url: jdbc:y\n"),
        ("spring/src/main/resources/application.yaml", "db:\n  url: other\n"),
        ("lib/src/main/kotlin/Lib.kt", &app.replace("module()", "lib()")),
    ]);
    let (source, file) = ("app/src/main/kotlin/App.kt", "app/src/main/resources/application.yaml");
    let keys = [format!("{file}:5:2-5"), "app/src/main/resources/application-dev.yaml:1:2-5".to_owned()];
    assert_eq!(shop.definition(source, "property(\"db").await, keys);
    assert_eq!(shop.definition("lib/src/main/kotlin/Lib.kt", "property(\"db").await, keys);
    assert_eq!(shop.definition(file, "- com.exa").await, [format!("{source}:2:16-22")]);
    let uses = [format!("{source}:3:32-40"), "lib/src/main/kotlin/Lib.kt:3:32-40".to_owned()];
    assert_eq!(shop.definition(file, "  ur").await, uses);
    assert_eq!(shop.usages(file, "  ur").await, uses);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plugins_and_providers_lead_to_their_settings() {
    let auth = "import io.ktor.server.auth.*\n";
    let app = format!(
        "{IMPORTS}{auth}class TimerConfig(config: Any)\nval Timer = createApplicationPlugin(\"Timer\", \"http.timer\", ::TimerConfig) {{ }}\nfun Application.module() {{\n    install(Timer)\n    install(Authentication) {{\n        basic(\"admin\") {{ }}\n    }}\n}}\n"
    );
    let routes = format!("{IMPORTS}{auth}fun Route.orders() {{\n    authenticate(\"admin\") {{ }}\n}}\n");
    let shop = shop(&[
        ("src/main/kotlin/App.kt", &app),
        ("src/main/kotlin/Routes.kt", &routes),
        ("src/main/resources/application.conf", "http.timer { header = X }\n"),
    ]);
    let (source, own) = ("src/main/kotlin/App.kt", "src/main/kotlin/Routes.kt");
    assert_eq!(shop.definition(own, "authenticate(\"ad").await, [format!("{source}:8:14-21")]);
    assert_eq!(shop.definition(source, "\"http.ti").await, ["src/main/resources/application.conf:0:5-10"]);
    let related = async |file: &str, before: &str| {
        let (_, pos) = shop.at(file, before).await;
        let path = shop.root.join(file);
        let text = std::fs::read_to_string(&path).unwrap();
        let found = ktor_related(&shop.host, "main", path.into(), text, pos).await.unwrap();
        found.into_iter().map(|p| p.text).collect::<Vec<_>>()
    };
    assert_eq!(related(source, "install(Ti").await, ["class TimerConfig(config: Any)", "http.timer { header = X }"]);
    assert_eq!(related(own, "authent").await, ["basic(\"admin\") { }"]);
    assert_eq!(related(source, "        bas").await, ["authenticate(\"admin\") { }"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unsaved_text_and_a_new_file_count() {
    let app = format!("{IMPORTS}fun Application.module() {{\n    environment.config.property(\"db.url\")\n}}\n");
    let shop = shop(&[("src/main/kotlin/App.kt", &app)]);
    let source = "src/main/kotlin/App.kt";
    assert_eq!(shop.definition(source, "property(\"db").await, Vec::<String>::new());
    let conf = shop.root.join("src/main/resources/application.conf");
    std::fs::create_dir_all(conf.parent().unwrap()).unwrap();
    std::fs::write(&conf, "db.url = a\n").unwrap();
    routes::sources_changed(&shop.root, [&conf]);
    assert_eq!(shop.definition(source, "property(\"db").await, ["src/main/resources/application.conf:0:3-6"]);

    let doc = ops::doc::doc_open(&shop.host, "main", conf).await.unwrap().id;
    let changes = vec![ide_core::TextChange { from: 0, to: 0, insert: "# one more line\n".into() }];
    ops::doc::doc_edit(&shop.host, "main", doc, 0, ide_core::ChangeSet { changes }).await.unwrap();
    assert_eq!(shop.definition(source, "property(\"db").await, ["src/main/resources/application.conf:1:3-6"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_module_of_the_configuration_leads_to_its_function() {
    let app = format!("{IMPORTS}fun Application.module() {{ }}\n");
    let twice = format!("{app}fun Application.module(a: Int) {{ }}\n");
    let conf = "ktor.application.modules = [ com.example.AppKt.module, com.example.TwiceKt.module, \"com.example.NoKt.module\" ]\nother = [ com.example.AppKt.module ]\n";
    let shop = shop(&[
        ("src/main/kotlin/App.kt", &app),
        ("src/main/kotlin/Twice.kt", &twice),
        ("src/main/resources/application.conf", conf),
    ]);
    let file = "src/main/resources/application.conf";
    assert_eq!(shop.definition(file, "[ com.exa").await, ["src/main/kotlin/App.kt:2:16-22"]);
    for none in ["module, com.exa", "TwiceKt.module, \"com", "other = [ com"] {
        assert_eq!(shop.definition(file, none).await, Vec::<String>::new(), "{none}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_code_of_a_library_reads_the_only_configuration_there_is() {
    let code = "package com.example\nimport com.typesafe.config.ConfigFactory\nval url = ConfigFactory.load().getString(\"db.url\")\n";
    let mut files = vec![
        ("lib/src/main/kotlin/Db.kt", code),
        ("app/src/main/resources/application.conf", "db.url = a\n"),
        ("app/src/test/resources/application.conf", "db.url = t\n"),
        ("app/src/test/kotlin/Db.kt", code),
    ];
    let one = shop(&files);
    let main = "app/src/main/resources/application.conf:0:3-6";
    assert_eq!(one.definition("lib/src/main/kotlin/Db.kt", "getString(\"db").await, [main]);
    let tests = one.definition("app/src/test/kotlin/Db.kt", "getString(\"db").await;
    assert_eq!(tests, ["app/src/test/resources/application.conf:0:3-6", main]);
    files.push(("web/src/main/resources/application.conf", "db.url = b\n"));
    let two = shop(&files);
    assert_eq!(two.definition("lib/src/main/kotlin/Db.kt", "getString(\"db").await, Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn files_with_windows_line_ends_and_cyrillic_names_are_read() {
    let app = format!(
        "{IMPORTS}import io.ktor.client.*\nimport io.ktor.client.request.*\nimport io.ktor.server.routing.*\n\nfun Application.модуль() {{\n    environment.config.property(\"база.адрес\")\n    routing {{\n        get(\"/заказы/{{id}}\") {{ }}\n    }}\n}}\nsuspend fun HttpClient.заказ() = get(\"/заказы/1\")\n"
    )
    .replace('\n', "\r\n");
    let conf = "база {\r\n  адрес = \"a\"\r\n}\r\nktor.application.modules = [ \"com.example.ЗаказыKt.модуль\" ]\r\n";
    let shop = shop(&[("src/main/kotlin/заказы.kt", &app), ("src/main/resources/application.conf", conf)]);
    let (source, conf) = ("src/main/kotlin/заказы.kt", "src/main/resources/application.conf");
    assert_eq!(shop.definition(source, "property(\"ба").await, [format!("{conf}:1:2-7")]);
    assert_eq!(shop.definition(conf, "  адр").await, [format!("{source}:7:32-44")]);
    assert_eq!(shop.definition(conf, "example.Зак").await, [format!("{source}:6:16-22")]);
    assert_eq!(shop.definition(source, "= get(\"/зак").await, [format!("{source}:9:8-8")]);
}
