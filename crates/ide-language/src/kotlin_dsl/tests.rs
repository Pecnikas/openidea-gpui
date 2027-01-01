use super::{DslRole, kotlin_dsl};

/// The words of `text` with a role, as `role: word`.
fn words(text: &str) -> Vec<String> {
    let found = kotlin_dsl(text);
    assert!(found.windows(2).all(|w| w[0].0.end <= w[1].0.start), "in order and apart: {found:?}");
    found.into_iter().map(|(range, role)| format!("{role:?}: {}", &text[range])).collect()
}

fn fixture(path: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures").join(path);
    std::fs::read_to_string(path).unwrap()
}

#[test]
fn a_server_has_its_builders_methods_answers_and_plugins() {
    let text = r#"
import io.ktor.server.application.install
import io.ktor.server.auth.*
import io.ktor.server.engine.embeddedServer
import io.ktor.server.netty.Netty
import io.ktor.server.request.receive
import io.ktor.server.response.*
import io.ktor.server.routing.*
import io.ktor.server.websocket.webSocket

fun main() { embeddedServer(Netty, port = 8080) { module() }.start(wait = true) }

fun Application.module() {
    install(StatusPages) {
        exception<Throwable> { call, cause -> call.respondText("$cause") }
        status(HttpStatusCode.NotFound) { call, _ -> call.respond("none") }
    }
    routing {
        route("/api/{version}") {
            get("/{id}/{name?}") { call.respond(items.get(call.parameters["id"])) }
            post<Item> { call.respond(call.receive<Item>()) }
            method(HttpMethod.Put) { handle { } }
        }
        authenticate("admin") { delete("{path...}/*") { } }
        webSocket("/echo") { for (frame in incoming) send(frame) }
    }
}
"#;
    assert_eq!(
        words(text),
        [
            "Structure: embeddedServer",
            "Name: Netty",
            "Structure: install",
            "Name: StatusPages",
            "Entry: exception",
            "Property: call",
            "Call: respondText",
            "Entry: status",
            "Property: call",
            "Call: respond",
            "Structure: routing",
            "Structure: route",
            "Parameter: {version}",
            "Entry: get",
            "Parameter: {id}",
            "Parameter: {name?}",
            "Property: call",
            "Call: respond",
            "Property: call",
            "Entry: post",
            "Property: call",
            "Call: respond",
            "Property: call",
            "Call: receive",
            "Entry: method",
            "Entry: Put",
            "Entry: handle",
            "Structure: authenticate",
            "Entry: delete",
            "Parameter: {path...}",
            "Parameter: *",
            "Entry: webSocket",
            "Property: incoming",
            "Call: send",
        ]
    );
}

#[test]
fn a_client_has_its_plugins_requests_and_their_parts() {
    let text = r#"
import io.ktor.client.HttpClient
import io.ktor.client.engine.cio.CIO
import io.ktor.client.plugins.websocket.webSocket
import io.ktor.client.request.*
import io.ktor.client.statement.bodyAsText
import io.ktor.http.contentType

class Shop(private val cache: Map<String, String>) {
    private val web = HttpClient(CIO) {
        install(HttpRequestRetry) { retryOnServerErrors(maxRetries = 3); exponentialDelay() }
        defaultRequest { url("https://example.com") }
    }
    suspend fun load(id: Int) = web.get("/items/$id") {
        headers { append("X-A", "1") }
        bearerAuth("t")
    }.bodyAsText()
    suspend fun save(item: Item) = web.post("/items/{id}") { contentType(ContentType.Application.Json); setBody(item) }
    fun cached(key: String) = cache.get(key)
    suspend fun talk() = web.webSocket("/ws") { outgoing.send(Frame.Text("a")); incoming.receive() }
}
"#;
    assert_eq!(
        words(text),
        [
            "Structure: HttpClient",
            "Name: CIO",
            "Structure: install",
            "Name: HttpRequestRetry",
            "Call: retryOnServerErrors",
            "Call: exponentialDelay",
            "Structure: defaultRequest",
            "Call: url",
            "Entry: get",
            "Call: headers",
            "Call: append",
            "Call: bearerAuth",
            "Call: bodyAsText",
            "Entry: post",
            "Call: contentType",
            "Call: setBody",
            "Entry: webSocket",
            "Property: outgoing",
            "Call: send",
            "Property: incoming",
            "Call: receive",
        ]
    );
}

