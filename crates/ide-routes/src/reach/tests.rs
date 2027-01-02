use super::*;

const CLIENT: &str = "package com.example\nimport io.ktor.client.*\nimport io.ktor.client.engine.cio.*\nimport io.ktor.client.request.*\nimport io.ktor.http.*\nimport io.ktor.server.testing.*\n";
const API: &str = "app/src/main/kotlin/Api.kt";
const TEST: &str = "app/src/test/kotlin/ApiTest.kt";

fn endpoint((module, method, url): &(&str, &str, &str)) -> Endpoint {
    Endpoint {
        method: (*method).into(),
        framework: "Ktor".into(),
        url: (*url).into(),
        controller: "Routes".into(),
        method_name: String::new(),
        path: PathBuf::from(format!("{module}/src/main/kotlin/{method} {url}")).into(),
        line: 1,
        col: 2,
        query: Vec::new(),
        body: false,
    }
}

/// Where the string with the `|` of the first file leads: the routes as `METHOD url`, other places as `file:line`.
fn led(files: &[(&str, &str)], routes: &[(&str, &str, &str)]) -> Vec<String> {
    let offset = files[0].1.find('|').unwrap();
    let source =
        |(path, text): &(&str, &str)| RouteSource { path: PathBuf::from(path).into(), text: text.replacen('|', "", 1) };
    let sources: Vec<RouteSource> = files.iter().map(source).collect();
    let all: Vec<Endpoint> = routes.iter().map(endpoint).collect();
    let found = targets(&sources, &sources, &all, Path::new(files[0].0), offset);
    let shown = |(path, range): &(PathBuf, Range)| {
        let path = path.to_string_lossy().replace('\\', "/");
        match path.split_once("/src/main/kotlin/") {
            Some((_, route)) if route.contains(' ') => route.to_owned(),
            _ => format!("{}:{}", path.rsplit('/').next().unwrap(), range.start.line),
        }
    };
    found.iter().map(shown).collect()
}

/// Where a string in a test of the module `app` leads.
fn tested(call: &str, routes: &[(&str, &str, &str)]) -> Vec<String> {
    led(&[(TEST, &format!("{CLIENT}fun t() = testApplication {{\n    {call}\n}}\n"))], routes)
}

const ORDERS: &[(&str, &str, &str)] = &[
    ("app", "GET", "/orders"),
    ("app", "POST", "/orders"),
    ("app", "GET", "/orders/{id}"),
    ("app", "GET", "/orders/recent"),
    ("app", "GET", "/files/{path...}"),
    ("app", "GET", "/files/{name}"),
    ("app", "GET", "/заказы/{id}"),
];

#[test]
fn a_url_leads_to_its_route() {
    for (call, expected) in [
        ("client.get(\"/ord|ers\")", "GET /orders"),
        ("client.post(\"/ord|ers\") { setBody(\"a\") }", "POST /orders"),
        ("client.get(\"/orders/|1?x=1\")", "GET /orders/{id}"),
        ("client.get(\"/orders/re|cent\")", "GET /orders/recent"),
        ("client.get(\"/or|ders/$id\")", "GET /orders/{id}"),
        ("client.get(\"/files/|a\")", "GET /files/{name}"),
        ("client.get(\"/files/|a/b\")", "GET /files/{path...}"),
        ("client.request(\"/ord|ers\") { method = HttpMethod.Post }", "POST /orders"),
        ("client.get { url { path(\"orders\", \"|1\") } }", "GET /orders/{id}"),
        ("client.get { url(\"/orders/|1\") }", "GET /orders/{id}"),
        ("client.get(\"/orders\") { url { appendPathSegments(\"1|\") } }", "GET /orders/{id}"),
        ("client.get(\"/зак|азы/1\")", "GET /заказы/{id}"),
        ("val a = client.get(\"/ord\" + \"ers|\").bodyAsText()", "GET /orders"),
    ] {
        assert_eq!(tested(call, ORDERS), [expected], "{call}");
    }
}

