//! An endpoint as a request block of an `.http` file: the address its development server listens on, from the
//! module's own settings, and the environment's host variable in its place when there is one.

use super::ktor::server::Listens;
use super::source::resolved;
use super::{Endpoint, module_dir};
use ide_http::env::Environments;
use ide_language::conf::ConfFiles;
use ide_language::conf::hocon::{Layer, Layers, ValueKind, parse_path};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

/// The addresses the development servers listen on by default.
fn default_address(framework: &str) -> &'static str {
    match framework {
        "Flask" => "http://127.0.0.1:5000",
        "FastAPI" | "Starlette" | "Django" | "Laravel" | "Symfony" => "http://127.0.0.1:8000",
        "ASP.NET Core" => "http://localhost:5000",
        "Express" | "Fastify" | "NestJS" | "Koa" | "Hono" | "Axum" => "http://localhost:3000",
        _ => "http://localhost:8080",
    }
}

/// `scheme://host:port[/context]` of the endpoint's module.
pub(super) fn address(endpoint: &Endpoint, root: &Path) -> String {
    let path = &endpoint.path.0;
    let configured = match endpoint.framework.as_str() {
        "Spring" => jvm_address(path, true),
        "JAX-RS" | "Micronaut" => jvm_address(path, false),
        "Ktor" => ktor_address(path),
        "ASP.NET Core" => path
            .ancestors()
            .skip(1)
            .take_while(|d| d.starts_with(root))
            .find_map(|d| launch_url(&std::fs::read_to_string(d.join("Properties/launchSettings.json")).ok()?)),
        _ => None,
    };
    configured.unwrap_or_else(|| default_address(&endpoint.framework).to_owned())
}

/// The settings of a JVM module, dotted keys: its `application` files, the active profile's first. Spring takes the
/// default profiles when none is active.
fn jvm_settings(source: &Path, spring: bool) -> Vec<HashMap<String, String>> {
    let resources = Path::new(&module_dir(source)).join("src/main/resources");
    let read = |stem: &str| {
        let dirs = [resources.join("config"), resources.clone()];
        let names = dirs.iter().flat_map(|d| ["properties", "yml", "yaml"].map(|e| d.join(format!("{stem}.{e}"))));
        let texts = names.filter_map(|p| Some((p.extension()? == "properties", std::fs::read_to_string(&p).ok()?)));
        texts.map(|(plain, text)| if plain { properties(&text) } else { yaml(&text) }).collect::<Vec<_>>()
    };
    let base: Vec<_> = ["application", "bootstrap"].into_iter().flat_map(read).collect();
    let given = |key: &str| base.iter().filter_map(|c| resolved(c.get(key)?)).find(|v| !v.is_empty());
    let default =
        || if spring { given("spring.profiles.default").unwrap_or_else(|| "default".into()) } else { String::new() };
    let profiles = given("spring.profiles.active").unwrap_or_else(default);
    let profiles = profiles.split(',').map(str::trim).filter(|p| !p.is_empty() && !p.contains(['/', '\\', '$'])).rev();
    profiles.flat_map(|p| read(&format!("application-{p}"))).chain(base).collect()
}

/// The first file's value; an empty one counts, as a profile clears a setting with it.
fn setting<K: AsRef<str>>(settings: &[HashMap<String, String>], keys: &[K]) -> Option<String> {
    settings.iter().find_map(|c| keys.iter().find_map(|k| resolved(c.get(k.as_ref())?)))
}

/// The spellings of `key` Spring Boot binds: `context-path`, `contextPath`, `context_path` and `contextpath`.
fn relaxed(key: &str) -> [String; 4] {
    let mut words = key.split('-');
    let mut camel = words.next().unwrap_or_default().to_owned();
    for word in words {
        let mut rest = word.chars();
        camel.extend(rest.next().map(|c| c.to_ascii_uppercase()));
        camel.push_str(rest.as_str());
    }
    [key.to_owned(), camel, key.replace('-', "_"), key.replace('-', "")]
}

