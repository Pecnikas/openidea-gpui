use super::super::Severity;
use super::super::test_files::Memory;
use super::*;
use std::path::PathBuf;

fn load(files: &Memory, name: &str) -> (Layers, PathBuf) {
    let path = Memory::path(name);
    (Layers::load(&path, files, &|| false), path)
}

fn problems(files: &Memory, name: &str) -> Vec<(Severity, String, String)> {
    let (layers, path) = load(files, name);
    let text = files.text(name);
    layers.problems(&path).into_iter().map(|p| (p.severity, p.span.of(text).to_owned(), p.message)).collect()
}

fn targets(files: &Memory, name: &str, word: &str) -> Vec<String> {
    let (layers, path) = load(files, name);
    files.lines(&layers.targets(&path, files.after(name, word)))
}

fn complete(files: &[(&str, &str)]) -> Vec<String> {
    Memory::complete(files, |memory, path, at| Layers::load(path, memory, &|| false).suggestions(path, at, memory))
}

fn hover(files: &Memory, name: &str, word: &str) -> String {
    let (layers, path) = load(files, name);
    layers.hover(&path, files.text(name).find(word).unwrap() + 1).unwrap().1
}

const MAIN: &str = "server {\n  port = 8080\n  port = ${?PORT}\n  host = localhost\n}\ndb.url = \"jdbc:x\"\ndb.password = \"hunter2\"\ndb.password = ${DB_PASSWORD}\nlog = ${server.host}\n";
const PROD: &str = "include \"application\"\nserver.port = 80\nserver.hots = example\n";

#[test]
fn a_key_leads_to_every_layer() {
    let files =
        Memory::new(&[("application.conf", MAIN), ("application.prod.conf", PROD), ("other.conf", "server.port = 1")]);
    let all = [
        "application.conf: port = 8080",
        "application.conf: port = ${?PORT}",
        "application.prod.conf: server.port = 80",
    ];
    assert_eq!(targets(&files, "application.conf", "por"), all);
    assert_eq!(targets(&files, "application.prod.conf", "server.por"), all);
    assert_eq!(targets(&files, "application.conf", "${server.ho"), ["application.conf: host = localhost"]);
    assert_eq!(targets(&files, "application.conf", "${serv"), ["application.conf: server {"]);
    assert_eq!(targets(&files, "application.prod.conf", "\"appl"), ["application.conf: server {"]);
}

#[test]
fn places_have_their_layer_value_and_elements() {
    let text = "ktor {\n  deployment.port = 8080\n  application { modules = [ com.example.ModuleKt.module, \"b.é.c\", ${x} ] }\n}\n\"ktor.x\" = 1\n";
    let files = Memory::new(&[("application.conf", text), ("application-dev.conf", "ktor.deployment.port = 1")]);
    let (layers, path) = load(&files, "application.conf");
    let ports = layers.places("ktor.deployment.port");
    let seen: Vec<_> = ports.iter().map(|p| (p.layer.clone(), p.range.start.line, p.text.as_deref())).collect();
    assert_eq!(seen, [(Layer::Main, 1, Some("8080")), (Layer::Environment("dev".into()), 0, Some("1"))]);
    let modules = &layers.places("ktor.application.modules")[0];
    assert_eq!(modules.kind, ValueKind::List);
    let texts: Vec<_> = modules.elements.iter().map(|e| (e.text.as_deref(), e.kind)).collect();
    assert_eq!(
        texts,
        [
            (Some("com.example.ModuleKt.module"), ValueKind::String),
            (Some("b.é.c"), ValueKind::String),
            (None, ValueKind::Substitution)
        ]
    );
    assert_eq!(layers.places("\"ktor.x\"").len(), 1);
    assert!(layers.places("ktor.x").is_empty());
    for place in ports.iter().filter(|p| p.path == path) {
        assert_eq!(layers.key_at(&path, place.range.start).as_deref(), Some("ktor.deployment.port"));
    }
    assert_eq!(layers.children(&["ktor".into()]), [("deployment", true), ("application", true)]);
}

#[test]
fn an_unknown_required_substitution_is_a_problem() {
    let files = Memory::new(&[(
        "application.conf",
        "db.host = x\na = ${db.hots}\nb = ${?db.nope}\nc = ${HOME}\nd = ${akka.loglevel}\ne = ${user.home}\nf = ${g.h}\nf = 1\n",
    )]);
    let expected = "No key `db.hots` in this configuration; did you mean `db.host`?";
    assert_eq!(problems(&files, "application.conf"), [(Severity::Warning, "db.hots".into(), expected.into())]);
}