#[test]
fn a_string_that_is_no_url_leads_nowhere() {
    for call in [
        "client.get(\"/orders\") { header(\"/or|ders\", \"b\") }",
        "client.get(\"/orders\") { setBody(\"/ord|ers\") }",
        "client.get(\"/or|der\")",
        "client.delete(\"/ord|ers\")",
        "client.get(\"/orders/$i|d\")",
        "client.get(\"/orders/${i|d}\")",
        "map.get(\"/ord|ers\")",
        "check(\"/ord|ers\")",
        "client.get(\"https://api.example.com/ord|ers\")",
    ] {
        assert_eq!(tested(call, ORDERS), Vec::<String>::new(), "{call}");
    }
}

#[test]
fn several_routes_are_all_offered() {
    let modules = [("app", "GET", "/orders"), ("shop", "GET", "/orders")];
    assert_eq!(tested("client.get(\"/ord|ers\")", &modules).len(), 1);
    let api = format!("{CLIENT}class Api(val client: HttpClient) {{ suspend fun a() = client.get(\"/ord|ers\") }}\n");
    assert_eq!(led(&[(API, &api)], &modules).len(), 2);
    let api = api.replace("\"/ord|ers", "\"http://orders:8080/ord|ers");
    assert_eq!(led(&[(API, &api)], &modules).len(), 2);
    let both = [("app", "GET", "/a/{x}/c"), ("app", "GET", "/a/b/{y}")];
    assert_eq!(tested("client.get(\"/a/b|/c\")", &both), ["GET /a/{x}/c", "GET /a/b/{y}"]);
    // What stands for the id is not known, so the parameter is meant.
    assert_eq!(tested("client.get(\"/orders/a-$x|/lines\")", &[("app", "GET", "/orders/{id}/lines")]).len(), 0);
}