fn jvm_address(source: &Path, spring: bool) -> Option<String> {
    let settings = jvm_settings(source, spring);
    let yes = |keys: &[&str]| setting(&settings, keys).is_some_and(|v| v.eq_ignore_ascii_case("true"));
    let micronaut_https = yes(&["micronaut.server.ssl.enabled", "micronaut.ssl.enabled"]);
    let port = if micronaut_https {
        let port = setting(&settings, &["micronaut.server.ssl.port", "micronaut.ssl.port"]);
        Some(port.unwrap_or_else(|| "8443".to_owned()))
    } else {
        setting(&settings, &["server.port", "quarkus.http.port", "micronaut.server.port"])
    };
    let spring_context = ["server.servlet.context-path", "server.context-path", "spring.webflux.base-path"];
    let mut context: Vec<String> = spring_context.into_iter().flat_map(relaxed).collect();
    context.extend(["quarkus.http.root-path", "micronaut.server.context-path"].map(str::to_owned));
    let context = setting(&settings, &context);
    let https = micronaut_https || spring_https(&settings);
    if port.is_none() && context.is_none() && !https {
        return None;
    }
    // Port 0 is a random one.
    let port = port.filter(|p| p != "0" && p.parse::<u16>().is_ok()).unwrap_or_else(|| "8080".to_owned());
    let context = context.unwrap_or_default();
    let context = context.trim_matches('/');
    let slash = if context.is_empty() { "" } else { "/" };
    Some(format!("{}://localhost:{port}{slash}{context}", if https { "https" } else { "http" }))
}

/// Spring Boot serves HTTPS as soon as there is a key store, a bundle or a certificate, unless it is turned off.
fn spring_https(settings: &[HashMap<String, String>]) -> bool {
    let enabled = setting(settings, &["server.ssl.enabled"]).unwrap_or_default().trim().to_ascii_lowercase();
    let given = |keys: &[String]| setting(settings, keys).is_some_and(|v| !v.is_empty());
    match enabled.as_str() {
        "true" | "on" | "yes" | "1" => true,
        "false" | "off" | "no" | "0" => false,
        _ => {
            given(&relaxed("server.ssl.key-store"))
                || given(&["server.ssl.bundle".to_owned()])
                || given(&["server.ssl.certificate".to_owned()])
        }
    }
}

struct SavedFiles;

impl ConfFiles for SavedFiles {
    fn read(&self, path: &Path) -> Option<Arc<str>> {
        super::read_source(path).map(Into::into)
    }

    fn list(&self, dir: &Path) -> Vec<String> {
        super::file_names(dir)
    }
}

/// Where a Ktor module listens: what its `embeddedServer` says, else `ktor.deployment` in its configuration, whose
/// environments are not chosen here. With an `sslPort` alone it serves HTTPS.
fn ktor_address(source: &Path) -> Option<String> {
    let module = super::module_of(source);
    let sources = super::sources_of(Path::new(&module), &[], &[super::KTOR]).remove(0);
    let embedded = super::ktor::server::embedded(&sources, &module);
    let dirs = super::resource_dirs(source);
    let mut all = dirs.iter().map(|dir| Layers::of_application(dir, &SavedFiles, &|| false));
    let layers = all.find(|l| l.files.iter().any(|f| f.layer == Layer::Main));
    let value = |key: &str| written(layers.as_ref()?, &parse_path(key)?, 0);
    let port = |key: &str| value(key).filter(|p| p != "0" && p.parse::<u16>().is_ok());
    if let Some(Listens { https, port }) = embedded {
        return Some(format!("{}://localhost:{port}", if https { "https" } else { "http" }));
    }
    layers.as_ref()?;
    let (scheme, port) = match (value("ktor.deployment.port"), port("ktor.deployment.sslPort")) {
        (None, Some(port)) => ("https", Some(port)),
        _ => ("http", port("ktor.deployment.port")),
    };
    let context = value("ktor.deployment.rootPath").unwrap_or_default();
    let context = context.trim_matches('/');
    let slash = if context.is_empty() { "" } else { "/" };
    Some(format!("{scheme}://localhost:{}{slash}{context}", port.as_deref().unwrap_or("8080")))
}

