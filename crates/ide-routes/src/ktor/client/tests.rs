use super::*;
use std::path::{Path, PathBuf};

const IMPORTS: &str = "import io.ktor.client.*\nimport io.ktor.client.request.*\n";

fn endpoint(method: &str, url: &str) -> Endpoint {
    Endpoint {
        method: method.into(),
        framework: "Ktor".into(),
        url: url.into(),
        controller: "Routes".into(),
        method_name: "routes".into(),
        path: Path::new("app/src/main/kotlin/Routes.kt").to_path_buf().into(),
        line: url.len() as u32,
        col: 0,
        query: Vec::new(),
        body: false,
    }
}

/// `sure` or `maybe`, the method and the path of the callers of the first of `routes` in these files.
fn callers_in(files: &[(&str, &str)], routes: &[(&str, &str)]) -> Vec<String> {
    let sources: Vec<_> =
        files.iter().map(|(p, t)| RouteSource { path: PathBuf::from(p).into(), text: (*t).to_owned() }).collect();
    let all: Vec<_> = routes.iter().map(|(method, url)| endpoint(method, url)).collect();
    let found = callers(&sources, &all[0], &all);
    found.iter().map(|c| format!("{} {} {}", if c.possible { "maybe" } else { "sure" }, c.method, c.url)).collect()
}

fn callers_of(body: &str, routes: &[(&str, &str)]) -> Vec<String> {
    callers_in(&[("app/src/main/kotlin/Api.kt", &format!("package com.example\n{IMPORTS}{body}\n"))], routes)
}

/// The callers in a `testApplication` of the module of the routes.
fn tested(body: &str, routes: &[(&str, &str)]) -> Vec<String> {
    let text = format!(
        "package com.example\n{IMPORTS}import io.ktor.server.testing.*\nclass ApiTest {{\n    @Test\n    fun works() = testApplication {{\n{body}\n    }}\n}}\n"
    );
    callers_in(&[("app/src/test/kotlin/ApiTest.kt", &text)], routes)
}

#[test]
fn a_test_client_is_a_certain_caller() {
    let routes = [("GET", "/orders/{id}"), ("POST", "/orders")];
    assert_eq!(tested("application { module() }\nclient.get(\"/orders/5?full=1\")", &routes), ["sure GET /orders/5"]);
    assert_eq!(tested("client.get(\"orders/5\") { header(\"a\", \"b\") }", &routes), ["sure GET /orders/5"]);
    assert_eq!(tested("client.get(\"http://localhost/orders/5\")", &routes), ["sure GET /orders/5"]);
    assert_eq!(
        tested("val c = createClient { install(Cookies) }\nc.prepareGet(\"/orders/5\")", &routes),
        ["sure GET /orders/5"]
    );
    assert_eq!(tested("client.get(\"/\")", &[("GET", "/")]), ["sure GET /"]);
    assert_eq!(tested("client.post(\"/orders\") { setBody(1) }", &[routes[1], routes[0]]), ["sure POST /orders"]);
    let text = format!(
        "{IMPORTS}import io.ktor.server.testing.testApplication\nclass T {{\n    fun works() = testApplication {{ /* 😀 */ client.get(\"/a\") }}\n}}\n"
    );
    let sources = [RouteSource { path: PathBuf::from("app/src/test/kotlin/T.kt").into(), text }];
    let all = [endpoint("GET", "/a")];
    let found = callers(&sources, &all[0], &all);
    assert_eq!((found[0].name.as_str(), found[0].line, found[0].col), ("T.works", 4, 56));
}

