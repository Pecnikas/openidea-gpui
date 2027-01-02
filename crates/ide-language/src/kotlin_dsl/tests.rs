use super::{KotlinRole, KtorVersion, kotlin_paints};

/// The words of `text` with a role, as `role: word`, without the braces of lambdas.
fn words_of(text: &str, ktor: KtorVersion) -> Vec<String> {
    let found = kotlin_paints(text, ktor);
    assert!(found.windows(2).all(|w| w[0].0.end <= w[1].0.start), "in order and apart: {found:?}");
    let quiet = [KotlinRole::LambdaBrace, KotlinRole::Template];
    let plain = found.into_iter().filter(|(_, role)| !quiet.contains(role));
    plain.map(|(range, role)| format!("{role:?}: {}", &text[range])).collect()
}

fn words(text: &str) -> Vec<String> {
    words_of(text, KtorVersion(3, 3, 1))
}

fn fixture(path: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures").join(path);
    std::fs::read_to_string(path).unwrap()
}

const SERVER: &str = r#"
import io.ktor.server.application.*
import io.ktor.server.plugins.statuspages.StatusPages
import io.ktor.server.request.receive
import io.ktor.server.response.*
import io.ktor.server.routing.*
import io.ktor.server.websocket.webSocket

fun Application.module() {
    install(StatusPages) {
        exception<Throwable> { call, cause -> call.respondText("$cause") }
    }
    routing {
        route("/api/{version}") {
            get("/{id}/{name?}") { call.respond(stock.get(call.parameters["id"])) }
            post<Item> { call.respond(call.receive<Item>()) }
        }
        webSocket("/echo") { for (frame in incoming) send(frame) }
    }
}
"#;

#[test]
fn a_server_has_the_style_of_its_marker() {
    assert_eq!(
        words(SERVER),
        [
            "ExtensionCall: install",
            "PackageProperty: StatusPages",
            "Dsl(1): exception",
            "SuspendCall: respondText",
            "Dsl(1): routing",
            "Dsl(1): route",
            "PathParameter: {version}",
            "Dsl(1): get",
            "PathParameter: {id}",
            "PathParameter: {name?}",
            "InstanceProperty: call",
            "SuspendCall: respond",
            "InstanceProperty: call",
            "Dsl(1): post",
            "InstanceProperty: call",
            "SuspendCall: respond",
            "InstanceProperty: call",
            "SuspendCall: receive",
            "ExtensionCall: webSocket",
            "InstanceProperty: incoming",
            "SuspendCall: send",
        ]
    );
}

/// What Ktor marks as a DSL, and with which annotation, differs between its versions.
#[test]
fn routes_follow_the_version_of_ktor() {
    let get = |version| words_of(SERVER, version).into_iter().find(|w| w.ends_with(": get")).unwrap();
    assert_eq!(get(KtorVersion(2, 3, 13)), "Dsl(2): get");
    assert_eq!(get(KtorVersion(3, 0, 0)), "Dsl(1): get");
    assert_eq!(get(KtorVersion(3, 3, 2)), "ExtensionCall: get");
    assert_eq!(get(KtorVersion::default()), "ExtensionCall: get");
    let routing = |version| words_of(SERVER, version).into_iter().find(|w| w.ends_with(": routing")).unwrap();
    assert_eq!(routing(KtorVersion::default()), "Dsl(1): routing");
}

#[test]
fn a_client_suspends_and_its_requests_are_built_with_extensions() {
    let text = r#"
import io.ktor.client.HttpClient
import io.ktor.client.plugins.HttpTimeout
import io.ktor.client.request.*

class Shop(private val cache: Map<String, String>) {
    private val web = HttpClient(CIO) {
        install(HttpTimeout) { requestTimeoutMillis = 1000 }
    }
    suspend fun load(id: Int) = web.get("/items/$id") { header("X-A", "1"); setBody(id) }
    fun cached(key: String) = cache.get(key)
}
"#;
    assert_eq!(
        words(text),
        [
            "InstanceProperty: cache",
            "InstanceProperty: web",
            "Dsl(1): HttpClient",
            "Dsl(1): install",
            "PackageProperty: HttpTimeout",
            "MutableProperty: requestTimeoutMillis",
            "InstanceProperty: web",
            "SuspendCall: get",
            "ExtensionCall: header",
            "ExtensionCall: setBody",
            "InstanceProperty: cache",
        ]
    );
}