/// The value the configuration gives a key without an environment and its variables: the last one of the
/// application's own file, then of the files it includes, then the default. None when it is put together.
fn written(layers: &Layers, key: &[String], depth: usize) -> Option<String> {
    let root = |file: usize| &layers.files[layers.files[file].root].layer;
    let mut entries: Vec<_> =
        layers.definitions(key).into_iter().filter(|e| !matches!(root(e.file), Layer::Environment(_))).collect();
    entries.sort_by_key(|e| match (&layers.files[e.file].layer, root(e.file)) {
        (Layer::Main, _) => 2,
        (_, Layer::Main) => 1,
        _ => 0,
    });
    for entry in entries.iter().rev() {
        if entry.kind != ValueKind::Substitution {
            return entry.text.clone();
        }
        let span = entry.value_span?;
        let mut references = layers.references.iter().filter(|r| r.file == entry.file);
        let named = references.find(|r| span.start <= r.span.start && r.span.end <= span.end)?;
        // A variable of the environment has no value here: what was written before it stays.
        let value = match layers.environment_variable(named) {
            None if depth < 8 => written(layers, &layers.resolved(named, usize::MAX - 1), depth + 1),
            _ => None,
        };
        if value.is_some() || !named.optional {
            return value;
        }
    }
    None
}

/// The name a service is known by to its clients.
pub(super) fn service_name(source: &Path) -> Option<String> {
    setting(&jvm_settings(source, true), &["spring.application.name"]).filter(|n| !n.is_empty())
}

/// The keys of a `.properties` file. The last value of a key counts within a document, and the first document
/// (`#---` separates them) that has the key.
fn properties(text: &str) -> HashMap<String, String> {
    let comment = |line: Option<&&str>| line.is_some_and(|l| l.trim_start().starts_with(['#', '!']));
    let lines: Vec<&str> = text.lines().collect();
    let (mut out, mut earlier) = (HashMap::new(), HashSet::new());
    let mut i = 0;
    while i < lines.len() {
        let at = i;
        i += 1;
        if comment(lines.get(at)) {
            let marker = matches!(lines[at].trim_end(), "#---" | "!---");
            if marker && !(at > 0 && comment(lines.get(at - 1))) {
                let next = lines[i..].iter().find(|l| !l.trim().is_empty());
                if !comment(next) {
                    earlier = out.keys().cloned().collect();
                }
            }
            continue;
        }
        let mut line = lines[at].trim_start().to_owned();
        // An odd number of backslashes at its end continues a line; the others are escaped ones.
        while (line.len() - line.trim_end_matches('\\').len()) % 2 == 1 && i < lines.len() {
            line.pop();
            line.push_str(lines[i].trim_start());
            i += 1;
        }
        let mut escaped = false;
        let end = line.find(|c: char| {
            let ends = !escaped && (c == '=' || c == ':' || c.is_whitespace());
            escaped = c == '\\' && !escaped;
            ends
        });
        let (key, rest) = line.split_at(end.unwrap_or(line.len()));
        if key.is_empty() {
            continue;
        }
        let rest = rest.trim_start();
        let value = rest.strip_prefix(['=', ':']).unwrap_or(rest).trim();
        let key = unescaped(key);
        if !earlier.contains(&key) {
            out.insert(key, value.to_owned());
        }
    }
    out
}

fn unescaped(key: &str) -> String {
    let mut chars = key.chars();
    std::iter::from_fn(|| chars.next().and_then(|c| if c == '\\' { chars.next() } else { Some(c) })).collect()
}

/// The scalars of a YAML file's first document, by dotted key.
fn yaml(text: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut above: Vec<(usize, String)> = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim_start();
        if line.starts_with("---") && !out.is_empty() {
            break;
        }
        if trimmed.is_empty() || trimmed.starts_with(['#', '-']) {
            continue;
        }
        let Some((key, value)) = trimmed.split_once(':') else { continue };
        let indent = line.len() - trimmed.len();
        above.retain(|a| a.0 < indent);
        let key = key.trim().trim_matches(['"', '\'']);
        let full = above.last().map_or_else(|| key.to_owned(), |a| format!("{}.{key}", a.1));
        let value = value.split(" #").next().unwrap_or_default().trim();
        let (missing, value) = (value.is_empty(), value.trim_matches(['"', '\'']));
        if missing {
            above.push((indent, full));
        } else {
            out.insert(full, value.to_owned());
        }
    }
    out
}