#[test]
fn what_may_come_from_elsewhere_is_not_unknown() {
    for text in [
        "include classpath(\"lib.conf\")\na = ${x.y}",
        "include \"missing\"\nz = ${x.y}",
        "x = ${other.thing} { z = 1 }\nother.thing = {}\na = ${x.y}",
        "x = [1]\na = ${x.0}",
        "include \"shared.properties\"\na = ${x.y}",
    ] {
        let files = Memory::new(&[("application.conf", text)]);
        assert!(problems(&files, "application.conf").iter().all(|p| p.0 == Severity::Hint), "{text}");
    }
    // A file nobody includes may be loaded together with others.
    assert_eq!(problems(&Memory::new(&[("extra.conf", "a = ${x.y}")]), "extra.conf"), []);
    // Defined by an environment only.
    let files = Memory::new(&[("application.conf", "a = ${x.y}"), ("application.dev.conf", "x.y = 1")]);
    assert_eq!(problems(&files, "application.conf"), []);
}

#[test]
fn a_key_that_is_only_itself_has_no_value() {
    let expected = "`a` refers to itself and has no earlier value";
    let files = Memory::new(&[("application.conf", "a = ${a}")]);
    assert_eq!(problems(&files, "application.conf"), [(Severity::Error, "a".into(), expected.into())]);
    for text in ["a = [1]\na = ${a} [2]", "a = ${?a} [2]", "a += 1\na += 2", "a = 1\na = 2\na { b = 1 }"] {
        assert_eq!(problems(&Memory::new(&[("application.conf", text)]), "application.conf"), [], "{text}");
    }
}

#[test]
fn includes_mount_their_keys() {
    let files = Memory::new(&[
        ("application.conf", "app { include \"parts/db.conf\" }\nroot = 1\nurl = ${app.db.url}\n"),
        (
            "parts/db.conf",
            "db.url = x\ndb.copy = ${db.url}\ndb.root = ${root}\ndb.bad = ${db.nope}\ninclude \"../application\"\n",
        ),
    ]);
    assert_eq!(targets(&files, "application.conf", "${app.db.u"), ["parts/db.conf: db.url = x"]);
    let (layers, _) = load(&files, "application.conf");
    let part = &Memory::path("parts/db.conf");
    let at = files.after("parts/db.conf", "${db.ur");
    assert_eq!(layers.targets(part, at).len(), 1);
    let problems: Vec<_> = layers.problems(part).into_iter().map(|p| p.code).collect();
    assert_eq!(problems, ["hocon-unknown-key", "hocon-include-cycle"]);
    // The part alone is a configuration of its own.
    let (own, _) = load(&files, "parts/db.conf");
    assert_eq!(own.files[0].layer, Layer::Main);
}

#[test]
fn a_missing_include_says_what_happens() {
    let files = Memory::new(&[(
        "application.conf",
        "include \"a.conf\"\ninclude required(\"b.conf\")\ninclude url(\"http://c\")",
    )]);
    let severities: Vec<_> = problems(&files, "application.conf").into_iter().map(|p| (p.0, p.1)).collect();
    assert_eq!(severities, [(Severity::Hint, "a.conf".into()), (Severity::Warning, "b.conf".into())]);
}

#[test]
fn keys_of_an_environment_are_compared_with_the_main_file() {
    let files = Memory::new(&[
        ("application.conf", MAIN),
        ("application.prod.conf", PROD),
        ("application.dev.conf", "cache { size = 1, ttl = 2 }"),
    ]);
    let hint = |word: &str, key: &str| (Severity::Hint, word.to_owned(), format!("`{key}` is not in application.conf"));
    assert_eq!(problems(&files, "application.prod.conf"), [hint("hots", "server.hots")]);
    assert_eq!(problems(&files, "application.dev.conf"), [hint("cache", "cache")]);
    let (layers, path) = load(&files, "application.conf");
    let overrides = layers.overrides(&path);
    let seen: Vec<_> = overrides.iter().map(|o| (o.path.as_str(), o.others.len(), o.others[0].0.clone())).collect();
    let prod = Layer::Environment("prod".into());
    assert_eq!(seen, [("server.port", 1, prod.clone()), ("server.port", 1, prod)]);
}

#[test]
fn variables_of_the_environment() {
    let files = Memory::new(&[("application.conf", MAIN)]);
    let (layers, path) = load(&files, "application.conf");
    let seen: Vec<_> = layers.environment(&path).into_iter().map(|v| (v.name, v.optional, v.keys)).collect();
    assert_eq!(
        seen,
        [("DB_PASSWORD".into(), false, vec!["db.password".into()]), ("PORT".into(), true, vec!["server.port".into()])]
    );
    let hover = hover(&files, "application.conf", "${?PORT}");
    assert_eq!(hover, "**PORT** – environment variable.\n\nWhen it is not set, `server.port` keeps `8080`.");
}

