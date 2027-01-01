//! The words of Ktor, Koin and coroutines: what each is for, and what may stand in its block.

use super::DslRole::{self, *};

/// What the receivers around a place offer without an import: the members of the DSL's blocks.
pub(super) mod inside {
    pub const ROUTE: u32 = 1;
    /// A `HttpClientConfig`.
    pub const CLIENT: u32 = 1 << 1;
    /// An application, its environment or a test of it.
    pub const APP: u32 = 1 << 2;
    pub const REQUEST: u32 = 1 << 3;
    pub const SOCKET: u32 = 1 << 4;
    pub const STATUS_PAGES: u32 = 1 << 5;
    pub const RETRY: u32 = 1 << 6;
    pub const AUTH: u32 = 1 << 7;
    pub const CORS: u32 = 1 << 8;
    pub const RATE_LIMIT: u32 = 1 << 9;
    /// The body of `createApplicationPlugin`.
    pub const PLUGIN: u32 = 1 << 10;
    /// Headers, parameters and the parts of a URL.
    pub const VALUES: u32 = 1 << 11;
    pub const MODULE: u32 = 1 << 12;
    /// The block of a Koin definition.
    pub const DEFINITION: u32 = 1 << 13;
    /// The block of `singleOf(::X)`.
    pub const OPTIONS: u32 = 1 << 14;
    pub const KOIN: u32 = 1 << 15;
    pub const FLOW: u32 = 1 << 16;
    pub const SESSIONS: u32 = 1 << 17;
    /// The block of `rpc("/x")` of kotlinx-rpc.
    pub const RPC: u32 = 1 << 18;
    /// The body of a class that serves the calls of a gRPC service, or intercepts them: what it overrides is one.
    pub const SERVICE: u32 = 1 << 19;
    /// The body of an `@Rpc interface`: every function is a call.
    pub const CALLS: u32 = 1 << 20;
}
use inside::*;

pub(super) type Meaning = (DslRole, u32);

/// Names that the standard library and other types also have: for these the receiver counts.
pub(super) const VERBS: &[&str] = &["get", "post", "put", "patch", "delete", "head", "options", "request"];

const ROUTE_CONDITIONS: &[&str] =
    &["route", "host", "port", "localPort", "accept", "contentType", "header", "param", "optionalParam"];
/// Functions of the DSL that are one only with a block: the same names have other uses in the same packages and in
/// kotlinx.html.
pub(super) fn takes_block(name: &str) -> bool {
    (ROUTE_CONDITIONS.contains(&name) || PROVIDERS.contains(&name)) && name != "route"
}

const STATIC: &[&str] =
    &["static", "staticFiles", "staticResources", "staticZip", "staticFileSystem", "singlePageApplication"];
const RESPONSES: &[&str] = &[
    "respond",
    "respondBytes",
    "respondBytesWriter",
    "respondFile",
    "respondHtml",
    "respondNullable",
    "respondOutputStream",
    "respondPath",
    "respondRedirect",
    "respondResource",
    "respondSource",
    "respondTemplate",
    "respondText",
    "respondTextWriter",
];
const RECEIVES: &[&str] = &[
    "receive",
    "receiveChannel",
    "receiveDeserialized",
    "receiveMultipart",
    "receiveNullable",
    "receiveOrNull",
    "receiveParameters",
    "receiveStream",
    "receiveText",
];
const PROVIDERS: &[&str] = &["basic", "bearer", "digest", "form", "jwt", "ldap", "oauth", "session"];
const REQUEST_PARTS: &[&str] = &[
    "accept",
    "basicAuth",
    "bearerAuth",
    "contentType",
    "cookie",
    "formData",
    "header",
    "headers",
    "host",
    "parameter",
    "port",
    "setBody",
    "timeout",
    "url",
];
const BODIES: &[&str] =
    &["body", "bodyAsBytes", "bodyAsChannel", "bodyAsText", "bodyOrNull", "readBytes", "readRawBytes"];
const SOCKETS: &[&str] = &["webSocket", "webSocketRaw", "webSocketSession", "ws", "wss", "wssSession"];
const SOCKET_CALLS: &[&str] = &["close", "readBytes", "readReason", "readText", "send", "sendSerialized"];
const HTTP_VALUES: &[&str] = &[
    "appendEncodedPathSegments",
    "appendPathSegments",
    "contentType",
    "cookies",
    "headers",
    "headersOf",
    "parameters",
    "parametersOf",
    "path",
    "takeFrom",
];