/// The address of the first `Project` profile, its `http://` one first; a wildcard host as `localhost`.
fn launch_url(text: &str) -> Option<String> {
    let settings: serde_json::Value = serde_json::from_str(&ide_core::jsonc::strip(text)).ok()?;
    settings["profiles"].as_object()?.values().filter(|p| p["commandName"] == "Project").find_map(|p| {
        let urls: Vec<&str> = p["applicationUrl"].as_str()?.split(';').map(str::trim).collect();
        let url = urls.iter().find(|u| u.starts_with("http://")).or(urls.first()).filter(|u| !u.is_empty())?;
        let (scheme, rest) = url.split_once("://")?;
        let any = ["*", "+", "0.0.0.0", "[::]"].into_iter().find_map(|h| rest.strip_prefix(h));
        let rest = any.map_or_else(|| rest.to_owned(), |port| format!("localhost{port}"));
        Some(format!("{scheme}://{}", rest.trim_end_matches('/')))
    })
}

/// The host variable a run would resolve in every environment, with the text that takes the address's place.
fn with_variable(address: &str, known: &Environments, env: Option<&str>) -> Option<String> {
    let (scheme, rest) = address.split_once("://")?;
    let context = rest.find('/').map_or("", |at| &rest[at..]);
    let name = ["host", "baseUrl"].into_iter().find(|n| known.variables(env).contains_key(*n))?;
    let names = known.names();
    let all = std::iter::once(None).chain(names.iter().map(|n| Some(n.as_str())));
    let values: Vec<String> = all.filter_map(|e| known.variables(e).remove(name)).filter(|v| !v.is_empty()).collect();
    // One text has to suit every environment's value.
    let uniform = |test: &dyn Fn(&str) -> bool| {
        let first = values.first().is_some_and(|v| test(v));
        values.iter().all(|v| test(v) == first).then_some(first)
    };
    let with_scheme = uniform(&|v| v.contains("://"))?;
    if values.is_empty() || uniform(&|v| v.ends_with('/'))? {
        return None;
    }
    let holds_context = !context.is_empty() && uniform(&|v| v.ends_with(context))?;
    let scheme = if with_scheme { String::new() } else { format!("{scheme}://") };
    Some(format!("{scheme}{{{{{name}}}}}{}", if holds_context { "" } else { context }))
}

/// A Ktor path with `{name}` for `{name?}`, `{name...}`, `*` and a regular expression.
fn plain_parameters(url: &str) -> String {
    let (plain, regex) = url.split_once("/Regex(").map_or((url, None), |(plain, regex)| (plain, Some(regex)));
    let segment = |segment: &str| match segment {
        "*" => "{segment}".to_owned(),
        "{...}" => "{path}".to_owned(),
        _ => segment.replace("...}", "}").replace("?}", "}"),
    };
    let mut out = plain.split('/').map(segment).collect::<Vec<_>>().join("/");
    if let Some(regex) = regex {
        let name = regex.split_once("(?<").and_then(|(_, rest)| rest.split_once('>')).map_or("path", |(name, _)| name);
        out += &format!("/{{{name}}}");
    }
    out
}