#[test]
fn koin_has_the_styles_of_its_markers() {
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
    single<Store>(named("main")) { DiskStore(get(), get(named("limit"))) }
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
            "PackageProperty: app",
            "Dsl(1): module",
            "Dsl(1): includes",
            "Dsl(1): single",
            "PackageCall: named",
            "Dsl(1): get",
            "Dsl(1): get",
            "PackageCall: named",
            "Dsl(1): factoryOf",
            "Dsl(1): bind",
            "Dsl(1): scope",
            "Dsl(1): scoped",
            "Dsl(1): get",
            "Annotation: @Single",
            "InstanceProperty: size",
            "InstanceProperty: store",
            "ExtensionCall: inject",
            "Dsl(3): startKoin",
            "Dsl(3): modules",
            "PackageProperty: app",
        ]
    );
}

#[test]
fn coroutines_are_told_apart_by_what_their_functions_are() {
    let text = r#"
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.*

fun ticks() = flow { emit(1); delay(10) }.onEach { log(it) }
suspend fun run() = supervisorScope {
    launch { ticks().collect { println(it) } }
    withContext(Dispatchers.IO) { return@withContext 1 }
}
"#;
    assert_eq!(
        words(text),
        [
            "PackageCall: flow",
            "SuspendCall: emit",
            "SuspendCall: delay",
            "ExtensionCall: onEach",
            "SuspendCall: supervisorScope",
            "ExtensionCall: launch",
            "PackageCall: ticks",
            "SuspendCall: collect",
            "PackageCall: println",
            "SuspendCall: withContext",
            "Label: @withContext",
        ]
    );
}

#[test]
fn what_the_file_declares_and_what_the_syntax_says_is_known() {
    let text = r#"
@file:JvmName("Shop")
const val LIMIT = 3
var count = 0

@Deprecated(message = "old")
class Shop(val name: String, size: Int) {
    private var open = false
    val all = listOf(name)
    fun show(title: String, name: Int = 1): String {
        val here = name + LIMIT
        var total = here
        total += count
        open = true
        outer@ for (x in all) break@outer
        return label(text = title, size = total) { value -> value + it }
    }
    fun own() = name
}
fun String.label(text: String, size: Int, show: (Int) -> Int) = text
fun make() = Shop(name = "a", 1).apply { open() }
fun use() = "a".label("b", 1) { it }
"#;
    assert_eq!(
        words(text),
        [
            "Annotation: @file:JvmName",
            "PackageProperty: LIMIT",
            "MutablePackageProperty: count",
            "Annotation: @Deprecated",
            "NamedArgument: message =",
            "InstanceProperty: name",
            "MutableProperty: open",
            "InstanceProperty: all",
            "PackageCall: listOf",
            "InstanceProperty: name",
            "PackageProperty: LIMIT",
            "MutableVariable: total",
            "MutableVariable: total",
            "MutablePackageProperty: count",
            "MutableProperty: open",
            "Label: outer@",
            "InstanceProperty: all",
            "Label: @outer",
            "ExtensionCall: label",
            "NamedArgument: text =",
            "NamedArgument: size =",
            "MutableVariable: total",
            "InstanceProperty: name",
            "NamedArgument: name =",
            "ExtensionCall: apply",
            "ExtensionCall: label",
        ]
    );
}

/// The same names from elsewhere are ordinary functions.
#[test]
fn what_is_not_imported_from_the_libraries_stays_plain() {
    let other = "import com.example.web.get\nimport com.example.web.routing\nimport io.ktor.server.routing.*\n\
                 val a = routing { get(\"/{x}\") { } }";
    // They are functions of a package, but no routes.
    assert_eq!(words(other), ["PackageProperty: a", "PackageCall: routing", "PackageCall: get"]);
    let koin = "import org.koin.core.component.KoinComponent\nclass A : KoinComponent { fun a() = map.get(1) }";
    assert_eq!(words(koin), [""; 0]);
    let comment = "import io.ktor.server.routing.get\n// get(\"/{id}\") { }\nfun a() = \"get { call.respond(1) }\"";
    assert_eq!(words(comment), [""; 0]);
    // A function of the file's own package goes before one of a star import.
    assert_eq!(words("import io.ktor.server.routing.*\nfun Route.a() { delete(store, hash) }"), [""; 0]);
    // A parameter hides what the block has.
    let hidden = "import io.ktor.server.routing.*\nfun Route.a() { get(\"/\") { list.map { call -> call } } }";
    assert_eq!(words(hidden), ["Dsl(1): get", "ExtensionCall: map"]);
}

