use super::super::{KTOR, RouteSource, sources_in};
use super::*;
use std::path::PathBuf;

const IMPORTS: &str = "import io.ktor.server.application.*\nimport io.ktor.server.routing.*\n";

fn sources(files: &[(&str, &str)]) -> Vec<RouteSource> {
    files.iter().map(|(p, t)| RouteSource { path: PathBuf::from(p).into(), text: (*t).to_owned() }).collect()
}

/// `METHOD url` of the routes of some files, sorted.
fn listed(files: &[(&str, &str)]) -> Vec<String> {
    let mut found: Vec<_> = endpoints(&sources(files)).iter().map(|e| format!("{} {}", e.method, e.url)).collect();
    found.sort();
    found
}

/// The routes of the statements of a `routing { … }`, with other declarations after it.
fn routes_and(body: &str, rest: &str) -> Vec<String> {
    let text = format!(
        "package com.example\n{IMPORTS}fun Application.module() {{\n    routing {{\n{body}\n    }}\n}}\n{rest}\n"
    );
    listed(&[("app/src/main/kotlin/App.kt", &text)])
}

fn routes(body: &str) -> Vec<String> {
    routes_and(body, "")
}

#[test]
fn nested_routes_add_their_paths_and_a_function_its_place() {
    let text = format!(
        "package com.example.orders\n{IMPORTS}
fun Application.configureOrderRouting() {{
    routing {{
        val service = OrderService()
        get(\"/health\") {{ call.respond(1) }}
        route(\"/orders\") {{
            get {{ call.respond(service.all(call.request.queryParameters[\"page\"])) }}
            post {{ service.add(call.receive<Order>()) }}
            /* é */ route(\"{{id}}\") {{
                get(\"/lines\") {{ }}
                delete {{ }}
            }}
        }}
    }}
}}
"
    );
    let found = endpoints(&sources(&[("app/src/main/kotlin/OrderRoutes.kt", &text)]));
    let shown: Vec<_> = found
        .iter()
        .map(|e| format!("{} {} {} {}:{} {:?} {}", e.method, e.url, e.target(), e.line, e.col, e.query, e.body))
        .collect();
    assert_eq!(
        shown,
        [
            "GET /health OrderRoutes.configureOrderRouting 7:8 [] false",
            "GET /orders OrderRoutes.configureOrderRouting 9:12 [\"page\"] false",
            "POST /orders OrderRoutes.configureOrderRouting 10:12 [] true",
            "GET /orders/{id}/lines OrderRoutes.configureOrderRouting 12:16 [] false",
            "DELETE /orders/{id} OrderRoutes.configureOrderRouting 13:16 [] false",
        ]
    );
    assert!(found.iter().all(|e| e.framework == "Ktor"));
}

#[test]
fn columns_count_utf16_units() {
    let text = format!("{IMPORTS}fun Application.a() = routing {{ /* 😀 */ get(\"/a\") {{ }} }}\n");
    let found = endpoints(&sources(&[("A.kt", &text)]));
    assert_eq!((found[0].line, found[0].col), (2, 41));
}

#[test]
fn functions_on_a_route_are_followed_into_other_files() {
    let app = format!(
        "package com.example\n{IMPORTS}import com.example.orders.orderRoutes\nimport com.example.stock.items as stockItems\n
fun Application.module() {{
    routing {{
        orderRoutes()
        route(\"/api\") {{ route(\"/v1\") {{ stockItems(\"/stock\") }} }}
    }}
}}
"
    );
    let orders = format!(
        "package com.example.orders\n{IMPORTS}fun Route.orderRoutes() {{\n    route(\"/orders\") {{ one() }}\n}}\nprivate fun Route.one() = get(\"/{{id}}\") {{ }}\n"
    );
    let stock = format!(
        "package com.example.stock\n{IMPORTS}fun Route.items(prefix: String, size: Int = 1) {{\n    route(prefix) {{ get(\"/items\") {{ }} }}\n}}\nfun Route.one() = get(\"/other\") {{ }}\n"
    );
    let files = [("src/main/kotlin/App.kt", app.as_str()), ("o/Orders.kt", &orders), ("s/Stock.kt", &stock)];
    assert_eq!(listed(&files), ["GET /api/v1/stock/items", "GET /orders/{id}"]);
}

#[test]
fn a_function_mounted_twice_has_its_routes_twice() {
    let rest = "fun Route.items() { get(\"/items\") { } }\nfun Route.unused() { get(\"/nowhere\") { } }";
    assert_eq!(
        routes_and("route(\"/a\") { items() }\nroute(\"/b\") { items() }", rest),
        ["GET /a/items", "GET /b/items"]
    );
}

#[test]
fn functions_that_call_each_other_end() {
    let rest = "fun Route.a() { get(\"/a\") { }\n route(\"/x\") { b() } }\nfun Route.b() { a() }";
    assert_eq!(routes_and("a()", rest), ["GET /a"]);
    let many: String = (0..40)
        .map(|i| format!("fun Route.f{i}() {{ f{0}()\n f{0}() }}\n", i + 1))
        .chain(["fun Route.f40() { get(\"/deep\") { } }".to_owned()])
        .collect();
    assert_eq!(routes_and("f0()", &many), Vec::<String>::new());
}

#[test]
fn conditions_and_unknown_blocks_are_transparent() {
    let body = r#"
        authenticate("jwt", optional = true) {
            install(RateLimit) { get("/not-a-route") { } }
            route("/me") {
                header("X-Path", "/x") { get { } }
                if (dev) { put("/a") { } } else delete("/b") { }
            }
            audited { post("/audit") { } }
            listOf(1, 2).forEach { patch("/item-$it") { } }
        }"#;
    assert_eq!(routes(body), ["DELETE /me/b", "GET /me", "POST /audit", "PUT /me/a"]);
}

#[test]
fn a_block_that_may_add_a_path_is_left_out() {
    // `versioned` is a library's.
    assert_eq!(routes("versioned(\"/v1\") { get(\"/a\") { } }\nget(\"/b\") { }"), ["GET /b"]);
}

#[test]
fn wrappers_of_the_project_are_read() {
    let rest = r#"
fun Route.admin(build: Route.() -> Unit): Route = authenticate("admin") { route("/admin", build) }
fun Route.tenant(name: String, build: Route.() -> Unit) { route("/t/$name") { build() } }
fun Route.given(build: (Route) -> Unit) = route("/given") { build(this) }
fun Route.audited(build: Route.() -> Unit): Route {
    val child = createChild(AuditSelector())
    child.install(Audit)
    child.build()
    return child
}
fun Route.traced(build: Route.() -> Unit) { Tracer.around(this, build) }
fun Route.hidden(build: Route.() -> Unit) { val inner = route("/hidden") { }; Tracer.around(inner, build) }
fun Route.getSecured(path: String, body: suspend RoutingContext.() -> Unit) = authenticate { get("/s/$path", body) }
fun Route.getPlain(path: String, body: suspend RoutingContext.() -> Unit) = authenticate { get(path) { body() } }
"#;
    let body = r#"
        admin { get("/users") { } }
        tenant("a") { get("/x") { } }
        given { it.get("/y") { } }
        audited { get("/z") { } }
        traced { get("/traced") { } }
        getSecured("one") { call.respond(1) }
        getPlain("/plain") { call.respond(1) }"#;
    assert_eq!(
        routes_and(body, rest),
        ["GET /admin/users", "GET /given/y", "GET /plain", "GET /s/one", "GET /t/a/x", "GET /traced", "GET /z"]
    );
    let text = format!("{IMPORTS}fun Application.m() = routing {{\n getPlain(\"/plain\") {{ }}\n}}\n{rest}");
    let found = endpoints(&sources(&[("App.kt", &text)]));
    assert_eq!((found.len(), found[0].line, found[0].method_name.as_str()), (1, 3, "m"));
}

#[test]
fn paths_are_read_from_constants() {
    let paths = r#"package com.example.paths
const val API = "/api"
const val V1 = "$API/v1"
val COMPUTED = System.getenv("PATH")
var changing = "/changing"
object Paths {
    const val ORDERS = "$V1/orders"
    object Stock { const val ROOT = "/stock"; const val ITEMS = ROOT + "/items" }
}
class Users { companion object { const val PATH = "/users" } }
"#;
    let app = format!(
        "package com.example\n{IMPORTS}import com.example.paths.*\nimport com.example.paths.Paths.ORDERS as O
private const val OWN = \"/own\"
class Admin {{
    private val prefix = \"/admin\"
    fun Application.admin() = routing {{ get(\"$prefix/one\") {{ }} }}
}}
fun Application.module() {{
    val local = \"/local\"
    routing {{
        get(O) {{ }}
        get(Paths.Stock.ITEMS) {{ }}
        get(\"${{Users.PATH}}/{{id}}\") {{ }}
        get(com.example.paths.API + \"/full\") {{ }}
        get(\"$local$OWN\") {{ }}
        get(COMPUTED) {{ }}
        get(\"/x/$COMPUTED\") {{ }}
        get(changing) {{ }}
        get(Missing.PATH) {{ }}
        route(\"$COMPUTED/a\") {{ get(\"/b\") {{ }} }}
    }}
}}
"
    );
    assert_eq!(
        listed(&[("src/main/kotlin/App.kt", &app), ("src/main/kotlin/Paths.kt", paths)]),
        [
            "GET /admin/one",
            "GET /api/full",
            "GET /api/v1/orders",
            "GET /local/own",
            "GET /stock/items",
            "GET /users/{id}"
        ]
    );
}

#[test]
fn a_name_that_two_files_declare_is_that_of_the_module_or_none() {
    let app = |path: &str| {
        format!(
            "package com.example\n{IMPORTS}fun Application.m() = routing {{ get(ROOT) {{ }}\n more() }}\n// {path}\n"
        )
    };
    let more = |path: &str| {
        format!(
            "package com.example\n{IMPORTS}const val ROOT = \"/{path}\"\nfun Route.more() {{ get(\"/more-{path}\") {{ }} }}\n"
        )
    };
    let (a, b, more_a, more_b) = (app("a"), app("b"), more("a"), more("b"));
    let apart = [
        ("a/src/main/kotlin/App.kt", a.as_str()),
        ("a/src/main/kotlin/More.kt", &more_a),
        ("b/src/main/kotlin/App.kt", &b),
        ("b/src/main/kotlin/More.kt", &more_b),
    ];
    assert_eq!(listed(&apart), ["GET /a", "GET /b", "GET /more-a", "GET /more-b"]);
    let same = [
        ("a/src/main/kotlin/App.kt", a.as_str()),
        ("a/src/main/kotlin/More.kt", &more_a),
        ("a/src/main/kotlin/Less.kt", &more_b),
    ];
    assert_eq!(listed(&same), Vec::<String>::new());
}

#[test]
fn every_form_of_a_path_is_kept() {
    let body = r#"
        get("/a/{id?}") { }
        get("/b/{path...}") { }
        get("/c/{...}") { }
        get("/d/*/e") { }
        get("/f/file-{name}.txt") { }
        get(Regex("""/g/(?<id>\d+)""")) { }
        route("/h") { get("""i\d+""".toRegex()) { } }
        get("/slash/") { }
        route("/j/") { get("k") { } }
        route("/l") { get("") { } }
        get("no/slash") { }
        get("/") { }"#;
    assert_eq!(
        routes(body),
        [
            "GET /",
            "GET /Regex(/g/(?<id>\\d+))",
            "GET /a/{id?}",
            "GET /b/{path...}",
            "GET /c/{...}",
            "GET /d/*/e",
            "GET /f/file-{name}.txt",
            "GET /h/Regex(i\\d+)",
            "GET /j/k",
            "GET /l",
            "GET /no/slash",
            "GET /slash/",
        ]
    );
}

#[test]
fn every_verb_is_read() {
    let verbs = ["get", "post", "put", "patch", "delete", "head", "options", "query"];
    let body: String = verbs.iter().map(|v| format!("{v}(\"/{v}\") {{ }}\n")).collect();
    let mut expected: Vec<_> = verbs.iter().map(|v| format!("{} /{v}", v.to_uppercase())).collect();
    expected.sort();
    assert_eq!(routes(&body), expected);
    let body = r#"
        post<Order>("/typed") { order -> }
        post<Order> { order -> }
        get("/ref", ::handler)
        get(::handler)
        route("/m", HttpMethod.Get) { handle { } }
        route("/any") { handle { } }
        method(HttpMethod.Put) { route("/n") { handle(handler) } }
        method(HttpMethod("LINK")) { route("/link") { handle { } } }
        method(methodOf()) { route("/unknown") { handle { } } }
        route("/nothing", HttpMethod.Post) { }"#;
    assert_eq!(
        routes(body),
        ["ANY /any", "GET /", "GET /m", "GET /ref", "LINK /link", "POST /", "POST /typed", "PUT /n"]
    );
}

#[test]
fn streams_static_content_and_documentation_are_listed() {
    let text = format!(
        "{IMPORTS}import io.ktor.server.http.content.*\nimport io.ktor.server.plugins.openapi.*\nimport io.ktor.server.plugins.swagger.swaggerUI\nimport io.ktor.server.sse.*\nimport io.ktor.server.websocket.*
fun Application.m() {{
    routing {{
        webSocket(\"/ws\") {{ send(\"a\") }}
        webSocketRaw(path = \"/raw\", protocol = \"p\") {{ }}
        sse(\"/events\") {{ send(\"a\") }}
        route(\"/open\", HttpMethod.Post) {{ sse {{ }} }}
        staticResources(\"/assets\", \"static\")
        staticFiles(\"/files\", File(\"files\")) {{ default(\"index.html\") }}
        swaggerUI(path = \"swagger\", swaggerFile = \"openapi/documentation.yaml\")
        openAPI(\"/openapi\")
    }}
}}
"
    );
    assert_eq!(
        listed(&[("A.kt", &text)]),
        [
            "GET /assets/{...}",
            "GET /events",
            "GET /files/{...}",
            "GET /openapi/{...}",
            "GET /raw",
            "GET /swagger",
            "GET /ws",
            "POST /open",
        ]
    );
    // Without their imports they are something else.
    assert_eq!(routes("webSocket(\"/ws\") { }\nstaticFiles(\"/files\", File(\"files\"))"), Vec::<String>::new());
}

#[test]
fn a_get_of_something_else_is_no_route() {
    let body = r#"
        val cache = mutableMapOf<String, Int>()
        cache.get("x")
        cache.get("/x") { 1 }
        with(cache) { get("/y"); put("/k", 1) }
        cache.apply { put("/l", 2) }
        get("/real") { cache.get("/z"); client.get("/w") { }; delete("/inner") { } }
        settings.route("/s") { get("/t") { } }"#;
    assert_eq!(routes(body), ["GET /real"]);
    // Not Ktor's DSL at all.
    let own = "package com.example\nimport io.ktor.server.application.*\nfun Application.m() { routing { get(\"/a\") { } } }\n";
    assert_eq!(listed(&[("A.kt", own)]), Vec::<String>::new());
    let client = "import io.ktor.client.request.*\nsuspend fun load(client: HttpClient) { client.get(\"/a\") { } }\n";
    assert_eq!(listed(&[("A.kt", client)]), Vec::<String>::new());
    let resources = "import io.ktor.server.application.*\nimport io.ktor.server.resources.*\nimport io.ktor.server.resources.get\nimport io.ktor.server.routing.routing\nfun Application.m() { routing { get<Orders> { get(\"/a\") { } } } }\n";
    assert_eq!(listed(&[("A.kt", resources)]), Vec::<String>::new());
}

#[test]
fn renamed_and_single_imports_count() {
    let text = "import io.ktor.server.routing.routing\nimport io.ktor.server.routing.get as httpGet\nfun Application.m() { routing { httpGet(\"/a\") { }\n post(\"/b\") { } } }\n";
    assert_eq!(listed(&[("A.kt", text)]), ["GET /a"]);
}

#[test]
fn routes_are_found_through_objects_and_parameters() {
    let rest = r#"
object Health { fun register(route: Route) { route.get("/health") { } } }
class Orders(private val service: Service) {
    fun Route.install() { get("/orders") { }; own() }
    private fun Route.own() { get("/orders/own") { } }
}
class Stock { fun Route.install() { get("/stock") { } } }
class Main(app: Application) { init { app.routing { get("/init") { } } } }
fun serve() { embeddedServer(Netty, port = 8080) { routing { get("/embedded") { } } }.start() }
"#;
    let body = r#"
        val orders = Orders(service)
        Health.register(this)
        with(orders) { install() }
        val admin = route("/admin") { }
        admin.get("/a") { }
        route("/b") { }.apply { get("/c") { } }"#;
    assert_eq!(
        routes_and(body, rest),
        ["GET /admin/a", "GET /b/c", "GET /embedded", "GET /health", "GET /init", "GET /orders", "GET /orders/own",]
    );
}

#[test]
fn an_application_function_takes_its_arguments_from_its_calls() {
    let text = format!(
        "{IMPORTS}
fun Application.api(prefix: String = \"/default\", build: Route.() -> Unit) {{ routing {{ route(prefix) {{ build() }} }} }}
fun Application.plain(prefix: String = \"/plain\") {{ routing {{ get(prefix) {{ }} }} }}
fun Application.m() {{ api(\"/v2\") {{ get(\"/a\") {{ }} }}\n api {{ get(\"/b\") {{ }} }} }}
"
    );
    assert_eq!(listed(&[("A.kt", &text)]), ["GET /default/b", "GET /plain", "GET /v2/a"]);
}

#[test]
fn test_sources_declare_no_routes() {
    let text = format!("{IMPORTS}fun Application.m() {{ routing {{ get(\"/a\") {{ }} }} }}\n");
    for set in ["test", "jvmTest", "integrationTest", "testFixtures"] {
        assert_eq!(listed(&[(&format!("app/src/{set}/kotlin/A.kt"), &text)]), Vec::<String>::new(), "{set}");
    }
    let test = format!("import io.ktor.server.testing.*\n{text}");
    assert_eq!(listed(&[("app/test/A.kt", &test)]), Vec::<String>::new());
    // A folder of that name above the module is none.
    assert_eq!(listed(&[("/home/src/test-apps/app/src/main/kotlin/A.kt", &text)]), ["GET /a"]);
    let test = format!("{IMPORTS}fun a() = testApplication {{ routing {{ get(\"/a\") {{ }} }} }}\n");
    assert_eq!(listed(&[("A.kt", &test)]), Vec::<String>::new());
}

#[test]
fn a_file_that_does_not_parse_keeps_its_other_routes() {
    let body = "get(\"/a\") { }\nval broken = = 1\nget(\"/b\") { }";
    let found = routes(body);
    assert!(found.contains(&"GET /a".to_owned()), "{found:?}");
}

#[test]
fn comments_and_strings_do_not_hide_a_route() {
    let body = r#"
        get("/a") { } /* one /* two */ */
        /** "of" */ get("/b") { call.respond("/* ${if (x) "}*/" else '"'} */") }
        // get("/not") { } /*
        get("/c") { val url = "http://localhost" }
        post<List<Order>> { /* it's */ }
        get("/d/*") { }
        val quoted = """/e""""
        val text = """ "/* """
        get("/f") { } // */"#;
    assert_eq!(routes(body), ["GET /a", "GET /b", "GET /c", "GET /d/*", "GET /f", "POST /"]);
}

#[test]
fn files_with_constants_are_read_only_next_to_ktor() {
    let tmp = tempfile::tempdir().unwrap();
    let write = |name: &str, text: &str| std::fs::write(tmp.path().join(name), text).unwrap();
    let names = || -> Vec<String> {
        let files = sources_in(tmp.path(), &[], KTOR);
        files.iter().map(|f| f.path.0.file_name().unwrap().to_string_lossy().into_owned()).collect()
    };
    write("Paths.kt", "package a\nobject Paths { const val ORDERS = \"/orders\" }\n");
    write("Other.kt", "package a\nclass Other\n");
    assert_eq!(names(), Vec::<String>::new());
    write("App.kt", "import io.ktor.server.routing.*\n");
    assert_eq!(names(), ["App.kt", "Paths.kt"]);
}

/// The Ktor fixture, copied to where a test may change it.
fn fixture() -> (tempfile::TempDir, PathBuf) {
    fn copy(from: &std::path::Path, to: &std::path::Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap().flatten() {
            let (path, to) = (entry.path(), to.join(entry.file_name()));
            if path.is_dir() {
                copy(&path, &to);
            } else {
                std::fs::copy(&path, &to).unwrap();
            }
        }
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap().join("project");
    let from = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/ktor-app");
    std::fs::create_dir_all(&root).unwrap();
    copy(&from.join("src"), &root.join("src"));
    (tmp, root)
}

#[test]
fn the_fixture_has_its_routes_and_their_callers() {
    let (_tmp, root) = fixture();
    let files = sources_in(&root, &[], KTOR);
    let all = endpoints(&files);
    let mut listed: Vec<_> = all.iter().map(|e| format!("{} {} {}", e.method, e.url, e.target())).collect();
    listed.sort();
    assert_eq!(
        listed,
        [
            "DELETE /api/v1/orders/{id} OrderRoutes.configureOrderRouting",
            "GET /api/v1/orders OrderRoutes.configureOrderRouting",
            "GET /api/v1/orders/{id} OrderRoutes.orderById",
            "GET /api/v1/stock/{sku} SiteRoutes.configureSiteRouting",
            "GET /assets/{...} SiteRoutes.configureSiteRouting",
            "GET /echo SiteRoutes.configureSiteRouting",
            "GET /events SiteRoutes.configureSiteRouting",
            "GET /greeting/{name?} SiteRoutes.configureSiteRouting",
            "GET /health SiteRoutes.configureSiteRouting",
            "GET /legacy/orders/{id} OrderRoutes.orderById",
            "GET /swagger SiteRoutes.configureSiteRouting",
            "POST /api/v1/orders OrderRoutes.configureOrderRouting",
        ]
    );
    let of = |method: &str, url: &str| -> Vec<(String, bool)> {
        let endpoint = all.iter().find(|e| e.method == method && e.url == url).unwrap();
        callers(&files, endpoint, &all).into_iter().map(|c| (c.name, c.possible)).collect()
    };
    let test = "OrderRoutesTest.an added order is listed".to_owned();
    assert_eq!(of("GET", "/health"), [("OrdersClient.health".into(), true), (test.clone(), false)]);
    assert_eq!(of("GET", "/api/v1/orders"), [("OrdersClient.all".into(), true), (test.clone(), false)]);
    assert_eq!(of("GET", "/api/v1/orders/{id}"), [("OrdersClient.one".into(), true)]);
    assert_eq!(of("GET", "/legacy/orders/{id}"), [(test.clone(), false)]);
    assert_eq!(
        of("POST", "/api/v1/orders"),
        [("OrdersClient.add".into(), true), (test, false), ("OrderRoutesTest.adding needs a password".into(), false)]
    );
    assert_eq!(of("DELETE", "/api/v1/orders/{id}"), []);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_edited_constant_changes_the_listed_urls() {
    let (tmp, root) = fixture();
    let host = crate::Host::new(crate::HostConfig::for_test(tmp.path()));
    host.open_project("main", &root).unwrap();
    let paths = root.join("src/main/kotlin/com/example/orders/Paths.kt");
    let urls = async || -> Vec<String> {
        let found = super::super::project_endpoints(&host, "main").await.unwrap();
        found.iter().filter(|e| e.method == "POST").map(|e| e.url.clone()).collect()
    };
    assert_eq!(urls().await, ["/api/v1/orders"]);
    let text = std::fs::read_to_string(&paths).unwrap();
    assert!(!text.contains("io.ktor"));
    std::fs::write(&paths, text.replace("$API/v1", "$API/v2")).unwrap();
    super::super::sources_changed(&root, [&paths]);
    assert_eq!(urls().await, ["/api/v2/orders"]);
}