fn sse(name: &str) -> bool {
    matches!(name, "sse" | "sseSession" | "serverSentEvents" | "serverSentEventsSession")
}

/// A function of Ktor's `package`. One imported by its own name is known to be there; of a star import only the names
/// listed here are.
pub(super) fn ktor(package: &str, name: &str, by_name: bool) -> Option<Meaning> {
    let rest = package.strip_prefix("io.ktor")?.trim_start_matches('.');
    let has = |list: &[&str]| list.contains(&name);
    // A type is created, not called.
    let by_name = by_name && !name.starts_with(char::is_uppercase);
    let call = |list: &[&str], opens: u32| (by_name || has(list)).then_some((Call, opens));
    if let Some(client) = rest.strip_prefix("client") {
        let client = client.trim_start_matches('.');
        return match client {
            "" => (name == "HttpClient").then_some((Structure, CLIENT)),
            "request" | "request.forms" | "plugins.resources" | "features.resources" => {
                let verb = name.strip_prefix("prepare").unwrap_or(name).to_lowercase();
                if VERBS.contains(&verb.as_str()) || name.starts_with("submitForm") {
                    return Some((Entry, REQUEST));
                }
                call(REQUEST_PARTS, if name == "headers" || name == "formData" { VALUES } else { REQUEST })
            }
            "plugins.websocket" | "features.websocket" if has(SOCKETS) => Some((Entry, SOCKET | REQUEST)),
            "plugins.sse" if sse(name) => Some((Entry, SOCKET | REQUEST)),
            "plugins" | "features" if matches!(name, "defaultRequest" | "HttpResponseValidator") => {
                Some((Structure, REQUEST))
            }
            "plugins.auth.providers" | "features.auth.providers" if has(PROVIDERS) => Some((Structure, AUTH)),
            "engine.mock" if name == "MockEngine" => Some((Name, 0)),
            "engine.mock" => call(&["respond", "respondBadRequest", "respondError", "respondOk", "respondRedirect"], 0),
            "statement" | "call" => call(BODIES, 0),
            _ if client.starts_with("plugins") || client.starts_with("features") => call(REQUEST_PARTS, 0),
            _ => None,
        };
    }
    // Ktor 1 had the server's packages at the top.
    let server = rest.strip_prefix("server.");
    match server.unwrap_or(rest) {
        "routing" | "resources" | "locations" if rest != "resources" => {
            if name == "routing" {
                Some((Structure, ROUTE))
            } else if has(ROUTE_CONDITIONS) || name == "resource" || name == "method" {
                Some((if name == "method" { Entry } else { Structure }, ROUTE))
            } else if has(VERBS) || name == "handle" {
                Some((Entry, ROUTE))
            } else {
                call(&[], 0)
            }
        }
        "websocket" if matches!(name, "webSocket" | "webSocketRaw") => Some((Entry, SOCKET | ROUTE)),
        "websocket" => call(if server.is_some() { RECEIVES } else { SOCKET_CALLS }, 0),
        "sse" if server.is_some() && sse(name) => Some((Entry, SOCKET | ROUTE)),
        "http.content" if has(STATIC) => Some((Entry, 0)),
        "plugins.swagger" | "plugins.openapi" if matches!(name, "swaggerUI" | "openAPI") => Some((Entry, 0)),
        "application" => match name {
            "install" => Some((Structure, 0)),
            "createApplicationPlugin" | "createRouteScopedPlugin" => Some((Structure, PLUGIN)),
            _ => call(&["plugin", "pluginOrNull"], 0),
        },
        "engine" | "netty" | "cio" | "jetty" | "tomcat" => {
            let builds = ["embeddedServer", "applicationEngineEnvironment", "applicationEnvironment", "serverConfig"];
            let connects = ["commandLineEnvironment", "connector", "sslConnector"];
            (builds.contains(&name) || connects.contains(&name)).then_some((Structure, APP))
        }
        "testing" => match name {
            "testApplication" | "TestApplication" | "withTestApplication" | "withApplication" => Some((Structure, APP)),
            _ => call(&["handleRequest", "handleWebSocket", "handleWebSocketConversation"], REQUEST),
        },
        "auth" | "auth.jwt" | "auth.ldap" if name == "authenticate" || name == "authentication" => {
            Some((Structure, if name == "authenticate" { ROUTE } else { AUTH }))
        }
        "auth" | "auth.jwt" | "auth.ldap" if has(PROVIDERS) => Some((Structure, AUTH)),
        "plugins.ratelimit" if name == "rateLimit" => Some((Structure, ROUTE)),
        "response" | "html" | "freemarker" | "thymeleaf" | "mustache" | "velocity" | "pebble" | "jte" => {
            call(RESPONSES, 0)
        }
        "request" => call(RECEIVES, 0),
        "http" => has(HTTP_VALUES).then_some((Call, VALUES)),
        "util" | "config" => None,
        "sessions" => by_name.then_some((Call, 0)),
        part if part.starts_with("serialization") => call(&["cbor", "gson", "jackson", "json", "protobuf", "xml"], 0),
        _ => (by_name && server.is_some()).then_some((Call, 0)),
    }
}