#[test]
fn koin_has_its_modules_definitions_requests_and_qualifiers() {
    let text = r#"
import org.koin.core.annotation.Single
import org.koin.core.component.inject
import org.koin.core.context.startKoin
import org.koin.core.module.dsl.*
import org.koin.core.qualifier.named
import org.koin.dsl.bind
import org.koin.dsl.module

val app = module {
    includes(other)
    single<Store>(named("main")) { DiskStore(get(), get(named("limit"))) } bind Closeable::class
    factoryOf(::Report) { bind<Printable>() }
    scope<Session> { scoped { Cart(get()) } }
}

@Single
class Mail : KoinComponent {
    val size: Int
        get() = 1
    private val store by inject<Store>()
    fun find(key: String) = map.get(key)
}

fun main() { startKoin { modules(app) } }
"#;
    assert_eq!(
        words(text),
        [
            "Structure: module",
            "Structure: includes",
            "Entry: single",
            "Name: named",
            "Call: get",
            "Call: get",
            "Name: named",
            "Structure: bind",
            "Entry: factoryOf",
            "Structure: bind",
            "Structure: scope",
            "Entry: scoped",
            "Call: get",
            "Annotation: Single",
            "Call: inject",
            "Structure: startKoin",
            "Structure: modules",
        ]
    );
}

#[test]
fn coroutine_builders_stand_out_and_operators_do_not() {
    let text = r#"
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.*

fun ticks() = flow { emit(1); delay(10) }.map { it + 1 }.filter { it > 1 }
suspend fun run(list: java.util.stream.Stream<Int>) = supervisorScope {
    launch { ticks().collect { println(it) } }
    list.collect(Collectors.toList())
    async(Dispatchers.IO) { 1 }.await()
}
"#;
    assert_eq!(
        words(text),
        [
            "Structure: flow",
            "Call: emit",
            "Call: delay",
            "Structure: supervisorScope",
            "Structure: launch",
            "Call: collect",
            "Structure: async",
            "Call: await",
        ]
    );
}

/// The same names from elsewhere are ordinary functions.
#[test]
fn what_is_not_imported_from_the_libraries_stays_plain() {
    assert!(words("fun get(x: Int) = 1\nval a = get(1)\nrouting { get(\"/{id}\") { call.respond(1) } }").is_empty());
    let other = "import com.example.web.get\nimport com.example.web.routing\nimport io.ktor.server.routing.*\n\
                 fun route(path: String, build: () -> Unit) = build()\n\
                 val a = routing { route(\"/{id}\") { get(\"/{x}\") { } } }";
    assert!(words(other).is_empty(), "{:?}", words(other));
    let koin =
        "import org.koin.core.component.KoinComponent\nclass A : KoinComponent { val a = map.get(1); val b = get(2) }";
    assert!(words(koin).is_empty());
    assert!(
        words("import io.ktor.server.routing.get\n// get(\"/{id}\") { }\nval s = \"get { call.respond(1) }\"")
            .is_empty()
    );
    assert!(words(&fixture("ktor-app/src/main/kotlin/com/example/orders/Orders.kt")).is_empty());
    // WireMock's `get` next to a client of Ktor's.
    let stubs = words(&fixture("ktor-app/src/test/kotlin/com/example/orders/StockClientTest.kt"));
    assert_eq!(stubs, ["Structure: runBlocking"]);
}

#[test]
fn names_may_be_imported_as_others() {
    let text = "import io.ktor.server.routing.get as read\nimport io.ktor.server.routing.Route\n\
                fun Route.a() { read(\"/a\") { } }";
    assert_eq!(words(text), ["Entry: read"]);
}

