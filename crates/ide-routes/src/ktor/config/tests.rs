use super::*;

const IMPORTS: &str = "package com.example\nimport io.ktor.server.application.*\nimport io.ktor.server.config.*\nimport com.typesafe.config.*\n";

fn sources(files: &[(&str, &str)]) -> Vec<RouteSource> {
    files.iter().map(|(p, t)| RouteSource { path: PathBuf::from(p).into(), text: (*t).to_owned() }).collect()
}

/// The key of the string with the `|` in it.
fn key_in(body: &str) -> Option<String> {
    let text = format!("{IMPORTS}{body}\n");
    let offset = text.find('|').unwrap();
    let files = sources(&[("app/src/main/kotlin/App.kt", &text.replacen('|', "", 1))]);
    key_at(&files, Path::new("app/src/main/kotlin/App.kt"), offset).map(|key| key.join("."))
}

#[test]
fn keys_of_ktors_configuration_are_read() {
    for (body, key) in [
        ("fun Application.m() { environment.config.property(\"a.|b\").getString() }", "a.b"),
        ("fun Application.m() { val x = environment.config.propertyOrNull(\"a|\")?.getString() }", "a"),
        ("fun Application.m() { environment.config.config(\"a\").property(\"b.|c\") }", "a.b.c"),
        ("fun Application.m() { environment.config.config(\"a|\").property(\"b.c\") }", "a"),
        ("fun Application.m() { environment.config.configList(\"a.|list\") }", "a.list"),
        ("fun Application.m() { environment.config.tryGetString(\"a.|b\") }", "a.b"),
        ("fun Application.m() { val db = environment.config.config(\"db\")\n db.property(\"|url\") }", "db.url"),
        ("fun Application.m() { environment.config.config(\"db\").apply { property(\"u|rl\") } }", "db.url"),
        ("fun Application.m() { with(environment.config) { property(\"u|rl\") } }", "url"),
        ("fun Application.m() { environment.config.config(\"db\").let { it.property(\"u|rl\") } }", "db.url"),
        ("fun Application.m() { val url: String = property(\"db.u|rl\") }", "db.url"),
        (
            "class A(application: Application) { val url = application.environment.config.property(\"db.u|rl\") }",
            "db.url",
        ),
        ("fun m() { ApplicationConfig(\"application.conf\").property(\"db.u|rl\") }", "db.url"),
        ("fun m() { HoconApplicationConfig(ConfigFactory.load()).property(\"u|rl\") }", "url"),
        ("class Db(private val config: ApplicationConfig) { val url = config.property(\"db.u|rl\") }", "db.url"),
        ("const val DB = \"db\"\nfun Application.m() { environment.config.property(\"$DB.u|rl\") }", "db.url"),
        ("fun Application.m() { environment.config.property(\"\\\"a.b\\\".|c\") }", "a.b.c"),
        (
            "fun Application.m() { val база = environment.config.config(\"база\")\n база.property(\"адр|ес\") }",
            "база.адрес",
        ),
    ] {
        assert_eq!(key_in(body).as_deref(), Some(key), "{body}");
    }
}

#[test]
fn keys_of_typesafe_config_are_read() {
    for (body, key) in [
        ("val a = ConfigFactory.load().getString(\"a.|b\")", "a.b"),
        ("val a = ConfigFactory.load(\"application-test\").getInt(\"a.|b\")", "a.b"),
        ("val a = ConfigFactory.parseResources(\"application.conf\").resolve().getDuration(\"a.|b\")", "a.b"),
        ("val config = ConfigFactory.load().getConfig(\"db\")\nval a = config.getStringList(\"h|osts\")", "db.hosts"),
        (
            "object S { private val config: Config = ConfigFactory.load()\n val a = config.hasPath(\"h|osts\") }",
            "hosts",
        ),
        ("fun load() = ConfigFactory.load()\nval a = load().getBoolean(\"a|\")", "a"),
        ("fun Config.port() = getInt(\"http.p|ort\")", "http.port"),
    ] {
        assert_eq!(key_in(body).as_deref(), Some(key), "{body}");
    }
}