/// What a plugin's block in `install(X) { … }` offers.
pub(super) fn plugin_block(name: &str) -> u32 {
    match name {
        "StatusPages" => STATUS_PAGES,
        "HttpRequestRetry" => RETRY,
        "Auth" | "Authentication" => AUTH,
        "CORS" => CORS,
        "RateLimit" => RATE_LIMIT,
        "DefaultRequest" => REQUEST,
        "DefaultHeaders" => VALUES,
        "Sessions" => SESSIONS,
        "Koin" | "KoinIsolated" => KOIN,
        _ => 0,
    }
}

/// A member of the blocks around a place, and whether it is one only with a block of its own.
type Member = (u32, &'static [&'static str], Meaning, bool);
const MEMBERS: &[Member] = &[
    (ROUTE, &["handle"], (Entry, ROUTE), false),
    (ROUTE | APP | CLIENT, &["install"], (Structure, 0), false),
    (ROUTE | APP, &["intercept"], (Structure, 0), true),
    (
        APP,
        &["application", "environment", "externalServices", "hosts", "serverConfig", "engine"],
        (Structure, APP),
        true,
    ),
    (APP, &["routing"], (Structure, ROUTE), true),
    (APP, &["createClient"], (Structure, CLIENT), true),
    (APP, &["connector", "sslConnector"], (Structure, 0), true),
    (APP, &["startApplication"], (Call, 0), false),
    (CLIENT, &["defaultRequest", "HttpResponseValidator"], (Structure, REQUEST), true),
    (CLIENT, &["engine"], (Structure, 0), true),
    (STATUS_PAGES, &["exception", "status", "unhandled"], (Entry, 0), true),
    (STATUS_PAGES, &["statusFile"], (Entry, 0), false),
    (
        RETRY,
        &[
            "constantDelay",
            "delayMillis",
            "exponentialDelay",
            "modifyRequest",
            "noRetry",
            "retryIf",
            "retryOnException",
            "retryOnExceptionIf",
            "retryOnExceptionOrServerErrors",
            "retryOnServerErrors",
        ],
        (Call, REQUEST),
        false,
    ),
    (AUTH, PROVIDERS, (Structure, AUTH), true),
    (
        AUTH,
        &[
            "authHeader",
            "challenge",
            "client",
            "credentials",
            "loadTokens",
            "providerLookup",
            "refreshTokens",
            "sendWithoutRequest",
            "skipWhen",
            "urlProvider",
            "validate",
            "verifier",
        ],
        (Call, 0),
        false,
    ),
    (
        CORS,
        &[
            "allowHeader",
            "allowHeaders",
            "allowHeadersPrefixed",
            "allowHost",
            "allowMethod",
            "allowOrigins",
            "anyHost",
            "anyMethod",
            "exposeHeader",
        ],
        (Call, 0),
        false,
    ),
    (SESSIONS, &["cookie", "header"], (Call, 0), false),
    (RATE_LIMIT, &["global", "register"], (Structure, RATE_LIMIT), true),
    (RATE_LIMIT, &["rateLimiter", "requestKey", "requestWeight", "modifyResponse"], (Call, 0), false),
    (
        PLUGIN,
        &[
            "onCall",
            "onCallReceive",
            "onCallRespond",
            "onClose",
            "onRequest",
            "onResponse",
            "transformRequestBody",
            "transformResponseBody",
        ],
        (Entry, 0),
        true,
    ),
    (PLUGIN | ROUTE, &["on"], (Entry, 0), true),
    (PLUGIN, &["transformBody"], (Call, 0), true),
    (REQUEST, &["headers"], (Call, VALUES), false),
    (REQUEST, &["accept", "cookie", "header", "parameter", "url"], (Call, VALUES | REQUEST), false),
    (
        VALUES,
        &["append", "appendAll", "appendIfNameAbsent", "appendPathSegments", "path", "takeFrom"],
        (Call, 0),
        false,
    ),
    (SOCKET, &["close", "flush", "receiveDeserialized", "send", "sendSerialized"], (Call, 0), false),
    (MODULE, DEFINITIONS, (Entry, DEFINITION), true),
    (MODULE, DEFINITIONS_OF, (Entry, OPTIONS), false),
    (MODULE, &["includes"], (Structure, 0), false),
    (MODULE, SCOPES, (Structure, MODULE), true),
    (DEFINITION, KOIN_REQUESTS, (Call, 0), false),
    (DEFINITION, &["getProperty", "getPropertyOrNull"], (Call, 0), false),
    (OPTIONS, &["bind", "binds", "createdAtStart", "onClose"], (Structure, 0), false),
    (OPTIONS, &["named", "qualifier"], (Name, 0), false),
    (RPC, &["rpcConfig", "serialization"], (Structure, 0), true),
    (RPC, &["registerService"], (Entry, 0), false),
    (KOIN, KOIN_SETUP, (Structure, KOIN), false),
    (FLOW, &["awaitClose", "emit", "emitAll", "send", "trySend"], (Call, 0), false),
];