/// Tags of kotlinx.html and parts of an answer have names that routes and providers have as well.
#[test]
fn html_and_headers_are_no_routes() {
    let text = r#"
import io.ktor.server.auth.*
import io.ktor.server.response.*
import io.ktor.server.routing.*
import kotlinx.html.*

fun Application.site() {
    install(Authentication) { form("staff") { validate { null } } }
    routing {
        get("/") {
            call.response.header("X-A", "b")
            call.respondHtml { head { title("a") }; body { header("top") { }; form("/login") { } } }
            launch { return@launch }
        }
        delete(store, hash)
    }
}
"#;
    assert_eq!(
        words(text),
        [
            "Structure: install",
            "Name: Authentication",
            "Structure: form",
            "Call: validate",
            "Structure: routing",
            "Entry: get",
            "Property: call",
            "Property: call",
            "Call: respondHtml",
        ]
    );
}

/// The brackets of a file that is being typed don't match, and nothing outside them changes its colour.
#[test]
fn half_written_code_keeps_its_words() {
    let whole = fixture("ktor-app/src/main/kotlin/com/example/orders/SiteRoutes.kt");
    let all = words(&whole);
    assert!(all.contains(&"Entry: sse".to_owned()) && all.contains(&"Entry: swaggerUI".to_owned()), "{all:?}");
    let typed = whole.replace("get(\"/health\") {", "get(\"/health\") { call.respondText(\"");
    assert!(words(&typed).len() >= all.len());
    // Any cut of the text is read to its end.
    for at in (0..whole.len()).filter(|at| whole.is_char_boundary(*at)) {
        words(&whole[..at]);
        words(&whole[at..]);
    }
}

#[test]
fn strings_nest_code_and_code_nests_strings() {
    let head = "import io.ktor.server.routing.get\nimport io.ktor.server.response.respondText\n";
    let text = format!(
        "{head}get(\"${{base(\"{{no}}\")}}/{{id}}$rest/{{tail...}}\") {{ call.respondText(\"\"\"a \"b\" ${{if (x) \"}}\" else y}}\"\"\") }}"
    );
    assert_eq!(
        words(&text),
        ["Entry: get", "Parameter: {id}", "Parameter: {tail...}", "Property: call", "Call: respondText"]
    );
}

/// Ten thousand lines are read within a frame or two, as they are on every keystroke.
#[test]
fn long_files_are_read_in_linear_time() {
    let body = fixture("ktor-app/src/main/kotlin/com/example/orders/SiteRoutes.kt");
    let text = body.repeat(10_000 / body.lines().count() + 1);
    let start = std::time::Instant::now();
    let found = kotlin_dsl(&text).len();
    let took = start.elapsed();
    eprintln!("{} lines, {found} words: {took:?}", text.lines().count());
    assert!(took.as_millis() < 1000, "{took:?}");
    // Brackets that are never closed cost no more.
    let open = format!("import io.ktor.server.routing.*\n{}", "get(\"/a\") { ".repeat(20_000));
    let start = std::time::Instant::now();
    assert_eq!(kotlin_dsl(&open).len(), 20_000);
    assert!(start.elapsed().as_millis() < 2000, "{:?}", start.elapsed());
}

#[test]
fn roles_are_of_the_words_alone() {
    let text = "import io.ktor.server.routing.routing\nрouting\nval é = routing { }";
    let found = kotlin_dsl(text);
    assert_eq!(found.len(), 1);
    assert_eq!((&text[found[0].0.clone()], found[0].1), ("routing", DslRole::Structure));
}

fn outline(text: &str) -> Vec<String> {
    let line = |i: &ide_core::OutlineItem| format!("{} {}-{}", i.name, i.range.start.line, i.range.end.line);
    super::ktor_outline(text).iter().map(line).collect()
}

#[test]
fn routes_are_entries_of_the_structure() {
    let text = r#"import io.ktor.server.http.content.staticResources
import io.ktor.server.resources.get
import io.ktor.server.routing.*
import io.ktor.server.websocket.webSocket

fun Application.site() {
    routing {
        authenticate("a") {
            route("orders") {
                get { }
                post<Order> {
                    call.respond(1)
                }
                delete("/{id}") { client.get("/x") }
            }
        }
        get(Paths.STOCK, { summary = "a" }) { }
        get<Articles.Id> { }
        method(HttpMethod.Put) { handle { } }
        webSocket(path = "/echo") { }
        staticResources("/assets", "static")
    }
}
"#;
    assert_eq!(
        outline(text),
        [
            "route /orders 8-14",
            "GET 9-9",
            "POST Order 10-12",
            "DELETE /{id} 13-13",
            "GET Paths.STOCK 16-16",
            "GET Articles.Id 17-17",
            "PUT 18-18",
            "ANY 18-18",
            "WS /echo 19-19",
            "staticResources /assets 20-20",
        ]
    );
    assert!(outline("import com.example.get\nval a = get(\"/a\") { }").is_empty());
    assert!(outline("import io.ktor.client.request.get\nval a = client.get(\"/a\") { }").is_empty());
}