/// Tags of kotlinx.html and parts of an answer have names that routes and providers have as well.
#[test]
fn html_and_headers_are_no_routes() {
    let text = r#"
import io.ktor.server.html.*
import io.ktor.server.response.*
import io.ktor.server.routing.*
import kotlinx.html.*

fun Route.site() {
    get("/") {
        call.response.header("X-A", "b")
        call.respondHtml { head { title("a") }; body { header("top") { }; form("/login") { } } }
    }
}
"#;
    assert_eq!(
        words(text),
        [
            "Dsl(1): get",
            "InstanceProperty: call",
            "ExtensionCall: header",
            "InstanceProperty: call",
            "SuspendCall: respondHtml",
            "Dsl(2): head",
            "Dsl(2): title",
            "Dsl(2): body",
            "Dsl(2): header",
            "Dsl(2): form",
        ]
    );
}

#[test]
fn names_may_be_imported_as_others() {
    let text = "import io.ktor.server.routing.get as read\nimport io.ktor.server.routing.Route\n\
                fun Route.a() { read(\"/a\") { } }";
    assert_eq!(words(text), ["Dsl(1): read"]);
}

/// The brackets of a file that is being typed don't match, and nothing outside them changes its colour.
#[test]
fn half_written_code_keeps_its_words() {
    let whole = fixture("ktor-app/src/main/kotlin/com/example/orders/SiteRoutes.kt");
    let all = words(&whole);
    let typed = whole.replace("get(\"/health\") {", "get(\"/health\") { call.respondText(\"");
    assert!(words(&typed).len() + 2 >= all.len());
    // Any cut of the text is read to its end.
    for at in (0..whole.len()).filter(|at| whole.is_char_boundary(*at)) {
        words(&whole[..at]);
        words(&whole[at..]);
    }
}

#[test]
fn strings_nest_code_and_code_nests_strings() {
    let head = "import io.ktor.server.routing.*\n";
    let text = format!(
        "{head}fun Route.a() {{ get(\"${{base(\"{{no}}\")}}/{{id}}$rest/{{tail...}}\") {{ say(\"\"\"a \"b\" ${{if (x) \"}}\" else y}}\"\"\") }} }}"
    );
    assert_eq!(words(&text), ["Dsl(1): get", "PathParameter: {id}", "PathParameter: {tail...}"]);
}