#[test]
fn hints_never_show_a_secret() {
    let files = Memory::new(&[
        ("application.conf", MAIN),
        ("application.dev.conf", "db.password = \"other\"\nx = ${?db.password}"),
    ]);
    for (name, word) in [
        ("application.conf", "db.password"),
        ("application.conf", "${DB_PASSWORD}"),
        ("application.dev.conf", "${?db.p"),
    ] {
        let hover = hover(&files, name, word);
        assert!(!hover.contains("hunter2") && !hover.contains("other"), "{hover}");
    }
    let (layers, path) = load(&files, "application.dev.conf");
    let at = files.after("application.dev.conf", "${?");
    let all = layers.suggestions(&path, at, &files);
    assert!(all.iter().any(|s| s.label == "db.password" && s.detail.is_none()));
    assert!(!format!("{all:?}").contains("hunter2"));
}

#[test]
fn hovering_a_key_lists_its_layers() {
    let files = Memory::new(&[("application.conf", "t = 10s\nl = [1,2]"), ("application.test.conf", "t = 1m")]);
    assert_eq!(
        hover(&files, "application.conf", "t = "),
        "**t**\n\n- application.conf:1: `10s` (10 seconds)\n- application.test.conf:1: `1m` (1 minute as a duration, 1048576 bytes as a size)"
    );
    assert_eq!(hover(&files, "application.conf", "l = "), "**l**\n\n- application.conf:2: list of 2 elements");
}

#[test]
fn completion_in_substitutions() {
    let text = "server { port = 1, \"a.b\" = 2 }\nx = ${?PORT}\ny = ${|}\n";
    assert_eq!(complete(&[("application.conf", text)]), ["server", "server.port", "server.\"a.b\"", "x", "PORT"]);
    // Not closed yet, with more after it.
    let text = "a = 1\nb = ${a|\nc = 2\n";
    assert_eq!(complete(&[("application.conf", text)]), ["a", "c"]);
    assert!(complete(&[("application.conf", "a = 1\nb = \"${|}\"")]).is_empty());
}

#[test]
fn completion_of_keys_comes_from_the_other_layers() {
    let main = ("application.conf", MAIN);
    assert_eq!(complete(&[("application.prod.conf", "server {\n  |\n}"), main]), ["port", "host"]);
    assert_eq!(complete(&[("application.prod.conf", "server {\n  port = 1\n  ho|\n}"), main]), ["host"]);
    assert_eq!(complete(&[("application.prod.conf", "server.|"), main]), ["port", "host"]);
    assert_eq!(complete(&[("application.prod.conf", "server.po| = 1"), main]), ["port", "host"]);
    assert_eq!(complete(&[("application.prod.conf", "|"), main]), ["server", "db", "log"]);
    for text in ["server {|}", "server = |", "x = [ | ]", "x = [ { | } ]", "# |", "server.host = lo|", "x = \"|\""] {
        assert!(complete(&[("application.prod.conf", text), main]).is_empty(), "{text}");
    }
}

#[test]
fn completion_of_includes_lists_files() {
    let files = [
        ("application.conf", "include \"parts/|\""),
        ("parts/a.conf", ""),
        ("parts/b.json", ""),
        ("parts/c.txt", ""),
        ("reference.conf", ""),
    ];
    assert_eq!(complete(&files), ["a.conf", "b.json"]);
    assert_eq!(complete(&[("application.conf", "include \"|\""), ("db.conf", "")]), ["db.conf"]);
}

#[test]
fn references_of_a_key_include_substitutions() {
    let files = Memory::new(&[("application.conf", MAIN), ("application.prod.conf", "x = ${server.host}")]);
    let (layers, path) = load(&files, "application.conf");
    let at = MAIN.find("host =").unwrap();
    let lines = files.lines(&layers.references_at(&path, at));
    assert_eq!(
        lines,
        [
            "application.conf: host = localhost",
            "application.conf: log = ${server.host}",
            "application.prod.conf: x = ${server.host}"
        ]
    );
}

#[test]
fn a_cancelled_load_stops() {
    let files = Memory::new(&[("application.conf", MAIN)]);
    let path = &Memory::path("application.conf");
    let layers = Layers::load(path, &files, &|| true);
    assert!(layers.files.is_empty() && layers.partial && layers.problems(path).is_empty());
}