const STUBS: &str = "package com.example;
import static com.github.tomakehurst.wiremock.client.WireMock.*;
class OrdersTest {
    static final String ORDERS = \"/orders\";
    void a() {
        stubFor(get(urlEqualTo(\"/orders?page=1\")).willReturn(ok()));
        stubFor(WireMock.get(urlPathEqualTo(ORDERS + \"/1\")).willReturn(ok()));
        server.stubFor(get(urlPathMatching(\"/orders/\\\\d+\")));
        stubFor(any(urlPathTemplate(\"/orders/{id}/lines\")));
        stubFor(request(\"PUT\", urlPathEqualTo(\"/orders/1\")));
        verify(getRequestedFor(urlEqualTo(\"/orders\")));
    }
}
";

#[test]
fn a_clients_url_leads_to_the_stubs_that_answer_it() {
    let of = |call: &str| {
        let api = format!(
            "{CLIENT}class Api(val client: HttpClient, val base: String) {{ suspend fun a(id: Int) = {call} }}\n"
        );
        led(&[(API, &api), ("app/src/test/java/OrdersTest.java", STUBS)], &[])
    };
    assert_eq!(of("client.get(\"$base/ord|ers\")"), ["OrdersTest.java:5"]);
    assert_eq!(of("client.get(\"https://api.example.com/orders/|1\")"), ["OrdersTest.java:6", "OrdersTest.java:7"]);
    assert_eq!(of("client.get(\"http://localhost/orders/1|2\")"), ["OrdersTest.java:7"]);
    assert_eq!(of("client.get(\"/or|ders/$id\")"), ["OrdersTest.java:6"]);
    assert_eq!(of("client.delete(\"/orders/|1/lines\")"), ["OrdersTest.java:8"]);
    assert_eq!(of("client.put(\"/orders/|1\")"), ["OrdersTest.java:9"]);
    assert_eq!(of("client.post(\"/ord|ers\")"), Vec::<String>::new());
    let feign = "@FeignClient(name = \"orders\")\ninterface Orders {\n    @GetMapping(value = \"/orders/{id}/li|nes\", produces = \"/orders\")\n    String one(long id);\n}\n";
    let stubs = ("app/src/test/java/OrdersTest.java", STUBS);
    assert_eq!(led(&[("app/src/main/java/Orders.java", feign), stubs], &[]), ["OrdersTest.java:8"]);
    let other = feign.replace('|', "").replace("\"/orders\")", "\"/ord|ers\")");
    assert_eq!(led(&[("app/src/main/java/Orders.java", &other), stubs], &[]), Vec::<String>::new());
    let rest = "class Orders { RestTemplate rest; String a() { return rest.getForObject(\"http://orders/ord|ers\", String.class); } }\n";
    assert_eq!(led(&[("app/src/main/java/Orders.java", rest), stubs], &[]), ["OrdersTest.java:5"]);
}

#[test]
fn a_stub_leads_to_the_requests_it_answers() {
    let api = format!(
        "{CLIENT}class Api(val client: HttpClient) {{\n    suspend fun all() = client.get(\"/orders\")\n    suspend fun one() = client.get(\"/orders/1\")\n    suspend fun by(id: Int) = client.get(\"/orders/$id\")\n}}\n"
    );
    let own = format!("{CLIENT}fun t() = testApplication {{ client.get(\"/orders\") }}\n");
    let web = "class Web { WebClient web; void a() { web.get().uri(\"/orders\").retrieve(); } }\n";
    let feign = "@FeignClient(\"orders\")\ninterface Orders {\n    @GetMapping(\"/orders/{id}\")\n    String one(long id);\n}\n";
    let of = |stub: &str| {
        let test = format!(
            "import com.github.tomakehurst.wiremock.client.WireMock.*\nfun stubs(id: Int) {{\n    {stub}\n}}\n"
        );
        let files = [
            (TEST, test.as_str()),
            (API, &api),
            ("app/src/test/kotlin/Own.kt", &own),
            ("app/src/main/java/Web.java", web),
            ("app/src/main/java/Orders.java", feign),
        ];
        led(&files, &[("app", "GET", "/orders")])
    };
    assert_eq!(of("stubFor(get(urlEqualTo(\"/ord|ers\")).willReturn(ok()))"), ["Api.kt:7", "Web.java:0"]);
    assert_eq!(of("stubFor(get(urlPathTemplate(\"/ord|ers/{id}\")))"), ["Api.kt:8", "Api.kt:9", "Orders.java:3"]);
    assert_eq!(of("stubFor(get(urlPathMatching(\"/ord|ers/[0-9]+\")))"), ["Api.kt:8"]);
    assert_eq!(of("stubFor(get(urlPathMatching(\"\"\"/ord|ers/\\d$\"\"\")))"), ["Api.kt:8"]);
    // One written with the number, others that may have it.
    assert_eq!(of("stubFor(get(urlPathEqualTo(\"/ord|ers/1\")))"), ["Api.kt:8"]);
    assert_eq!(of("stubFor(get(urlPathEqualTo(\"/ord|ers/2\")))"), ["Api.kt:9", "Orders.java:3"]);
    for none in [
        "stubFor(post(urlEqualTo(\"/ord|ers\")))",
        "stubFor(получить(urlEqualTo(\"/ord|ers\")))",
        "stubFor(«post(urlEqualTo(\"/ord|ers\")))",
        "stubFor(get(urlEqualTo(\"/ord|er\")))",
        "stubFor(get(urlEqualTo(\"/ord|ers/$id\")))",
        "verify(getRequestedFor(urlEqualTo(\"/ord|ers\")))",
        "stubFor(get(urlEqualTo(\"/orders\")).willReturn(aResponse().withBody(\"/ord|ers\")))",
    ] {
        assert_eq!(of(none), Vec::<String>::new(), "{none}");
    }
}
