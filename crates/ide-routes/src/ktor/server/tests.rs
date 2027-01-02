use super::*;
use std::path::PathBuf;

const HEAD: &str = "package com.example\nimport io.ktor.server.engine.*\nimport io.ktor.server.netty.*\n";

fn listening(files: &[(&str, &str)]) -> Option<String> {
    let text = |t: &str| format!("{HEAD}{t}\n");
    let sources: Vec<_> =
        files.iter().map(|(p, t)| RouteSource { path: PathBuf::from(p).into(), text: text(t) }).collect();
    embedded(&sources, "app").map(|l| format!("{}:{}", if l.https { "https" } else { "http" }, l.port))
}

fn of(main: &str) -> Option<String> {
    listening(&[("app/src/main/kotlin/Main.kt", main)])
}

#[test]
fn the_port_of_an_embedded_server_is_read() {
    for (call, expected) in [
        ("embeddedServer(Netty, port = 9090) { }.start(wait = true)", "http:9090"),
        ("embeddedServer(Netty, port = 9_090, host = \"0.0.0.0\", module = Application::module).start()", "http:9090"),
        ("embeddedServer(Netty, 9090) { }", "http:9090"),
        ("embeddedServer(Netty, PORT) { }", "http:7070"),
        ("embeddedServer(Netty, port = System.getenv(\"PORT\")?.toIntOrNull() ?: 9090) { }", "http:9090"),
        ("embeddedServer(Netty, port = System.getenv().getOrDefault(\"PORT\", \"9090\").toInt()) { }", "http:9090"),
        (
            "val port = System.getenv(\"PORT\")?.toInt() ?: PORT\n embeddedServer(factory = Netty, port = port) { }",
            "http:7070",
        ),
        ("embeddedServer(Netty) { }", "http:80"),
        ("embeddedServer(Netty, configure = { connector { port = 9090; host = \"a\" } }) { }", "http:9090"),
        (
            "embeddedServer(Netty, environment, { sslConnector(ks, \"a\", { c }, { c }) { port = 8443 }\n connector { port = 9090 } }) { }",
            "http:9090",
        ),
        ("embeddedServer(Netty, environment, { secure() }, module = Application::module)", "https:8443"),
    ] {
        let text = format!(
            "const val PORT = 7070\nfun ApplicationEngine.Configuration.secure() {{\n    sslConnector(ks, \"a\", {{ c }}, {{ c }}) {{ port = 8443 }}\n}}\nfun main() {{\n {call}\n}}"
        );
        assert_eq!(of(&text).as_deref(), Some(expected), "{call}");
    }
}

#[test]
fn a_port_that_is_not_written_is_not_guessed() {
    for call in [
        "embeddedServer(Netty, port = 0) { }",
        "embeddedServer(Netty, port = args[0].toInt()) { }",
        "embeddedServer(Netty, port = config.port) { }",
        "embeddedServer(Netty, environment) { }",
        "embeddedServer(Netty, environment = env) { }",
        "embeddedServer(Netty, port = 1) { }\n embeddedServer(Netty, port = 2) { }",
        "other(Netty, port = 1) { }",
    ] {
        assert_eq!(of(&format!("fun main(args: Array<String>) {{\n {call}\n}}")), None, "{call}");
    }
    let main = "fun main() { embeddedServer(Netty, port = 1) { } }";
    assert_eq!(listening(&[("app/src/test/kotlin/Main.kt", main), ("other/src/main/kotlin/Main.kt", main)]), None);
}