/// `sample`: an example of the body, where one is known.
pub(super) fn block(
    endpoint: &Endpoint,
    address: &str,
    known: &Environments,
    env: Option<&str>,
    sample: Option<&str>,
) -> String {
    let address = with_variable(address, known, env).unwrap_or_else(|| address.to_owned());
    let websocket = endpoint.method == super::python::WEBSOCKET;
    let method = if endpoint.method == "ANY" || websocket { "GET" } else { endpoint.method.as_str() };
    let url = if endpoint.framework == "Ktor" { plain_parameters(&endpoint.url) } else { endpoint.url.clone() };
    let path = url.replace('{', "{{").replace('}', "}}");
    let query = endpoint.query.iter().map(|q| match q.split_once('=') {
        Some(_) => q.clone(),
        None => format!("{q}={{{{{q}}}}}"),
    });
    let query = query.collect::<Vec<_>>().join("&");
    let sign = if query.is_empty() { "" } else { "?" };
    let target = endpoint.target();
    let title = if target.is_empty() { format!("{method} {}", endpoint.url) } else { target };
    let body = match () {
        // The opening handshake, with the key of RFC 6455's example.
        _ if websocket => {
            "Connection: Upgrade\nUpgrade: websocket\nSec-WebSocket-Version: 13\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\n"
                .to_owned()
        }
        _ if endpoint.body => format!("Content-Type: application/json\n\n{}\n", sample.unwrap_or("{}")),
        _ => String::new(),
    };
    format!("### {title}\n{method} {address}{path}{sign}{query}\n{body}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn endpoint(path: &Path, framework: &str) -> Endpoint {
        Endpoint {
            method: "POST".into(),
            framework: framework.into(),
            url: "/users/{id}".into(),
            controller: "Users".into(),
            method_name: "save".into(),
            path: path.to_path_buf().into(),
            line: 0,
            col: 0,
            query: vec!["page=1".into(), "q".into()],
            body: true,
        }
    }

    #[test]
    fn a_spring_request_has_the_modules_port_and_context() {
        let tmp = tempfile::tempdir().unwrap();
        let resources = tmp.path().join("shop/src/main/resources");
        std::fs::create_dir_all(&resources).unwrap();
        std::fs::write(
            resources.join("application.yml"),
            "spring:\n  application:\n    name: shop\n  profiles:\n    active: dev\nserver:\n  port: ${PORT:9000}\n  servlet:\n    context-path: /shop # it\n",
        )
        .unwrap();
        let source = tmp.path().join("shop/src/main/java/a/Users.java");
        let e = endpoint(&source, "Spring");
        assert_eq!(address(&e, tmp.path()), "http://localhost:9000/shop");
        std::fs::write(resources.join("application-dev.properties"), "server.port=9100\n").unwrap();
        assert_eq!(address(&e, tmp.path()), "http://localhost:9100/shop");
        assert_eq!(service_name(&source).as_deref(), Some("shop"));
        let none = Environments::default();
        assert_eq!(
            block(&e, "http://localhost:9100/shop", &none, None, None),
            "### Users.save\nPOST http://localhost:9100/shop/users/{{id}}?page=1&q={{q}}\nContent-Type: application/json\n\n{}\n"
        );
    }

    #[test]
    fn the_parameters_of_a_ktor_path_become_variables() {
        for (url, expected) in [
            ("/orders/{id?}", "/orders/{{id}}"),
            ("/files/{path...}", "/files/{{path}}"),
            ("/assets/{...}", "/assets/{{path}}"),
            ("/a/*/file-{n}.txt", "/a/{{segment}}/file-{{n}}.txt"),
            ("/a/Regex(/(?<id>\\d+)/x)", "/a/{{id}}"),
            ("/a/Regex(\\d+)", "/a/{{path}}"),
        ] {
            let e = Endpoint { url: url.into(), query: Vec::new(), body: false, ..endpoint(Path::new("A.kt"), "Ktor") };
            let text = block(&e, "http://localhost:8080", &Environments::default(), None, None);
            assert_eq!(text.lines().nth(1), Some(format!("POST http://localhost:8080{expected}").as_str()), "{url}");
        }
    }

    #[test]
    fn a_ktor_request_has_the_deployment_of_its_module() {
        let of = |files: &[(&str, &str)]| address_of("Ktor", files);
        let main = |text: &str| of(&[("application.conf", text)]);
        assert_eq!(main("ktor.deployment.port = 9090"), "http://localhost:9090");
        assert_eq!(main("ktor { deployment { port = 9090, port = ${?PORT} } }"), "http://localhost:9090");
        assert_eq!(main("ktor.deployment { port = ${?PORT} }"), "http://localhost:8080");
        assert_eq!(main("ktor.deployment { port = ${PORT} }"), "http://localhost:8080");
        assert_eq!(main("ktor.deployment { port = 0, rootPath = \"/shop/\" }"), "http://localhost:8080/shop");
        assert_eq!(main("http.port = 7000\nktor.deployment.port = ${http.port}"), "http://localhost:7000");
        assert_eq!(main("ktor.deployment { port = \"70\"${x} }"), "http://localhost:8080");
        assert_eq!(main("ktor.deployment.port = ${ktor.deployment.port}"), "http://localhost:8080");
        let lines = "ktor {\r\n  deployment {\r\n    port = 9090\r\n    rootPath = заказы\r\n  }\r\n}\r\n";
        assert_eq!(main(lines), "http://localhost:9090/заказы");
        // The defaults, an included file and an environment's file.
        let files = [
            ("application.conf", "include \"server\"\nktor.deployment.rootPath = api"),
            ("server.conf", "ktor.deployment { port = 7100, rootPath = old }"),
            ("reference.conf", "ktor.deployment.port = 1000"),
            ("application-prod.conf", "ktor.deployment.port = 80"),
        ];
        assert_eq!(of(&files), "http://localhost:7100/api");
        assert_eq!(of(&[("other.conf", "ktor.deployment.port = 1")]), "http://localhost:8080");
    }

    #[test]
    fn a_ktor_request_reads_yaml_and_the_port_of_tls() {
        let of = |files: &[(&str, &str)]| address_of("Ktor", files);
        let yaml = |text: &str| of(&[("application.yaml", text)]);
        assert_eq!(yaml("ktor:\n  deployment:\n    port: 9090\n    rootPath: /shop\n"), "http://localhost:9090/shop");
        for port in ["\"$PORT:9090\"", "${PORT:9090}", "$http.port"] {
            let text = format!("http:\n  port: 9090\nktor:\n  deployment:\n    port: {port}\n");
            assert_eq!(yaml(&text), "http://localhost:9090", "{port}");
        }
        assert_eq!(yaml("ktor:\n  deployment:\n    port: $PORT\n"), "http://localhost:8080");
        let conf = |text: &str| of(&[("application.conf", text)]);
        assert_eq!(conf("ktor.deployment.sslPort = 8443"), "https://localhost:8443");
        assert_eq!(conf("ktor.deployment { sslPort = 8443, rootPath = a }"), "https://localhost:8443/a");
        assert_eq!(conf("ktor.deployment { port = 9090, sslPort = 8443 }"), "http://localhost:9090");
        assert_eq!(conf("ktor.deployment { port = 0, sslPort = 8443 }"), "http://localhost:8080");
    }

    #[test]
    fn an_embedded_server_has_the_port_of_its_code() {
        let main = "import io.ktor.server.engine.*\nfun main() { embeddedServer(Netty, port = PORT) { } }\n";
        let files = [
            ("../kotlin/a/Main.kt", main),
            ("../kotlin/a/Ports.kt", "const val PORT = 9191\n"),
            ("application.conf", "ktor.deployment.port = 7000"),
        ];
        assert_eq!(address_of("Ktor", &files), "http://localhost:9191");
        let unknown = main.replace("PORT", "args.port");
        let files = [("../kotlin/a/Main.kt", unknown.as_str()), files[2]];
        assert_eq!(address_of("Ktor", &files), "http://localhost:7000");
    }

    /// The address of a Spring endpoint whose module has these resource files.
    fn spring_address(files: &[(&str, &str)]) -> String {
        address_of("Spring", files)
    }

    fn address_of(framework: &str, files: &[(&str, &str)]) -> String {
        let tmp = tempfile::tempdir().unwrap();
        let resources = tmp.path().join("src/main/resources");
        std::fs::create_dir_all(&resources).unwrap();
        std::fs::create_dir_all(tmp.path().join("src/main/kotlin/a")).unwrap();
        for (name, text) in files {
            std::fs::write(resources.join(name), text).unwrap();
        }
        address(&endpoint(&tmp.path().join("src/main/java/a/Users.java"), framework), tmp.path())
    }

    #[test]
    fn default_profiles_count_while_none_is_active() {
        let base = "server.port=7000\nserver.servlet.context-path=/api\n";
        let own = ("application-default.yml", "server:\n  port: 8000\n");
        assert_eq!(spring_address(&[("application.properties", base), own]), "http://localhost:8000/api");
        for other in ["JAX-RS", "Micronaut"] {
            assert_eq!(address_of(other, &[("application.properties", base), own]), "http://localhost:7000/api");
        }
        let named = format!("{base}spring.profiles.default=local,team\n");
        let local = ("application-local.properties", "server.port=9000");
        let team = ("application-team.properties", "server.port=9100");
        let files = [("application.properties", named.as_str()), own, local, team];
        assert_eq!(spring_address(&files), "http://localhost:9100/api");
        // An active profile replaces them, even one without a file.
        let active = format!("{named}spring.profiles.active=prod\n");
        let files = [("application.properties", active.as_str()), own, local, team];
        assert_eq!(spring_address(&files), "http://localhost:7000/api");
    }

    #[test]
    fn spring_settings_have_relaxed_names_and_an_empty_one_clears_the_base() {
        let plain = |text: &str| spring_address(&[("application.properties", text)]);
        assert_eq!(plain("server.servlet.context_path=/api"), "http://localhost:8080/api");
        assert_eq!(plain("spring.webflux.basepath=/rx"), "http://localhost:8080/rx");
        assert_eq!(plain("server.servlet.context.path=/extra"), "http://localhost:8080");
        let base = ("application.properties", "server.port=9090\nserver.servlet.context-path=/base\n");
        let camel =
            ("application-default.yml", "server:\n  servlet:\n    contextPath: /shop\n  ssl:\n    key_store: a.p12\n");
        assert_eq!(spring_address(&[base, camel]), "https://localhost:9090/shop");
        for (name, text) in [
            ("application-default.properties", "server.servlet.context-path="),
            ("application-default.properties", "server.servlet.context-path=${CONTEXT_PATH:}"),
            ("application-default.yml", "server:\n  servlet:\n    contextPath: \"\"\n"),
        ] {
            assert_eq!(spring_address(&[base, (name, text)]), "http://localhost:9090", "{text}");
        }
        // One without a value to read leaves the base file's.
        let unknown = ("application-default.properties", "server.port=${PORT}");
        assert_eq!(spring_address(&[base, unknown]), "http://localhost:9090/base");
    }

    #[test]
    fn spring_serves_https_with_a_key_store_bundle_or_certificate() {
        for given in ["key-store=a.p12", "keyStore=a.p12", "bundle=web", "certificate=classpath:server.crt"] {
            let text = format!("server.port=8443\nserver.ssl.{given}\n");
            for (enabled, scheme) in [("", "https"), ("off", "http"), ("No", "http"), ("0", "http"), ("ON", "https")] {
                let text = format!("{text}server.ssl.enabled={enabled}\n");
                let found = spring_address(&[("application.properties", &text)]);
                assert_eq!(found, format!("{scheme}://localhost:8443"), "{text}");
            }
        }
        assert_eq!(
            spring_address(&[("application.yml", "server:\n  ssl:\n    enabled: \"yes\"\n")]),
            "https://localhost:8080"
        );
        let unused = "spring.ssl.bundle.pem.web.keystore.certificate=classpath:server.crt";
        assert_eq!(spring_address(&[("application.properties", unused)]), "http://localhost:8080");
    }

    #[test]
    fn properties_have_their_last_value_and_continue_after_an_odd_backslash() {
        let port = |text: &str| properties(text).remove("server.port");
        for (backslashes, expected) in [(1, None), (2, Some("9191")), (3, None), (4, Some("9191"))] {
            let text =
                format!("workspace=cache{}\r\nserver.port=9191\r\npath=/sto\\\r\n  re", "\\".repeat(backslashes));
            assert_eq!(port(&text).as_deref(), expected, "{text}");
            assert_eq!(properties(&text).remove("path").as_deref(), Some("/store"));
        }
        assert_eq!(port("a=b\\ \nserver.port 1").as_deref(), Some("1"));
        let file = "server.port=8000\n# changed\nserver.port: 9090\n";
        assert_eq!(port(file).as_deref(), Some("9090"));
        for marker in ["#---", "!---"] {
            assert_eq!(port(&format!("{file}{marker}\nserver.port=7000")).as_deref(), Some("9090"));
        }
        // A marker beside a comment separates nothing.
        assert_eq!(port("server.port=8000\n# note\n#---\nserver.port=9000").as_deref(), Some("9000"));
        assert_eq!(port("server.port=8000\n#---\n\n! note\nserver.port=9000").as_deref(), Some("9000"));
    }

    #[test]
    fn nested_placeholders_have_the_innermost_default() {
        for (value, expected) in [
            ("8080", Some("8080")),
            ("${PORT:8081}", Some("8081")),
            ("${PORT}", None),
            ("${PORT:${SERVER_PORT:8181}}", Some("8181")),
            ("${A:${B:${C:8181}}}", Some("8181")),
            ("${BASE:/${NAME:shop}/v1}", Some("/shop/v1")),
            ("${PORT_${ENV:dev}:8181}", Some("8181")),
            ("${BASE:/{tenant}}/${VERSION:v1}", Some("/{tenant}/v1")),
            ("${BASE:/{id:[0-9]{3}}}", Some("/{id:[0-9]{3}}")),
            ("${PORT:${SERVER_PORT}}", None),
            ("${BASE:/${NAME}}", None),
        ] {
            assert_eq!(resolved(value).as_deref(), expected, "{value}");
        }
    }

    #[test]
    fn a_micronaut_request_has_its_port_context_and_tls() {
        let tmp = tempfile::tempdir().unwrap();
        let resources = tmp.path().join("src/main/resources");
        std::fs::create_dir_all(&resources).unwrap();
        let e = endpoint(&tmp.path().join("src/main/java/a/Users.java"), "Micronaut");
        for (yaml, expected) in [
            ("micronaut:\n  server:\n    port: 8085\n    context-path: /shop\n", "http://localhost:8085/shop"),
            ("micronaut:\n  server:\n    port: -1\n", "http://localhost:8080"),
            ("micronaut:\n  server:\n    port: 8085\n    ssl:\n      enabled: true\n", "https://localhost:8443"),
            ("micronaut:\n  ssl:\n    enabled: true\n    port: 9443\n", "https://localhost:9443"),
            ("micronaut:\n  server:\n    port: 8085\n    ssl:\n      enabled: false\n", "http://localhost:8085"),
        ] {
            std::fs::write(resources.join("application.yml"), yaml).unwrap();
            assert_eq!(address(&e, tmp.path()), expected, "{yaml}");
        }
    }

    #[test]
    fn an_environments_host_variable_replaces_the_address() {
        let line = |json: &str, env: Option<&str>| {
            let known = Environments::from_json(json, "{}").unwrap();
            let text = block(&endpoint(Path::new("/p/a.js"), "Express"), "http://localhost:3000", &known, env, None);
            text.lines().nth(1).unwrap().split('?').next().unwrap().to_owned()
        };
        assert_eq!(line(r#"{"dev":{"host":"localhost:3000"}}"#, Some("dev")), "POST http://{{host}}/users/{{id}}");
        assert_eq!(line(r#"{"$shared":{"baseUrl":"https://x.test"}}"#, None), "POST {{baseUrl}}/users/{{id}}");
        // No environment is chosen, or their values need different texts: the address itself.
        assert_eq!(line(r#"{"dev":{"host":"localhost:3000"}}"#, None), "POST http://localhost:3000/users/{{id}}");
        assert_eq!(
            line(r#"{"dev":{"host":"a"},"prod":{"host":"https://b"}}"#, Some("dev")),
            "POST http://localhost:3000/users/{{id}}"
        );
    }

    #[test]
    fn an_aspnet_request_has_the_launch_profiles_address() {
        let json = r#"{"profiles":{"IIS":{"commandName":"IISExpress"},"app":{"commandName":"Project","applicationUrl":"https://localhost:7001;http://*:5001"}}}"#;
        assert_eq!(launch_url(json).as_deref(), Some("http://localhost:5001"));
        let commented = r#"// Local profiles
{
  "profiles": {
    // "old": { "commandName": "Project", "applicationUrl": "http://localhost:1" },
    "http": {
      "commandName": "Project", /* Kestrel */
      "applicationUrl": "https://localhost:7180;http://localhost:5180",
    },
  },
}
"#;
        assert_eq!(launch_url(commented).as_deref(), Some("http://localhost:5180"));
        assert_eq!(launch_url("{ nope"), None);
    }
}