/// The meaning of `name` as a member of the blocks `around`; `block`: it has one of its own.
pub(super) fn member(around: u32, name: &str, block: bool) -> Option<Meaning> {
    MEMBERS
        .iter()
        .find(|(blocks, names, _, needs)| around & blocks != 0 && (block || !needs) && names.contains(&name))
        .map(|m| m.2)
}

const DEFINITIONS: &[&str] = &["single", "factory", "scoped", "viewModel", "worker", "fragment"];
const DEFINITIONS_OF: &[&str] = &["singleOf", "factoryOf", "scopedOf", "viewModelOf", "workerOf", "fragmentOf"];
const SCOPES: &[&str] = &[
    "scope",
    "activityScope",
    "activityRetainedScope",
    "fragmentScope",
    "viewModelScope",
    "requestScope",
    "navigation",
];
const KOIN_REQUESTS: &[&str] = &["get", "getOrNull", "getAll", "inject", "injectOrNull"];
const KOIN_SETUP: &[&str] = &[
    "allowOverride",
    "androidContext",
    "androidFileProperties",
    "androidLogger",
    "createEagerInstances",
    "environmentProperties",
    "fileProperties",
    "lazyModules",
    "logger",
    "modules",
    "printLogger",
    "properties",
    "slf4jLogger",
    "workManagerFactory",
];
const KOIN_START: &[&str] = &[
    "KoinApplication",
    "KoinContext",
    "KoinIsolatedContext",
    "KoinMultiplatformApplication",
    "includes",
    "koin",
    "koinApplication",
    "koinConfiguration",
    "loadKoinModules",
    "startKoin",
    "stopKoin",
    "unloadKoinModules",
];
const KOIN_ANY: &[&str] = &[
    "activityViewModel",
    "checkModules",
    "getKoin",
    "getViewModel",
    "koinActivityViewModel",
    "koinInject",
    "koinNavViewModel",
    "koinViewModel",
    "parametersOf",
    "sharedViewModel",
    "viewModel",
];

/// A function of Koin's `package`, as [`ktor`] has them.
pub(super) fn koin(package: &str, name: &str, by_name: bool) -> Option<Meaning> {
    let rest = package.strip_prefix("org.koin")?.trim_start_matches('.');
    let has = |list: &[&str]| list.contains(&name);
    let by_name = by_name && !name.starts_with(char::is_uppercase);
    // `org.koin.androidx.viewmodel.dsl.viewModel` defines one; `….ext.android.viewModel` asks for one.
    let dsl = rest.split('.').any(|part| part == "dsl");
    Some(match name {
        "module" | "lazyModule" => (Structure, MODULE),
        "named" | "qualifier" | "_q" | "_qn" => (Name, 0),
        "bind" | "binds" | "createdAtStart" | "onClose" | "withOptions" | "override" => (Structure, OPTIONS),
        _ if has(KOIN_START) || has(KOIN_SETUP) => (Structure, KOIN),
        _ if dsl && has(DEFINITIONS) => (Entry, DEFINITION),
        _ if has(DEFINITIONS_OF) => (Entry, OPTIONS),
        _ if dsl && has(SCOPES) => (Structure, MODULE),
        _ if has(KOIN_REQUESTS) => {
            let asks = ["core.component", "ktor.ext", "java", "test", "android.ext.android", "compose"];
            return (by_name || asks.contains(&rest)).then_some((Call, 0));
        }
        _ => return (by_name || has(KOIN_ANY)).then_some((Call, 0)),
    })
}