#[test]
fn a_test_client_is_only_possible_when_something_is_open() {
    let route = [("GET", "/orders/{id}")];
    // What it stands for, another host, routes of the test's own.
    assert_eq!(tested("client.get(\"/orders/$id\")", &route), ["maybe GET /orders/{id}"]);
    assert_eq!(tested("client.get(\"http://stock.test/orders/5\")", &route), ["maybe GET /orders/5"]);
    assert_eq!(tested("client.get(\"http://localhost:9000/orders/5\")", &route), ["maybe GET /orders/5"]);
    assert_eq!(
        tested("routing { get(\"/orders/5\") { } }\nclient.get(\"/orders/5\")", &route),
        ["maybe GET /orders/5"]
    );
    assert_eq!(tested("externalServices { }\nclient.get(\"/orders/5\")", &route), ["maybe GET /orders/5"]);
    // Several routes, a wildcard, a slash more, a method that isn't known.
    assert_eq!(tested("client.get(\"/orders/5\")", &[route[0], ("ANY", "/orders/5")]), ["maybe GET /orders/5"]);
    assert_eq!(tested("client.get(\"/orders/5\")", &[("GET", "/orders/{...}")]), ["maybe GET /orders/5"]);
    assert_eq!(tested("client.get(\"/orders/5\")", &[("GET", "/orders/*")]), ["maybe GET /orders/5"]);
    assert_eq!(tested("client.get(\"/orders/5/\")", &route), ["maybe GET /orders/5/"]);
    assert_eq!(tested("client.request(\"/orders/5\") { method = verb }", &route), ["maybe ANY /orders/5"]);
    assert_eq!(
        tested("client.get { if (a) url(\"/orders/6\") else url(\"/x\")\n url(\"/orders/5\") }", &route),
        ["maybe GET /orders/5"]
    );
    // A test of another module.
    let text = format!(
        "{IMPORTS}import io.ktor.server.testing.*\nfun t() = testApplication {{ client.get(\"/orders/5\") }}\n"
    );
    assert_eq!(callers_in(&[("other/src/test/kotlin/T.kt", &text)], &route), ["maybe GET /orders/5"]);
    let helper = format!(
        "{IMPORTS}import io.ktor.server.testing.*\nsuspend fun ApplicationTestBuilder.load() = client.get(\"/orders/5\")\n"
    );
    assert_eq!(callers_in(&[("app/src/test/kotlin/T.kt", &helper)], &route), ["maybe GET /orders/5"]);
}

#[test]
fn a_literal_segment_and_the_method_have_to_match() {
    let route = [("GET", "/orders/{id}")];
    for call in [
        "client.post(\"/orders/5\")",
        "client.get(\"/stock/5\")",
        "client.get(\"/orders\")",
        "client.get(\"/$a/$b\")",
        "client.get(url)",
        "client.get { header(\"a\", \"b\") }",
    ] {
        assert_eq!(tested(call, &route), Vec::<String>::new(), "{call}");
    }
    assert_eq!(tested("client.get(\"/5\")", &[("GET", "/{id}")]), Vec::<String>::new());
    assert_eq!(tested("client.patch(\"/orders/5\")", &[("ANY", "/orders/{id}")]), ["sure PATCH /orders/5"]);
    // `$id` is that of the parameter.
    let routes = [("GET", "/orders/recent"), ("GET", "/orders/{id}")];
    assert_eq!(tested("client.get(\"/orders/$id\")", &routes), Vec::<String>::new());
    assert_eq!(tested("client.get(\"/orders/$id\")", &routes[..1]), ["maybe GET /orders/{id}"]);
}

#[test]
fn the_base_of_the_client_is_joined_as_ktor_does() {
    for (base, path, whole) in [
        ("http://localhost/api/", "orders", "/api/orders"),
        ("http://localhost/api", "orders", "/orders"),
        ("http://localhost/api/", "/orders", "/orders"),
        ("http://localhost", "orders", "/orders"),
        ("http://localhost/api/", "http://other/orders", "/orders"),
        ("http://localhost/api/orders", "?page=1", "/api/orders"),
    ] {
        for declared in [
            format!("defaultRequest {{ url(\"{base}\") }}"),
            format!("install(DefaultRequest) {{ url(\"{base}\") }}"),
            format!("defaultRequest {{ url {{ takeFrom(\"{base}\") }} }}"),
        ] {
            let body = format!(
                "class Api {{\n    private val client = HttpClient(CIO) {{\n        expectSuccess = true\n        {declared}\n    }}\n    suspend fun load() = client.get(\"{path}\")\n}}"
            );
            assert_eq!(callers_of(&body, &[("GET", whole)]), [format!("maybe GET {whole}")], "{declared} {path}");
        }
    }
    let test = "val api = createClient { defaultRequest { url(\"/api/\") } }\napi.get(\"orders\")";
    assert_eq!(tested(test, &[("GET", "/api/orders")]), ["sure GET /api/orders"]);
    assert_eq!(tested(test, &[("GET", "/orders")]), Vec::<String>::new());
    let parts = "val api = createClient { defaultRequest { host = \"localhost\"\n port = 8080\n url { path(\"api/\") } } }\napi.get(\"orders\")";
    assert_eq!(tested(parts, &[("GET", "/api/orders")]), ["maybe GET /api/orders"]);
}