/// Ten thousand lines are read within a frame or two, as they are on every keystroke.
#[test]
fn long_files_are_read_in_linear_time() {
    let body = fixture("ktor-app/src/main/kotlin/com/example/orders/SiteRoutes.kt");
    let text = body.repeat(10_000 / body.lines().count() + 1);
    kotlin_paints("", KtorVersion::default());
    let start = std::time::Instant::now();
    let found = kotlin_paints(&text, KtorVersion::default()).len();
    let took = start.elapsed();
    eprintln!("{} lines, {found} words: {took:?}", text.lines().count());
    assert!(took.as_millis() < 1500, "{took:?}");
    // Brackets that are never closed cost no more than they have to.
    let open = format!("import io.ktor.server.routing.*\nfun Route.a() {{\n{}", "get(\"/a\") { ".repeat(1_000));
    assert!(kotlin_paints(&open, KtorVersion(3, 0, 0)).len() >= 1_000);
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

#[test]
fn infix_extensions_of_kotlin_are_known() {
    let text = "fun a(to: Int) { val x = mapOf(\"a\" to 1, b to (2)); for (i in 0 until 9 step 2) f(to) }";
    let want =
        ["PackageCall: mapOf", "ExtensionCall: to", "ExtensionCall: to", "ExtensionCall: until", "ExtensionCall: step"];
    assert_eq!(words(text), want);
}

#[test]
fn the_body_of_a_class_is_no_lambda() {
    let text = "class A : Base() {\n    val x = 1\n}\nfun a() = run { 1 }";
    let found = kotlin_paints(text, KtorVersion::default());
    let braces = found.iter().filter(|(_, role)| *role == KotlinRole::LambdaBrace);
    assert_eq!(braces.map(|(range, _)| range.start).collect::<Vec<_>>(), [text.find("{ 1").unwrap(), text.len() - 1]);
}

#[test]
fn suspending_calls_have_a_role_of_their_own() {
    let text = r#"
import io.ktor.server.routing.*
import io.ktor.server.sse.sse
import io.ktor.sse.ServerSentEvent
import io.ktor.utils.io.*
import kotlinx.coroutines.*

val bytes = "a".toByteArray()
suspend fun load(): Int = 1
suspend fun Int.twice() = load()

fun Route.site() {
    sse("/events") { send(ServerSentEvent("ready")) }
    get("/x") { async { 1 }.await().twice(); launch { }.join(); job.join(); list.join() }
}
fun names(list: List<String>) = list.join()
"#;
    let found = words(text);
    let suspends: Vec<&str> = found.iter().filter_map(|w| w.strip_prefix("SuspendCall: ")).collect();
    assert_eq!(suspends, ["load", "send", "await", "twice", "join", "join"]);
}

#[test]
fn infix_functions_of_the_file_and_of_libraries_are_known() {
    let text = "import org.koin.dsl.bind\ninfix fun Int.plus2(b: Int) = this\nclass A { infix fun meet(b: A) = b }\n\
                fun f(a: A) { a meet a; 1 plus2 2; x zip y; 1 and 2 shl 3; single { A() } bind B::class; if (a) to(b) }";
    assert_eq!(words(text), ["ExtensionCall: plus2", "ExtensionCall: zip", "Dsl(1): bind"]);
}

#[test]
fn type_parameters_are_known_in_what_they_are_declared_for() {
    let text = "class Box<out T : Any>(val value: T) {\n    fun <R> map(f: (T) -> R): Box<R> = Box(f(value))\n\
                \n    fun T.other(r: R) = T::class\n}\ninline fun <reified K, in V> f(k: K): Map<K, V>\n    where K : V = g<K>()\n\
                val <E> List<E>.first: E get() = this[0]\nval x: T = E\ntypealias Of<A> = Map<A, T>\n";
    let found = words(text);
    let names = found.iter().filter_map(|w| w.strip_prefix("TypeParameter: "));
    assert_eq!(names.collect::<String>(), "TTRTRRTTKVKKVKVKEEEAA");
}

#[test]
fn a_parameter_whose_class_is_in_the_file_has_its_properties() {
    let text = "class Box(val item: Int, var count: Int) { fun f(other: Box) = other.count + other.item + other.a.count }\n\
                fun g(other: Int) = other.count";
    let found = words(text);
    assert_eq!(found[2..], ["MutableProperty: count", "InstanceProperty: item"]);
}

#[test]
fn common_extensions_are_known_without_their_imports() {
    let text = "val a = listOf<Int>(3).plus(4).first()\nval b = m.filterKeys { it > 1 }\nval c = s.trim().uppercase()\n\
                val d = queue.take() + 1.plus(2)";
    let found = words(text);
    let names = found.iter().filter_map(|w| w.strip_prefix("ExtensionCall: "));
    assert_eq!(names.collect::<Vec<_>>(), ["plus", "first", "filterKeys", "uppercase"]);
}

#[test]
fn an_annotation_is_whole() {
    let text = "@file:Suppress(\"a\")\n@JvmInline value class A(@get:JvmName(\"b\") val b: List<@UnsafeVariance Int>)\n\
                @a.b.Single class B";
    let found = words(text);
    let names: Vec<&str> = found.iter().filter_map(|w| w.strip_prefix("Annotation: ")).collect();
    assert_eq!(names, ["@file:Suppress", "@JvmInline", "@get:JvmName", "@UnsafeVariance", "@a.b.Single"]);
}

#[test]
fn lexemes_need_no_syntax() {
    use super::{KotlinLexeme::*, kotlin_lexemes};
    let text = "/** D */ data class A(\n  val s = \"a\\n${if (x) 'c' else 0x1F}\" }}} ((\n  // c\n  private fun f() = data.open.get(null)\n  \
                get() = 1\n  value = object : B() {}";
    let found: Vec<_> = kotlin_lexemes(text).into_iter().map(|(range, kind)| (&text[range], kind)).collect();
    let want = [
        ("/** D */", DocComment),
        ("data", Keyword),
        ("class", Keyword),
        ("A", Type),
        ("val", Keyword),
        ("\"", String),
        ("a", String),
        ("\\n", Escape),
        ("if", Keyword),
        ("'c'", String),
        ("else", Keyword),
        ("0x1F", Number),
        ("\"", String),
        ("// c", Comment),
        ("private", Keyword),
        ("fun", Keyword),
        ("f", Function),
        ("null", Constant),
        ("get", Keyword),
        ("1", Number),
        ("object", Keyword),
    ];
    assert_eq!(found, want);
}