/// The names read that their path does not have, each with the one that is meant.
fn unknown(handler: &str) -> Vec<(String, Option<String>)> {
    let text = format!(
        "import io.ktor.server.routing.*\nfun Application.a() {{ routing {{ route(\"/shops/{{shopId}}\") {{ {handler} }} }} }}"
    );
    super::unknown_path_parameters(&text).into_iter().map(|p| (p.name, p.meant)).collect()
}

#[test]
fn a_mistyped_parameter_of_the_path_is_found() {
    let sku = |name: &str| vec![(name.to_owned(), Some("sku".to_owned()))];
    assert_eq!(unknown("get(\"/{sku}\") { call.parameters[\"skuu\"] }"), sku("skuu"));
    assert_eq!(unknown("get(\"/{sku?}\") { call.parameters.getOrFail<Int>(\"sk\") }"), []);
    assert_eq!(unknown("get(\"/{sku...}\") { call.parameters.getOrFail(\"suk\") }"), sku("suk"));
    let shop = vec![("shopID_".to_owned(), Some("shopId".to_owned()))];
    assert_eq!(unknown("get { launch { call.parameters[\"shopID_\"] } }"), shop);
}

#[test]
fn a_name_that_may_be_of_the_query_is_left_alone() {
    for handler in [
        "get(\"/{sku}\") { call.parameters[\"sku\"]; call.parameters[\"shopId\"] }",
        // The query's.
        "get(\"/{sku}\") { call.parameters[\"page\"] }",
        // The one of the path is read: this is another.
        "get(\"/{sku}\") { call.parameters[\"sku\"]; call.parameters[\"skus\"] }",
        "get(\"/{sku}\") { call.request.queryParameters[\"skuu\"] }",
        "get(\"/{sku}\") { other.parameters[\"skuu\"]; call.parameters[name]; call.parameters[\"sku$n\"] }",
        "get(\"/{id}\") { call.parameters[\"ids\"] }",
        // Of the route inside, which has it.
        "route(\"/{sku}\") { get(\"/{skuu}\") { call.parameters[\"skuu\"] } }",
    ] {
        assert_eq!(unknown(handler), [], "{handler}");
    }
}

#[test]
fn path_parameters_are_those_of_the_path_alone() {
    let none = |name: &str| vec![(name.to_owned(), None)];
    assert_eq!(unknown("get(\"/{sku}\") { call.pathParameters[\"page\"] }"), none("page"));
    assert_eq!(unknown("get(Paths.ITEM) { call.pathParameters[\"page\"] }"), [], "the constant may have it");
    assert_eq!(unknown("get(\"$base/{sku}\") { call.pathParameters[\"page\"] }"), []);
    let mounted =
        "import io.ktor.server.routing.*\nfun Route.a() { get(\"/{sku}\") { call.pathParameters[\"page\"] } }";
    assert_eq!(super::unknown_path_parameters(mounted), [], "where it is mounted may have it");
}