/// A function of coroutines and flows. Of them only the builders and what hands a value over are told apart from
/// other functions: a chain of `map` and `filter` stays plain.
pub(super) fn coroutines(package: &str, name: &str) -> Option<Meaning> {
    let rest = package.strip_prefix("kotlinx.coroutines")?;
    Some(match name {
        "flow" | "channelFlow" | "callbackFlow" | "produce" => (Structure, FLOW),
        "launch" | "async" | "runBlocking" | "runTest" | "withContext" | "withTimeout" | "withTimeoutOrNull"
        | "coroutineScope" | "supervisorScope" | "select" | "actor" => (Structure, 0),
        "collect" | "collectLatest" | "launchIn" | "stateIn" | "shareIn" | "flowOn" if rest == ".flow" => (Call, 0),
        "delay" | "awaitAll" | "joinAll" | "awaitClose" | "await" => (Call, 0),
        _ => return None,
    })
}

/// A function of kotlinx-rpc, whose services Ktor or gRPC carry.
pub(super) fn rpc(package: &str, name: &str) -> Option<Meaning> {
    let rest = package.strip_prefix("kotlinx.rpc")?;
    Some(match name {
        "rpc" | "grpc" if rest.contains("server") => (Entry, ROUTE | RPC),
        "rpc" => (Entry, REQUEST | RPC),
        "GrpcServer" | "GrpcClient" | "KtorRpcClient" => (Structure, RPC),
        "installKrpc" | "rpcConfig" => (Structure, RPC),
        "registerService" => (Entry, 0),
        "withService" => (Call, 0),
        _ => return None,
    })
}

/// The classes of gRPC that servers and channels are built with.
pub(super) fn grpc_builder(name: &str) -> bool {
    matches!(name, "Grpc" | "InProcessServerBuilder" | "InProcessChannelBuilder" | "ManagedChannelBuilder")
        || matches!(name, "NettyServerBuilder" | "NettyChannelBuilder" | "OkHttpChannelBuilder" | "ServerBuilder")
        || name == "ServerInterceptors"
}

/// A method of gRPC's builders, stubs and `Status`, whose receivers are not imported.
pub(super) fn grpc_member(name: &str) -> Option<DslRole> {
    Some(match name {
        "addService" => Entry,
        "asException" | "asRuntimeException" | "withCause" | "withDescription" => Call,
        "forAddress" | "forPort" | "forTarget" | "forName" | "intercept" | "interceptForward" | "usePlaintext" => Call,
        "useTransportSecurity" | "withDeadlineAfter" | "withInterceptors" | "withWaitForReady" => Call,
        _ => return None,
    })
}

/// What a function with this receiver has around it.
pub(super) fn receiver(ty: &str) -> Option<(&'static str, u32)> {
    const KTOR: &str = "io.ktor";
    const KOIN_LIB: &str = "org.koin";
    Some(match ty {
        "Route" | "Routing" | "RoutingRoot" | "RootRoute" | "RoutingNode" | "RoutingBuilder" => (KTOR, ROUTE),
        "Application" | "ApplicationTestBuilder" | "TestApplicationBuilder" | "ApplicationEngineEnvironmentBuilder" => {
            (KTOR, APP)
        }
        "HttpClientConfig" => (KTOR, CLIENT),
        "HttpRequestBuilder" | "DefaultRequestBuilder" => (KTOR, REQUEST),
        "HeadersBuilder" | "ParametersBuilder" | "URLBuilder" => (KTOR, VALUES),
        "StatusPagesConfig" => (KTOR, STATUS_PAGES),
        "AuthenticationConfig" => (KTOR, AUTH),
        "CORSConfig" => (KTOR, CORS),
        "ServerSSESession" => (KTOR, SOCKET),
        _ if ty.contains("WebSocket") && ty.ends_with("Session") => (KTOR, SOCKET),
        "Module" | "ScopeDSL" => (KOIN_LIB, MODULE),
        "Scope" => (KOIN_LIB, DEFINITION),
        "KoinApplication" => (KOIN_LIB, KOIN),
        "FlowCollector" | "ProducerScope" => ("kotlinx.coroutines", FLOW),
        _ => return None,
    })
}

/// What follows `call.` in a handler.
pub(super) const OF_CALL: &[&str] = &[
    "application",
    "attributes",
    "authentication",
    "parameters",
    "pathParameters",
    "principal",
    "queryParameters",
    "request",
    "response",
    "sessions",
];