#[test]
fn blocks_give_the_url_and_the_method() {
    let route = [("PUT", "/api/orders/{id}")];
    for call in [
        "client.put { url(\"/api/orders/5\") }",
        "client.put { url { path(\"api\", \"orders\", \"5\") } }",
        "client.put(\"/api\") { url { appendPathSegments(\"orders\", \"5\") } }",
        "client.put(\"/api/\") { url { appendPathSegments(\"orders/5\") } }",
        "client.put { url.path(\"api/orders/5\") }",
        "client.put { url(host = \"localhost\", path = \"/api/orders/5\") }",
        "client.put { url { encodedPath = \"/api/orders/5\" } }",
        "client.request(\"/api/orders/5\") { method = HttpMethod.Put }",
        "client.request { method = HttpMethod(\"PUT\")\n url(\"/api/orders/5\") }",
        "client.put(urlString = \"/api/orders/5\")",
        "client.put(Url(\"/api/orders/5\"))",
    ] {
        assert_eq!(tested(call, &route), ["sure PUT /api/orders/5"], "{call}");
    }
    assert_eq!(tested("client.request(\"/api/orders/5\")", &route), Vec::<String>::new());
    assert_eq!(tested("client.put { url { path(\"api\", \"orders\", id) } }", &route), ["maybe PUT /api/orders/{id}"]);
}

#[test]
fn an_unknown_base_leaves_a_possible_caller() {
    let route = [("GET", "/api/orders/{id}")];
    for body in [
        "class Api(private val client: HttpClient, private val base: String) { suspend fun one(id: Int) = client.get(\"$base/orders/$id\") }",
        "class Api(private val client: HttpClient) { suspend fun one(id: Int) = client.get(\"orders/$id\") }",
        "class Api(private val client: HttpClient, val host: String) { suspend fun one(id: Int) = client.get(\"http://$host:8080/api/orders/$id\") }",
        "suspend fun HttpClient.one(id: Int) = get(\"/api/orders/$id\")",
        "suspend fun one(id: Int) = httpClient().use { it.get(\"/api/orders/$id\") }\nfun httpClient() = HttpClient(CIO)",
        "suspend fun one(id: Int, client: HttpClient) = with(client) { get(\"/api/orders/$id\") }",
        "class Api(val services: Services) { suspend fun one(id: Int) = services.ordersClient.get(\"/api/orders/$id\") }",
    ] {
        let found = callers_of(body, &route);
        assert!(matches!(&found[..], [one] if one.starts_with("maybe GET ")), "{body}: {found:?}");
    }
    // The base is known to end elsewhere.
    let body = "class Api(private val client: HttpClient) { suspend fun one(id: Int) = client.get(\"/orders/$id\") }";
    assert_eq!(callers_of(body, &route), Vec::<String>::new());
}

#[test]
fn paths_of_constants_are_read() {
    let paths = "package com.example\nobject Paths { const val ORDERS = \"/api/orders\" }\n";
    let api = format!(
        "package com.example\n{IMPORTS}class Api(private val client: HttpClient) {{ suspend fun all() = client.get(\"${{Paths.ORDERS}}/all\") }}\n"
    );
    let files = [("app/src/main/kotlin/Paths.kt", paths), ("app/src/main/kotlin/Api.kt", api.as_str())];
    assert_eq!(callers_in(&files, &[("GET", "/api/orders/all")]), ["maybe GET /api/orders/all"]);
}

#[test]
fn a_get_of_something_else_is_no_request() {
    let route = [("GET", "/orders")];
    for body in [
        "fun a(cache: Map<String, Int>) = cache.get(\"/orders\")",
        "fun a() { val names = mapOf(\"/orders\" to 1)\n names.get(\"/orders\") }",
        "fun a(client: Lookup) = client.get(\"/orders\")",
        "fun Application.m() = routing { get(\"/orders\") { } }",
        "fun a() = get(\"/orders\")",
    ] {
        assert_eq!(callers_of(body, &route), Vec::<String>::new(), "{body}");
    }
    let other = "package com.example\nimport io.ktor.client.HttpClient\nimport com.example.own.get\nfun a(client: HttpClient) = client.get(\"/orders\")\n";
    assert_eq!(callers_in(&[("A.kt", other)], &route), Vec::<String>::new());
    let without = "package com.example\nfun a(client: HttpClient) = client.get(\"/orders\")\n";
    assert_eq!(callers_in(&[("A.kt", without)], &route), Vec::<String>::new());
}