#[test]
fn a_grpc_service_its_server_and_its_client_have_their_colours() {
    let text = r#"
import com.example.GreeterGrpcKt
import io.grpc.ManagedChannelBuilder
import io.grpc.ServerBuilder
import io.grpc.ServerInterceptor
import io.grpc.Status
import kotlinx.coroutines.flow.flow

class Greeter(val log: Log) : GreeterGrpcKt.GreeterCoroutineImplBase() {
    override suspend fun sayHello(request: HelloRequest): HelloReply {
        if (bad) throw Status.NOT_FOUND.withDescription("x").asException()
        return helloReply { message = "a" }
    }
    override fun many(request: HelloRequest) = flow { emit(1) }
    private fun helper() = 1
}

class Auth : ServerInterceptor {
    override fun interceptCall(call: Call) = next(call)
}

fun main() {
    ServerBuilder.forPort(8080).addService(Greeter(log)).intercept(Auth()).build().start()
    val channel = ManagedChannelBuilder.forAddress("localhost", 8080).usePlaintext().build()
    val stub = GreeterGrpcKt.GreeterCoroutineStub(channel)
    stub.withDeadlineAfter(1, SECONDS)
    println(stub.sayHello(request))
}
"#;
    assert_eq!(
        words(text),
        [
            "Name: GreeterGrpcKt",
            "Structure: GreeterCoroutineImplBase",
            "Entry: sayHello",
            "Name: Status",
            "Call: withDescription",
            "Call: asException",
            "Entry: many",
            "Structure: flow",
            "Call: emit",
            "Entry: interceptCall",
            "Structure: ServerBuilder",
            "Call: forPort",
            "Entry: addService",
            "Call: intercept",
            "Structure: ManagedChannelBuilder",
            "Call: forAddress",
            "Call: usePlaintext",
            "Name: GreeterGrpcKt",
            "Structure: GreeterCoroutineStub",
            "Call: withDeadlineAfter",
            "Entry: sayHello",
        ]
    );
    assert_eq!(words("import a.Status\nclass AGrpc\nval a = Status.OK.withDescription(1)"), [""; 0]);
}

#[test]
fn kotlinx_rpc_has_its_services_and_their_calls() {
    let text = r#"
import io.ktor.server.application.install
import io.ktor.server.routing.routing
import kotlinx.rpc.annotations.Rpc
import kotlinx.rpc.krpc.ktor.server.Krpc
import kotlinx.rpc.krpc.ktor.server.rpc
import kotlinx.rpc.withService

@Rpc
interface Shop {
    suspend fun order(item: String): Receipt
}

fun Application.module() {
    install(Krpc)
    routing {
        rpc("/shop") {
            rpcConfig { serialization { } }
            registerService<Shop> { ShopImpl() }
        }
    }
}

suspend fun buy() {
    val shop = client.withService<Shop>()
    shop.order("a")
}
"#;
    assert_eq!(
        words(text),
        [
            "Annotation: Rpc",
            "Entry: order",
            "Structure: install",
            "Name: Krpc",
            "Structure: routing",
            "Entry: rpc",
            "Structure: rpcConfig",
            "Structure: serialization",
            "Entry: registerService",
            "Call: withService",
            "Entry: order",
        ]
    );
    assert_eq!(outline(text), ["RPC /shop 16-19"]);
}

#[test]
fn a_class_names_the_service_it_serves_and_its_calls() {
    let text = r#"
import com.example.v1.GreeterGrpcKt
import com.example.v2.ShopGrpcKt.ShopCoroutineImplBase

class Greeter(val log: Log) : GreeterGrpcKt.GreeterCoroutineImplBase(), Closeable {
    override suspend fun sayHello(request: HelloRequest) = object : Base() { override fun other() = 1 }
    private fun helper() = 1
}
class Shop : ShopCoroutineImplBase() {
    override fun list(request: Query): Flow<Item> = flow { }
}
class Old : OldGrpc.OldImplBase() { override fun call(a: A, b: StreamObserver<B>) { } }
class Empty : EmptyGrpcKt.EmptyCoroutineImplBase()
class None : MyImplBase() { override fun a() { } }
"#;
    let word = |r: &std::ops::Range<usize>| text[r.clone()].to_owned();
    let found = super::grpc_services(text);
    let found: Vec<_> = found
        .iter()
        .map(|s| {
            let methods: Vec<_> = s.methods.iter().map(word).collect();
            format!("{} {} {:?} {methods:?}", word(&s.class), s.service, s.package.as_deref().unwrap_or(""))
        })
        .collect();
    assert_eq!(
        found,
        [
            r#"Greeter Greeter "com.example.v1" ["sayHello"]"#,
            r#"Shop Shop "com.example.v2" ["list"]"#,
            r#"Old Old "" ["call"]"#,
        ]
    );
}