#[test]
fn a_string_of_something_else_is_no_key() {
    for body in [
        "fun m(map: Map<String, String>) { map.get(\"a.|b\") }",
        "fun m(o: Order) { o.property(\"a.|b\") }",
        "fun m() { getString(\"a.|b\") }",
        "fun m() { System.getProperty(\"a.|b\") }",
        "fun m(row: ResultSet) { row.getString(\"a.|b\") }",
        // Only known at run time.
        "fun m(config: ApplicationConfig) { config.property(\"u|rl\") }",
        "fun Application.m(name: String) { environment.config.property(\"a.|$name\") }",
        "fun Application.m(имя: String) { environment.config.property(\"a.$им|я\") }",
        "fun Application.m(name: String) { environment.config.config(name).property(\"u|rl\") }",
        "fun Application.m() { environment.config.configList(\"a\").forEach { it.property(\"u|rl\") } }",
        "fun Application.m() { var c = environment.config\n c.property(\"u|rl\") }",
        // Another file.
        "val a = ConfigFactory.load(\"tools\").getString(\"a.|b\")",
        "val a = ConfigFactory.load(name).getString(\"a.|b\")",
        "val a = ConfigFactory.parseString(\"a.b = 1\").getString(\"a.|b\")",
        "fun Application.m() { environment.config.property(\"a.b\").getAs(\"a.|b\") }",
        // A name in a template is a variable's.
        "const val DB = \"db\"\nfun Application.m() { environment.config.property(\"${D|B}.url\") }",
    ] {
        assert_eq!(key_in(body), None, "{body}");
    }
}

#[test]
fn every_reader_of_a_key_is_found() {
    let app = format!(
        "{IMPORTS}fun Application.m() {{\n    /* 😀 */ environment.config.property(\"db.url\")\n    environment.config.config(\"db\").property(\"url\")\n    environment.config.property(\"db.user\")\n    environment.config.property(Keys.URL)\n}}\n"
    );
    let keys = "package com.example\nobject Keys { const val URL = \"db.url\" }\n";
    let files = sources(&[("App.kt", &app), ("Keys.kt", keys)]);
    let found = uses(&files, &["db".into(), "url".into()]);
    let shown: Vec<_> = found.iter().map(|u| (u.range.start.line, u.range.start.col, u.range.end.col)).collect();
    assert_eq!(shown, [(5, 41, 49), (6, 45, 50), (8, 32, 40)]);
}

fn module(files: &[(&str, &str)], reference: &str) -> Option<String> {
    let found = module_function(&sources(files), reference, "app");
    found.map(|(path, r)| format!("{}:{}:{}-{}", path.display(), r.start.line, r.start.col, r.end.col))
}

#[test]
fn a_module_is_found_by_the_name_of_its_class() {
    let head = "package com.example\nimport io.ktor.server.application.*\n";
    let app =
        format!("{head}fun Application.module() {{ }}\nfun helper() {{ }}\nfun Application.other(a: Int) {{ }}\n");
    let named = format!("@file:JvmName(\"Main\")\n{head}@JvmName(\"start\") fun Application.module() {{ }}\n");
    let held = format!(
        "{head}object Shop {{ @JvmStatic fun Application.module() {{ }} }}\nclass Stock {{ companion object {{ fun setUp(app: Application) {{ }} }}\n class In {{ fun Application.m() {{ }} }} }}\n"
    );
    let files = [
        ("app/src/main/kotlin/Application.kt", app.as_str()),
        ("app/src/main/kotlin/named.kt", &named),
        ("app/src/main/kotlin/order-routes.kt", &held),
    ];
    let at = |reference: &str| module(&files, reference);
    assert_eq!(at("com.example.ApplicationKt.module").as_deref(), Some("app/src/main/kotlin/Application.kt:2:16-22"));
    assert_eq!(at("com.example.Main.start").as_deref(), Some("app/src/main/kotlin/named.kt:3:34-40"));
    assert!(at("com.example.Shop.module").is_some());
    assert!(at("com.example.Stock.setUp").is_some());
    assert!(at("com.example.Stock$Companion.setUp").is_some());
    assert!(at("com.example.Stock$In.m").is_some());
    for none in [
        "com.example.ApplicationKt.helper",
        "com.example.ApplicationKt.missing",
        "com.example.NamedKt.module",
        "com.example.Main.module",
        "com.other.ApplicationKt.module",
        "ApplicationKt.module",
        "module",
        "",
    ] {
        assert_eq!(at(none), None, "{none}");
    }
    for (file, class) in [("order-routes.kt", "Order_routesKt"), ("заказы.kt", "ЗаказыKt"), ("1a.kt", "_1aKt")]
    {
        assert_eq!(facade(Path::new(file)), class);
    }
}

#[test]
fn a_module_that_two_functions_may_be_is_not_guessed() {
    let text = "package com.example\nimport io.ktor.server.application.*\nfun Application.module() { }\n";
    let overloads = format!("{text}fun Application.module(a: String = \"\") {{ }}\n");
    assert_eq!(module(&[("app/src/main/kotlin/App.kt", &overloads)], "com.example.AppKt.module"), None);
    // The same names in two modules: the one of the configuration.
    let files = [("app/src/main/kotlin/App.kt", text), ("other/src/main/kotlin/App.kt", text)];
    assert!(module(&files, "com.example.AppKt.module").unwrap().starts_with("app/"));
    let files = [("one/src/main/kotlin/App.kt", text), ("other/src/main/kotlin/App.kt", text)];
    assert_eq!(module(&files, "com.example.AppKt.module"), None);
}
