//! The HTTP endpoints a project declares, read from its sources: which files could declare a route (Spring, Micronaut
//! and JAX-RS, Ktor, Flask, FastAPI, Starlette and Django, Laravel and Symfony, ASP.NET Core, Node.js, Go, Axum), the
//! endpoints in them, their callers, and the mistakes in Axum routes. Each framework has its parser in a module of
//! its own. Nothing here knows a project or a window: `ide-host` decides what is scanned and keeps the results.

use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::cell::LazyCell;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

mod aspnet;
mod axum;
mod go;
mod jvm;
mod ktor;
mod matching;
mod node;
mod php;
mod python;
pub mod reach;
mod request;
mod source;

pub use ktor::{config, module_of, plugins};
pub use python::FlaskEndpoint;
pub use python::django::UrlNames;
use python::{django, drf, python_body, python_calls};

/// Files handed out at most, and bytes in total: the controllers and HTTP clients of a
/// large multi-project tree fit well inside these, and they are indexed once.
const MAX_FILES: usize = 8192;
const MAX_BYTES: usize = 128 << 20;
/// A single source bigger than this is not a controller.
const MAX_FILE_BYTES: u64 = 4 << 20;

#[derive(Clone, Debug)]
pub struct RouteSource {
    pub path: ide_core::IpcPath,
    pub text: String,
}

/// A text filter within [`RouteFiles`]: a file matches when it contains one of `words`
/// and one of `owners` (when `owners` is non-empty).
#[derive(Clone, Copy)]
struct RouteRule {
    words: &'static [&'static str],
    owners: &'static [&'static str],
}

impl RouteRule {
    fn matches(&self, text: &str) -> bool {
        self.words.iter().any(|w| text.contains(w))
            && (self.owners.is_empty() || self.owners.iter().any(|w| text.contains(w)))
    }
}

/// Which files a framework's routes can live in: a file matches at least one of `rules`.
#[derive(Clone, Copy)]
pub struct RouteFiles {
    extensions: &'static [&'static str],
    rules: &'static [RouteRule],
    /// Folders whose files declare no route of the project.
    skipped: &'static [&'static str],
    /// Whether a build puts copies of these files into its output, which is then left out, too.
    copied_by_builds: bool,
    /// Generated-source folders of a build, relative to the folder of its build file (`pom.xml`,
    /// `build.gradle(.kts)`): ignored by the project's VCS rules, but sources all the same.
    generated: &'static [&'static str],
    /// Words of the files with the constants that paths are made of; read only when there are files of `rules`.
    constants: &'static [&'static str],
}

/// Installed packages (a virtualenv the ignore rules don't cover) declare their own examples.
const PACKAGES: &[&str] = &["site-packages"];

/// Java / Kotlin web routes:
/// - Spring Web: sources that name a request mapping annotation and a controller, a Feign client
///   or an interface (such as an OpenAPI-generated `…Api`), excluding MapStruct `@Mapping` DTOs;
///   and every controller, since its mappings may all be on the interface it implements.
/// - JAX-RS (`jakarta.ws.rs` / `javax.ws.rs`): resources, `Application` subclasses, custom
///   `@HttpMethod` meta-annotations and sub-resources without a class-level `@Path`.
/// - Micronaut: controllers and the interfaces and base classes whose mappings they inherit.
///
/// Generated interfaces live in the build's output.
pub const SPRING: RouteFiles = RouteFiles {
    extensions: &["java", "kt", "kts"],
    rules: &[
        RouteRule {
            words: &["RequestMapping", "GetMapping", "PostMapping", "PutMapping", "DeleteMapping", "PatchMapping"],
            owners: &["Controller", "FeignClient", "interface"],
        },
        RouteRule {
            words: &["@RestController", "@Controller", "annotation.RestController", "stereotype.Controller"],
            owners: &[],
        },
        RouteRule {
            words: &["jakarta.ws.rs", "javax.ws.rs"],
            owners: &["Path", "Application", "HttpMethod", "GET", "POST", "PUT", "DELETE", "PATCH", "HEAD", "OPTIONS"],
        },
        RouteRule { words: &["io.micronaut.http.annotation"], owners: &[] },
    ],
    skipped: PACKAGES,
    copied_by_builds: false,
    generated: &["target/generated-sources", "build/generated"],
    constants: &[],
};
/// Flask, FastAPI, Starlette and Django routes: Python sources that import one of the first three (blueprints, routers and
/// the modules registering them all do), Django's URLconfs and the settings that name the root one, and the view sets
/// and registrations of Django REST Framework.
pub const PYTHON: RouteFiles = RouteFiles {
    extensions: &["py"],
    rules: &[RouteRule {
        words: &[
            "flask",
            "fastapi",
            "starlette",
            "rest_framework",
            "ViewSet",
            ".register",
            "urlpatterns",
            "django.urls",
            "django.conf.urls",
            "ROOT_URLCONF",
        ],
        owners: &[],
    }],
    skipped: PACKAGES,
    copied_by_builds: false,
    generated: &[],
    constants: &[],
};
/// Laravel and Symfony routes: PHP sources that call the `Route` facade or carry a `Route`
/// attribute or annotation, and the YAML files that give a route its controller. Not the
/// installed packages, nor what the frameworks generate (Symfony's `var`, Laravel's `storage`).
pub(crate) const PHP: RouteFiles = RouteFiles {
    extensions: &["php", "yaml", "yml"],
    rules: &[RouteRule { words: &["Route::", "#[Route", "@Route", "controller:"], owners: &[] }],
    skipped: &["vendor", "node_modules", "var", "storage"],
    copied_by_builds: false,
    generated: &[],
    constants: &[],
};

/// ASP.NET Core routes: C# sources that name a controller (conventionally routed ones carry no
/// route attribute), a route attribute or a Minimal API `Map…` call, Razor Pages that declare
/// `@page`, and the project files (a project's conventional routes apply to its own
/// controllers). Not the build output (`bin`, `obj`).
pub(crate) const ASPNET: RouteFiles = RouteFiles {
    extensions: &["cs", "cshtml", "csproj"],
    rules: &[RouteRule {
        words: &[
            "Controller",
            "Route",
            "HttpGet",
            "HttpPost",
            "HttpPut",
            "HttpDelete",
            "HttpPatch",
            "HttpHead",
            "HttpOptions",
            "AcceptVerbs",
            "MapGet",
            "MapPost",
            "MapPut",
            "MapDelete",
            "MapPatch",
            "MapMethods",
            "MapGroup",
            "@page",
            "<Project",
        ],
        owners: &[],
    }],
    skipped: &["node_modules"],
    copied_by_builds: true,
    generated: &[],
    constants: &[],
};

/// Node.js routes (Express, Fastify, NestJS, Koa, Hono): JS/TS sources that import or require
/// one of those frameworks (quoted package specifiers so words like `expression` or `honor` do
/// not match), outside installed packages and build outputs (`node_modules`, `dist`, `build`).
pub(crate) const NODE: RouteFiles = RouteFiles {
    extensions: &["js", "ts", "mjs", "cjs", "mts", "cts", "jsx", "tsx"],
    rules: &[RouteRule {
        words: &[
            "'express'",
            "\"express\"",
            "'express-promise-router'",
            "\"express-promise-router\"",
            "'fastify'",
            "\"fastify\"",
            "'fastify/",
            "\"fastify/",
            "'fastify-plugin'",
            "\"fastify-plugin\"",
            "'@nestjs/",
            "\"@nestjs/",
            "'@koa/router'",
            "\"@koa/router\"",
            "'koa-router'",
            "\"koa-router\"",
            "'koa'",
            "\"koa\"",
            "'hono'",
            "\"hono\"",
            "'hono/",
            "\"hono/",
        ],
        owners: &[],
    }],
    skipped: &["node_modules"],
    copied_by_builds: true,
    generated: &[],
    constants: &[],
};

/// Go routes (`net/http`, Gin, Chi, Gorilla mux): sources that import a router or register a
/// route, the constants their paths are made of, and `go.mod`, which says what an import path
/// names. A file with a server's routes often imports no router: it is a field another file
/// declares. Not the installed packages, nor what Go itself leaves out of a build.
const GO: RouteFiles = RouteFiles {
    extensions: &["go", "mod"],
    rules: &[RouteRule {
        words: &[
            "\"github.com/gin-gonic/gin\"",
            "\"github.com/go-chi/chi",
            "\"github.com/gorilla/mux\"",
            "ServeMux",
            "HandleFunc(",
            ".Handle(",
            "StripPrefix(",
            ".GET(",
            ".POST(",
            ".PUT(",
            ".PATCH(",
            ".DELETE(",
            ".Get(\"/",
            ".Post(\"/",
            ".Put(\"/",
            ".Patch(\"/",
            ".Delete(\"/",
            ".Group(",
            ".PathPrefix(",
            ".Subrouter(",
            ".Route(",
            ".Mount(",
            // A constant with a path, and the module of a `go.mod`.
            "= \"/",
            "\ngo 1.",
        ],
        owners: &[],
    }],
    skipped: &["vendor", "node_modules", "testdata"],
    copied_by_builds: false,
    generated: &[],
    constants: &[],
};

/// Ktor's routes and client calls (Kotlin): a function with a part of the routes names a type of Ktor, only the
/// constants may be in files that don't.
pub const KTOR: RouteFiles = RouteFiles {
    extensions: &["kt"],
    rules: &[RouteRule { words: &["io.ktor."], owners: &[] }],
    skipped: PACKAGES,
    copied_by_builds: false,
    generated: &[],
    constants: &["const val ", "= \"/", "= \"$"],
};

/// Kotlin that names something in its strings: the files of [`KTOR`], those that read a configuration and WireMock's
/// stubs, with the constants.
const KOTLIN_STRINGS: RouteFiles =
    RouteFiles { rules: &[RouteRule { words: &["io.ktor.", "com.typesafe.config", "wiremock"], owners: &[] }], ..KTOR };
/// Java and Kotlin with the calls of Spring's clients or WireMock's stubs, and the constants of their URLs.
const JVM_STRINGS: RouteFiles = RouteFiles {
    extensions: &["java", "kt"],
    rules: &[RouteRule { words: &["FeignClient", "RestTemplate", "WebClient", "RestClient", "wiremock"], owners: &[] }],
    skipped: PACKAGES,
    copied_by_builds: false,
    generated: &[],
    constants: &["static final String ", "const val "],
};
/// The configurations of applications.
const CONFIGS: RouteFiles = RouteFiles {
    extensions: &["conf"],
    rules: &[RouteRule { words: &[""], owners: &[] }],
    skipped: &["node_modules"],
    copied_by_builds: true,
    generated: &[],
    constants: &[],
};
/// Those of Ktor in YAML: other frameworks have an `application.yaml` too.
const YAML_CONFIGS: RouteFiles =
    RouteFiles { extensions: &["yaml"], rules: &[RouteRule { words: &["ktor:"], owners: &[] }], ..CONFIGS };

/// Axum routes: Rust sources that name a router or what one is made of (constants with a path, `pub use` of a
/// function that makes one), and the manifests, which say what a crate is called and which Axum it uses. Not the
/// tests, whose routers serve nobody.
pub const RUST: RouteFiles = RouteFiles {
    extensions: &["rs", "toml"],
    rules: &[RouteRule {
        words: &["axum", "Router", "::router", "::routes", "utoipa", "&str = \"/", "[package]", "[workspace"],
        owners: &[],
    }],
    skipped: &["tests", "benches", "node_modules"],
    copied_by_builds: true,
    generated: &[],
    constants: &[],
};

impl RouteFiles {
    fn declares_routes(&self, path: &Path) -> bool {
        path.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| self.extensions.iter().any(|ext| e.eq_ignore_ascii_case(ext)))
            && !path.components().any(|c| self.skipped.iter().any(|folder| c.as_os_str() == *folder))
            // Go tests register routes of their own.
            && !path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with("_test.go"))
    }
}

const BUILD_FILES: &[&str] = &["pom.xml", "build.gradle", "build.gradle.kts"];

/// What the scan has gathered of one kind: the route sources and their size, within the budgets.
struct Found {
    kind: RouteFiles,
    files: Mutex<Vec<RouteSource>>,
    bytes: AtomicUsize,
    truncated: AtomicBool,
    constants: Mutex<Vec<PathBuf>>,
}

impl Found {
    fn new(kind: &RouteFiles) -> Self {
        Found {
            kind: *kind,
            files: Mutex::default(),
            bytes: AtomicUsize::new(0),
            truncated: AtomicBool::new(false),
            constants: Mutex::default(),
        }
    }

    fn is_full(&self) -> bool {
        let full = self.bytes.load(Ordering::Relaxed) >= MAX_BYTES;
        if full {
            self.truncated.store(true, Ordering::Relaxed);
        }
        full
    }

    /// Keeps a file when its text names a route.
    fn consider(&self, path: &Path, text: &str) {
        // Only a file that names a mapping annotation (or imports the framework) is worth parsing.
        if self.kind.rules.iter().any(|rule| rule.matches(text)) {
            self.keep(path, text.to_owned());
        } else if self.kind.constants.iter().any(|w| text.contains(w))
            && let Ok(mut constants) = self.constants.lock()
        {
            constants.push(path.to_path_buf());
        }
    }

    fn keep(&self, path: &Path, text: String) {
        let Ok(mut files) = self.files.lock() else { return };
        if files.len() >= MAX_FILES {
            self.truncated.store(true, Ordering::Relaxed);
            return;
        }
        self.bytes.fetch_add(text.len(), Ordering::Relaxed);
        files.push(RouteSource { path: path.to_path_buf().into(), text });
    }

    /// Reads the files put aside for their constants, now that it is known whether anything can use them.
    fn read_constants(&self) {
        let paths = self.constants.lock().map(|mut c| std::mem::take(&mut *c)).unwrap_or_default();
        if self.files.lock().is_ok_and(|files| files.is_empty()) {
            return;
        }
        paths.par_iter().filter(|_| !self.is_full()).for_each(|path| {
            if let Some(text) = read_source(path) {
                self.keep(path, text);
            }
        });
    }
}

fn read_source(path: &Path) -> Option<String> {
    if std::fs::metadata(path).map_or(true, |m| m.len() > MAX_FILE_BYTES) {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

/// Offers a file of the scanned folder `root` to each kind; it is read once.
fn consider(found: &[Found], root: &Path, path: &Path) {
    let relative = path.strip_prefix(root).unwrap_or(path);
    let built = LazyCell::new(|| ide_core::folders::in_output_dir(root, path));
    let mut text = None;
    let takes = |kind: &RouteFiles| kind.declares_routes(relative) && !(kind.copied_by_builds && *built);
    for found in found.iter().filter(|f| takes(&f.kind) && !f.is_full()) {
        let Some(text) = text.get_or_insert_with(|| read_source(path)) else { return };
        found.consider(path, text);
    }
}

#[cfg(test)]
fn sources_in(root: &Path, excludes: &[String], kind: RouteFiles) -> Vec<RouteSource> {
    sources_of(root, excludes, &[kind]).remove(0)
}

/// Files under `root` whose text names a route, for each of `kinds`: `ignore` rules and `excludes`
/// decide what counts. A build's generated sources
/// (`kind.generated`, next to a build file the walk met) are read although the VCS ignores them.
fn sources_of(root: &Path, excludes: &[String], kinds: &[RouteFiles]) -> Vec<Vec<RouteSource>> {
    let found: Vec<Found> = kinds.iter().map(Found::new).collect();
    let builds: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
    ide_vfs::walk_files(root, excludes, |path| {
        if path.file_name().and_then(|n| n.to_str()).is_some_and(|n| BUILD_FILES.contains(&n))
            && let (Some(dir), Ok(mut builds)) = (path.parent(), builds.lock())
        {
            builds.push(dir.to_path_buf());
        }
        consider(&found, root, path);
    });
    let mut builds = builds.into_inner().unwrap_or_default();
    builds.sort();
    builds.dedup();
    let gathered = found.into_iter().map(|found| {
        for (dir, generated) in builds.iter().flat_map(|dir| found.kind.generated.iter().map(move |g| (dir, g))) {
            walk_generated(root, &dir.join(generated), &found, 0);
        }
        found.read_constants();
        let mut files = found.files.into_inner().unwrap_or_default();
        if found.truncated.into_inner() {
            tracing::warn!(
                "routes: more than {MAX_FILES} files or {MAX_BYTES} bytes of route sources under {root:?}; the rest is left out"
            );
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        // A generated folder the VCS doesn't ignore was walked already.
        files.dedup_by(|a, b| a.path == b.path);
        files
    });
    gathered.collect()
}

/// The sources under a generated-source folder. Generators write a shallow tree (`openapi/src/
/// main/java/<package>`), so the depth is bounded instead of following VCS rules.
fn walk_generated(root: &Path, dir: &Path, found: &Found, depth: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else { continue };
        let path = entry.path();
        if file_type.is_dir() && depth < 16 {
            walk_generated(root, &path, found, depth + 1);
        } else if file_type.is_file() {
            consider(std::slice::from_ref(found), root, &path);
        }
    }
}

/// The folders to scan: the project folder itself first, then content roots outside it
/// (`content_roots` lists only the ones outside, so the project folder is never implied —
/// forgetting it scans nothing).
pub fn scan_roots(root: &Path, content_roots: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut roots = vec![root.to_path_buf()];
    roots.extend(content_roots);
    roots
}

/// Ktor's files stay apart: the other JVM parsers would take the constants for theirs.
pub const KINDS: &[RouteFiles] = &[KTOR, SPRING, PYTHON, PHP, ASPNET, NODE, GO, RUST];
/// Java and Kotlin sources that call an endpoint: the clients Find Clients lists.
pub const CLIENTS: RouteFiles = RouteFiles {
    extensions: &["java", "kt"],
    rules: &[RouteRule { words: &["FeignClient", "RestTemplate", "WebClient", "RestClient"], owners: &[] }],
    skipped: PACKAGES,
    copied_by_builds: false,
    generated: &[],
    constants: &[],
};

/// The files of `kinds` under `roots`, each a folder with the search excludes that hold in it: those of Ktor, and all
/// others. Walks the whole tree.
pub fn sources_by_kind(roots: &[(PathBuf, Vec<String>)], kinds: &[RouteFiles]) -> (Vec<RouteSource>, Vec<RouteSource>) {
    let (mut ktor, mut out) = (Vec::new(), Vec::new());
    for (root, excludes) in roots {
        for (kind, files) in kinds.iter().zip(sources_of(root, excludes, kinds)) {
            if kind.constants.is_empty() { &mut out } else { &mut ktor }.extend(files);
        }
    }
    let folders: Vec<PathBuf> = roots.iter().map(|(root, _)| root.clone()).collect();
    let named = python::named_modules(&out, &folders);
    out.extend(named);
    for files in [&mut ktor, &mut out] {
        files.sort_by(|a: &RouteSource, b| a.path.cmp(&b.path));
        files.dedup_by(|a, b| a.path == b.path);
    }
    (ktor, out)
}

/// What navigation from strings in Kotlin and Java reads.
pub struct Code {
    pub kotlin: Vec<RouteSource>,
    /// The files of [`JVM_STRINGS`].
    pub jvm: Vec<RouteSource>,
    /// Folders with an `application.conf` or Ktor's `application.yaml`, not those of tests.
    pub configs: Vec<PathBuf>,
}

/// Whether the strings of a file may name what [`Code`] knows.
pub fn names_places(text: &str) -> bool {
    KOTLIN_STRINGS.rules.iter().chain(JVM_STRINGS.rules).any(|rule| rule.matches(text))
}

/// The [`Code`] under `roots`, each a folder with the search excludes that hold in it.
pub fn read_code(roots: &[(PathBuf, Vec<String>)]) -> Code {
    let mut code = Code { kotlin: Vec::new(), jvm: Vec::new(), configs: Vec::new() };
    for (root, excludes) in roots {
        let mut found = sources_of(root, excludes, &[KOTLIN_STRINGS, JVM_STRINGS, CONFIGS, YAML_CONFIGS]).into_iter();
        code.kotlin.extend(found.next().unwrap_or_default());
        code.jvm.extend(found.next().unwrap_or_default());
        let configs = found.flatten().map(|s| s.path.0);
        code.configs.extend(configs.filter(|p| is_application_config(p)).filter_map(|p| Some(p.parent()?.into())));
    }
    for sources in [&mut code.kotlin, &mut code.jvm] {
        sources.sort_by(|a, b| a.path.cmp(&b.path));
        sources.dedup_by(|a, b| a.path == b.path);
    }
    code.configs.sort();
    code.configs.dedup();
    code
}

fn is_application_config(path: &Path) -> bool {
    let set = path.to_string_lossy().replace('\\', "/");
    path.file_name().is_some_and(|n| n == "application.conf" || n == "application.yaml")
        && !ktor::resource_set(&set).is_some_and(|set| set.to_lowercase().contains("test"))
}

/// The folders whose resources the code in `source` sees: of its own source set, then of the main one.
pub fn resource_dirs(source: &Path) -> Vec<PathBuf> {
    let module = PathBuf::from(module_of(source));
    let text = source.to_string_lossy().replace('\\', "/");
    let own = ktor::source_set(&text).map(|(_, set)| set.to_owned());
    // `jvmTest` runs with the resources of `jvmMain`.
    let main = own.as_deref().and_then(|set| set.strip_suffix("Test")).map(|target| format!("{target}Main"));
    let mut sets: Vec<String> = own.into_iter().chain(main).chain(["main".to_owned()]).collect();
    sets.dedup();
    let mut dirs: Vec<PathBuf> = sets.iter().map(|set| module.join("src").join(set).join("resources")).collect();
    // The flat layout of Amper and older Ktor projects.
    dirs.push(module.join("resources"));
    dirs
}

pub fn file_names(dir: &Path) -> Vec<String> {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    entries.filter_map(|e| e.file_name().into_string().ok()).collect()
}

/// One HTTP endpoint found in a route source.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Endpoint {
    /// `GET`, `POST`, ..., or `ANY` for a mapping without a method.
    pub method: String,
    /// `Spring`, `JAX-RS`, `Express`, …
    pub framework: String,
    /// The whole path, its parameters as `{name}`.
    pub url: String,
    /// The class or module that declares it.
    pub controller: String,
    pub method_name: String,
    pub path: ide_core::IpcPath,
    pub line: u32,
    pub col: u32,
    /// Query parameters, `name` or `name=default`.
    pub query: Vec<String>,
    /// Whether it reads a request body.
    pub body: bool,
}

impl Endpoint {
    /// What answers: `Controller.method`, or the one of them there is.
    pub fn target(&self) -> String {
        let parts = [self.controller.as_str(), self.method_name.as_str()];
        parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(".")
    }
}

/// A caller of an endpoint, as Find Clients lists it.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EndpointClient {
    /// `Class.method`
    pub name: String,
    pub method: String,
    pub url: String,
    pub path: ide_core::IpcPath,
    pub line: u32,
    pub col: u32,
    /// The client names no service, or the endpoint's service has no known name.
    pub possible: bool,
}

#[allow(clippy::too_many_arguments)]
fn found(
    src: &source::Source,
    path: &Path,
    framework: &str,
    method: &str,
    url: String,
    controller: &str,
    method_name: &str,
    at: usize,
) -> Endpoint {
    let (line, col) = src.position(at);
    Endpoint {
        method: method.to_owned(),
        framework: framework.to_owned(),
        url,
        controller: controller.to_owned(),
        method_name: method_name.to_owned(),
        path: path.to_path_buf().into(),
        line,
        col,
        query: Vec::new(),
        body: false,
    }
}

fn join_url(prefix: &str, path: &str) -> String {
    let segments = prefix.split('/').chain(path.split('/')).filter(|s| !s.is_empty());
    format!("/{}", segments.collect::<Vec<_>>().join("/"))
}

/// Whether two paths meet: a `{parameter}` of either stands for any segment.
fn same_route(a: &str, b: &str) -> bool {
    let segments = |s: &'_ str| s.split('/').filter(|s| !s.is_empty()).map(str::to_owned).collect::<Vec<_>>();
    let (a, b) = (segments(a), segments(b));
    let open = |s: &str| s.starts_with('{') && s.ends_with('}');
    a.len() == b.len() && a.iter().zip(&b).all(|(a, b)| a == b || open(a) || open(b))
}

/// The module a source belongs to: the folder above its `src/`, `app/` of a generated tree or build output, else its own.
pub fn module_dir(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let marks = ["/target/generated-sources/", "/build/generated/", "/src/main/", "/src/"];
    let at = marks.iter().find_map(|m| text.find(m)).or_else(|| text.rfind('/'));
    text[..at.unwrap_or(0)].to_owned()
}

/// A query matches a route when each word is in `METHOD url controller.method`.
pub fn route_matches(e: &Endpoint, query: &str) -> bool {
    let hay = format!("{} {} {}", e.method, e.url, e.target()).to_lowercase();
    query.split_whitespace().all(|w| hay.contains(&w.to_lowercase()))
}

/// Whether a change of this file can change the endpoint list.
pub fn is_route_source(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| KINDS.iter().any(|k| k.extensions.iter().any(|x| e.eq_ignore_ascii_case(x))))
        && !path.components().any(|c| c.as_os_str() == "node_modules")
}

/// The names of the Django URL patterns and of the Flask endpoints in `sources`.
pub fn python_names(sources: &[RouteSource]) -> (UrlNames, Vec<FlaskEndpoint>) {
    (python::url_names(sources), python::flask_endpoints(sources))
}

/// Every endpoint of the route sources, those of Ktor apart, by URL.
pub fn endpoints(ktor: &[RouteSource], sources: &[RouteSource]) -> Vec<Endpoint> {
    let mut found = index_endpoints(sources);
    found.extend(ktor::endpoints(ktor));
    by_url(found)
}

fn index_endpoints(sources: &[RouteSource]) -> Vec<Endpoint> {
    let jvm = jvm::Jvm::new(sources);
    let mut found = jvm.spring();
    found.extend(jvm.micronaut_routes());
    found.extend(jvm.jaxrs());
    found.extend(python::endpoints(sources));
    found.extend(php::endpoints(sources));
    found.extend(aspnet::endpoints(sources));
    found.extend(node::endpoints(sources));
    found.extend(go::endpoints(sources));
    found.extend(axum::read(sources).endpoints);
    by_url(found)
}

pub fn by_url(mut found: Vec<Endpoint>) -> Vec<Endpoint> {
    found.sort_by(|a, b| {
        let key = |e: &Endpoint| (e.url.len(), e.url.clone(), e.method.clone(), e.path.clone(), e.line);
        key(a).cmp(&key(b))
    });
    found.dedup();
    found
}

/// Python sources with the calls of a test client or an HTTP client, in the tests mostly.
pub const PYTHON_CLIENTS: RouteFiles = RouteFiles {
    extensions: &["py"],
    rules: &[RouteRule {
        words: &["client", "Client", "requests", "httpx", "session", "websocket_connect"],
        owners: &[],
    }],
    skipped: PACKAGES,
    copied_by_builds: false,
    generated: &[],
    constants: &[],
};

/// The calls in Python that a Python endpoint answers: `client.get("/items/1")`.
pub fn python_clients(sources: &[RouteSource], endpoint: &Endpoint, all: &[Endpoint]) -> Vec<EndpointClient> {
    let found = sources.par_iter().flat_map_iter(|s| {
        let stem = s.path.0.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let client = move |c: python_calls::Caller| EndpointClient {
            name: if c.name.is_empty() { stem.clone() } else { c.name },
            method: c.method,
            url: c.url,
            path: s.path.clone(),
            line: c.line,
            col: c.col,
            possible: c.guessed,
        };
        python_calls::callers(&s.text, endpoint, all).into_iter().map(client)
    });
    let mut out: Vec<EndpointClient> = found.collect();
    out.sort_by_key(|c| c.possible);
    out
}

/// The Feign, `RestTemplate`, `WebClient`, `RestClient` and Ktor client calls of a Java or Kotlin endpoint. Those that
/// name another service than the endpoint's (`spring.application.name`) are left out.
pub fn jvm_clients(
    ktor: &[RouteSource],
    sources: &[RouteSource],
    endpoint: &Endpoint,
    all: &[Endpoint],
) -> Vec<EndpointClient> {
    let service = request::service_name(&endpoint.path.0);
    let mut out: Vec<EndpointClient> = jvm::Jvm::new(sources)
        .callers(&endpoint.method, &endpoint.url)
        .into_iter()
        .filter(|c| service.is_none() || c.service.is_none() || c.service == service)
        .map(|c| EndpointClient {
            possible: service.is_none() || c.service.is_none(),
            name: c.name,
            method: c.method,
            url: c.url,
            path: c.path.into(),
            line: c.line,
            col: c.col,
        })
        .collect();
    out.extend(ktor::callers(ktor, endpoint, all));
    out.sort_by_key(|c| c.possible);
    out
}

/// The endpoint as a block of an `.http` file at `file`: the development server's address, or the environment's
/// `host` / `baseUrl` variable when `env` (or `$shared`) sets one. `roots` are the folders of [`scan_roots`].
pub fn request_block(endpoint: &Endpoint, root: &Path, roots: &[PathBuf], file: &Path, env: Option<&str>) -> String {
    let address = request::address(endpoint, root);
    // Unreadable environment files: the literal address still works.
    let known = ide_http::env::Environments::load(Some(file), Some(root)).unwrap_or_default();
    let python = endpoint.body && endpoint.framework == "FastAPI";
    let sample = python.then(|| python_body::sample(endpoint, roots)).flatten();
    request::block(endpoint, &address, &known, env, sample.as_deref())
}

/// The full URL of an endpoint on its development server.
pub fn full_url(endpoint: &Endpoint, root: &Path) -> String {
    format!("{}{}", request::address(endpoint, root), endpoint.url)
}

/// The routes of `all` that answer the call whose path the byte `at` of a Python file is in.
pub fn python_call(text: &str, at: usize, all: &[Endpoint]) -> Option<RouteCall> {
    let call = python_call_at(text, at)?;
    let endpoints = python_calls::answering(&call, all);
    let (from, to) = (call.bytes.start as u32, call.bytes.end as u32);
    (!endpoints.is_empty()).then_some(RouteCall { from, to, endpoints })
}

/// Whether the endpoint is of one of Python's frameworks.
pub fn is_python(endpoint: &Endpoint) -> bool {
    matches!(endpoint.framework.as_str(), "FastAPI" | "Starlette" | "Flask" | "Django")
}

/// Where the routes are that a call of an HTTP client in Python asks.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteCall {
    /// The path of the call, without its quotes: bytes of the asked text.
    pub from: u32,
    pub to: u32,
    pub endpoints: Vec<Endpoint>,
}

fn python_call_at(text: &str, at: usize) -> Option<python_calls::Call> {
    text.is_char_boundary(at).then(|| python_calls::call_at(text, at)).flatten()
}

/// Whether the byte `at` of a Python file is in the path of a call that may ask a route of the project.
pub fn is_python_call(text: &str, at: usize) -> bool {
    python_call_at(text, at).is_some()
}

/// What Axum refuses about a path when it builds the router.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum RouteMistake {
    /// The path doesn't start with `/`.
    NoSlash,
    /// `/:id` and `/*rest`: Axum 0.8 writes them `/{id}` and `/{*rest}`.
    OldCapture,
    /// `nest` at `/`.
    NestAtRoot,
    /// Another route has the path: `GET /users`, and where it is registered.
    Overlap { route: String, path: ide_core::IpcPath, line: u32 },
    /// The path has `path` parameters, and the `Path<…>` of the handler takes `handler`: every request fails.
    Captures { path: u32, handler: u32 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteProblem {
    /// The path as it is written, with its quotes.
    pub range: ide_core::Range,
    pub mistake: RouteMistake,
    /// The path that is meant.
    pub fix: Option<String>,
}

pub fn related_in(
    sources: &[RouteSource],
    path: ide_core::IpcPath,
    text: String,
    pos: ide_core::Pos,
) -> Vec<ide_core::Location> {
    let others = sources.iter().filter(|s| s.path != path).cloned();
    let sources: Vec<RouteSource> = others.chain([RouteSource { path: path.clone(), text }]).collect();
    let place = |file: &Path, range: &std::ops::Range<usize>| {
        let source = sources.iter().find(|s| s.path.0 == file)?;
        let source = source::Source::new(&source.text, source::Lang::Jvm);
        let at = |byte| {
            let (line, col) = source.position(byte);
            ide_core::Pos::new(line, col)
        };
        Some(ide_core::Range::new(at(range.start), at(range.end)))
    };
    let here = |file: &Path, range: &std::ops::Range<usize>| {
        file == path.0 && place(file, range).is_some_and(|r| r.start <= pos && pos <= r.end)
    };
    let links = axum::read(&sources).links;
    let mut found: Vec<_> = links.iter().filter(|l| here(&l.route.0, &l.route.1)).map(|l| l.handler.clone()).collect();
    if found.is_empty() {
        found = links.iter().filter(|l| here(&l.handler.0, &l.header)).map(|l| l.route.clone()).collect();
    }
    found.sort_by_key(|(file, range)| (file.clone(), range.start));
    found.dedup();
    let location = |(file, range): (PathBuf, std::ops::Range<usize>)| {
        Some(ide_core::Location { range: place(&file, &range)?, path: file.into(), uri: None })
    };
    found.into_iter().filter_map(location).collect()
}

pub fn problems_in(sources: &[RouteSource], path: ide_core::IpcPath, text: String) -> Vec<RouteProblem> {
    let others = sources.iter().filter(|s| s.path != path).cloned();
    let edited = RouteSource { path: path.clone(), text };
    let sources: Vec<RouteSource> = others.chain([edited.clone()]).collect();
    let source = source::Source::new(&edited.text, source::Lang::Jvm);
    let at = |byte| {
        let (line, col) = source.position(byte);
        ide_core::Pos::new(line, col)
    };
    let found = axum::read(&sources).problems.into_iter().filter(|p| p.path == path.0);
    found
        .map(|p| RouteProblem {
            range: ide_core::Range::new(at(p.range.start), at(p.range.end)),
            mistake: match p.mistake {
                axum::Mistake::NoSlash => RouteMistake::NoSlash,
                axum::Mistake::OldCapture => RouteMistake::OldCapture,
                axum::Mistake::NestAtRoot => RouteMistake::NestAtRoot,
                axum::Mistake::Captures { path, handler } => {
                    RouteMistake::Captures { path: path as u32, handler: handler as u32 }
                }
                axum::Mistake::Overlap { route, file, line } => {
                    RouteMistake::Overlap { route, path: file.into(), line }
                }
            },
            fix: p.fix,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The endpoints of one file in the order of its lines; the index itself lists them by URL.
    fn endpoints_in(path: &Path, text: &str) -> Vec<Endpoint> {
        let mut found = index_endpoints(&[RouteSource { path: path.to_path_buf().into(), text: text.to_owned() }]);
        found.sort_by_key(|e| e.line);
        found
    }

    #[test]
    fn spring_and_flask_routes_are_read_from_their_annotations() {
        let java = "@RestController\n@RequestMapping(\"/api\")\nclass Menu {\n    @GetMapping(\"/menu/{id}\")\n    String one() {}\n    @PostMapping(\"items\")\n    void add() {}\n}\n";
        let found = endpoints_in(Path::new("Menu.java"), java);
        let got: Vec<_> = found.iter().map(|e| (e.method.as_str(), e.url.as_str(), e.method_name.as_str())).collect();
        assert_eq!(got, [("GET", "/api/menu/{id}", "one"), ("POST", "/api/items", "add")]);
        let py = "@app.route(\"/home\", methods=[\"GET\", \"POST\"])\ndef home():\n    pass\n@router.delete(\"/x\")\ndef gone():\n    pass\n";
        let found = endpoints_in(Path::new("app.py"), py);
        let got: Vec<_> = found.iter().map(|e| (e.method.as_str(), e.url.as_str())).collect();
        assert_eq!(got, [("GET", "/home"), ("POST", "/home"), ("DELETE", "/x")]);
    }

    #[test]
    fn the_project_folder_is_scanned_even_without_other_content_roots() {
        let root = Path::new("/p/demo");
        assert_eq!(scan_roots(root, Vec::new()), [PathBuf::from("/p/demo")]);
        assert_eq!(
            scan_roots(root, vec![PathBuf::from("/p/elsewhere")]),
            [PathBuf::from("/p/demo"), PathBuf::from("/p/elsewhere")]
        );
    }

    #[test]
    fn only_java_and_kotlin_sources_are_read() {
        for (name, expected) in
            [("A.java", true), ("B.kt", true), ("C.kts", true), ("D.txt", false), ("pom.xml", false), ("noext", false)]
        {
            assert_eq!(SPRING.declares_routes(Path::new(name)), expected, "{name}");
        }
    }

    #[test]
    fn python_route_sources_are_read_outside_installed_packages() {
        let tmp = tempfile::tempdir().unwrap();
        let write = |rel: &str, text: &str| {
            let path = tmp.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("app.py", "from flask import Flask\n");
        write("api/routers/items.py", "from fastapi import APIRouter\n");
        write("shop/models.py", "from django.db import models\n");
        write("shop/settings.py", "ROOT_URLCONF = \"shop.urls\"\n");
        write("shop/urls.py", "from django.urls import path\nurlpatterns = []\n");
        write("shop/views.py", "from .base import BaseViewSet\nclass ItemViewSet(BaseViewSet): ...\n");
        write("util.py", "import os\n");
        write("venv/lib/python3.12/site-packages/flask/app.py", "import flask\n");
        let files = sources_in(tmp.path(), &[], PYTHON);
        let names: Vec<_> = files
            .iter()
            .map(|f| f.path.0.strip_prefix(tmp.path()).unwrap().to_string_lossy().replace('\\', "/"))
            .collect();
        assert_eq!(names, ["api/routers/items.py", "app.py", "shop/settings.py", "shop/urls.py", "shop/views.py"]);
    }

    #[test]
    fn micronaut_sources_are_read_with_the_types_controllers_inherit_from() {
        let tmp = tempfile::tempdir().unwrap();
        let write = |name: &str, text: &str| std::fs::write(tmp.path().join(name), text).unwrap();
        write("Users.java", "import io.micronaut.http.annotation.*;\n@Controller(\"/users\") class Users {}");
        write("UsersApi.java", "import io.micronaut.http.annotation.Get;\ninterface UsersApi { @Get void all(); }");
        write("Users.kt", "import io.micronaut.http.annotation.Controller\n@Controller class KtUsers");
        write("Replies.java", "import io.micronaut.http.HttpResponse;\nclass Replies {}");
        let files = sources_in(tmp.path(), &[], SPRING);
        let names: Vec<_> =
            files.iter().map(|f| f.path.0.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["Users.java", "Users.kt", "UsersApi.java"]);
    }

    #[test]
    fn files_that_name_no_mapping_are_left_out() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("src")).unwrap();
        std::fs::write(
            tmp.path().join("src/Ctl.java"),
            "@RestController class Ctl { @GetMapping(\"/a\") void a() {} }",
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("src/Client.java"),
            "@FeignClient(\"b\") interface Client { @PostMapping(\"/b\") void b(); }",
        )
        .unwrap();
        std::fs::write(tmp.path().join("src/Plain.java"), "class Plain { void a() {} }").unwrap();
        std::fs::write(tmp.path().join("src/Notes.txt"), "@RestController @GetMapping(\"/a\")").unwrap();
        // MapStruct mappers and other `…Mapping` names declare no route.
        std::fs::write(
            tmp.path().join("src/UserMapper.java"),
            "@Mapper interface UserMapper { @Mapping(target = \"id\") Dto to(User u); }",
        )
        .unwrap();
        std::fs::write(tmp.path().join("src/Dto.java"), "class Dto { RequestMapping meta; }").unwrap();
        let files = sources_in(tmp.path(), &[], SPRING);
        let names: Vec<_> = files.iter().map(|f| f.path.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["Client.java", "Ctl.java"]);
        assert!(files[1].text.contains("@GetMapping"));
    }

    #[test]
    fn go_sources_that_register_or_import_a_router_are_read_outside_vendor_and_tests() {
        let tmp = tempfile::tempdir().unwrap();
        let write = |rel: &str, text: &str| {
            let path = tmp.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("go.mod", "module example.com/shop\n\ngo 1.25\n");
        write("server/paths.go", "const usersPath = \"/users\"\n");
        write("main.go", "import \"github.com/go-chi/chi/v5\"\n");
        write("server/routes.go", "func (s *server) routes() { s.router.Get(\"/users\", s.users()) }\n");
        write("server/mux.go", "func (s *server) mux() { http.HandleFunc(\"GET /ping\", ping) }\n");
        write("server/headers.go", "func id(r *http.Request) string { return r.Header.Get(\"X-Id\") }\n");
        write("server/routes_test.go", "func TestRoutes(t *testing.T) { http.HandleFunc(\"/fake\", fake) }\n");
        write("server/testdata/src/a.go", "func f() { http.HandleFunc(\"/fixture\", f) }\n");
        write("vendor/github.com/go-chi/chi/v5/mux.go", "import \"github.com/go-chi/chi/v5\"\n");
        let files = sources_in(tmp.path(), &[], GO);
        let found: Vec<String> = files
            .iter()
            .map(|f| Path::new(&*f.path).strip_prefix(tmp.path()).unwrap().to_string_lossy().replace('\\', "/"))
            .collect();
        assert_eq!(found, ["go.mod", "main.go", "server/mux.go", "server/paths.go", "server/routes.go"]);
    }

    #[test]
    fn routes_in_source_folders_named_like_output_are_found() {
        let tmp = tempfile::tempdir().unwrap();
        let write = |path: &str, text: &str| {
            let path = tmp.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("package.json", "{}");
        write("src/build/routes.js", "import express from 'express';");
        write("dist/routes.js", "import express from 'express';");
        write("Cargo.toml", "[package]");
        write("src/target/mod.rs", "use axum::Router;");
        write("target/debug/build/gen.rs", "use axum::Router;");
        let found = |kind| {
            let files = sources_in(tmp.path(), &[], kind);
            let relative = |f: &RouteSource| f.path.strip_prefix(tmp.path()).unwrap().to_path_buf();
            files.iter().map(relative).collect::<Vec<_>>()
        };
        assert_eq!(found(NODE), [Path::new("src/build/routes.js")]);
        assert_eq!(found(RUST), [Path::new("Cargo.toml"), Path::new("src/target/mod.rs")]);
    }

    #[test]
    fn excluded_folders_are_skipped() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("module/src")).unwrap();
        std::fs::create_dir_all(tmp.path().join("build")).unwrap();
        std::fs::write(tmp.path().join("module/src/A.java"), "@Controller @RequestMapping(\"/a\")").unwrap();
        std::fs::write(tmp.path().join("build/B.java"), "@Controller @RequestMapping(\"/b\")").unwrap();
        let files = sources_in(tmp.path(), &["build/**".to_owned()], SPRING);
        assert_eq!(files.len(), 1, "{:?}", files.iter().map(|f| &f.path).collect::<Vec<_>>());
        assert!(files[0].path.ends_with("module/src/A.java"), "{:?}", files[0].path);
    }

    #[test]
    fn a_comment_that_says_class_does_not_start_a_controller() {
        let java = "@RestController\nclass Menu {\n    /**\n     * A class of its own.\n     */\n    @GetMapping(\"/a\")\n    void a() {}\n}\n";
        let found = endpoints_in(Path::new("Menu.java"), java);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].controller, "Menu");
    }

    #[test]
    fn the_text_being_edited_is_checked_against_the_saved_routes() {
        let source = |path: &str, text: &str| RouteSource { path: PathBuf::from(path).into(), text: text.to_owned() };
        let main = "use axum::{Router, routing::get};\nfn app() -> Router { users::router().route(\"/😀\", get(a)).route(\"/me\", get(b)) }\n";
        let users =
            "use axum::{Router, routing::get};\npub fn router() -> Router { Router::new().route(\"/me\", get(me)) }\n";
        let saved = [source("/p/src/main.rs", "fn main() {}"), source("/p/src/users.rs", users)];
        let found = problems_in(&saved, PathBuf::from("/p/src/main.rs").into(), main.to_owned());
        let mistake =
            RouteMistake::Overlap { route: "GET /me".into(), path: PathBuf::from("/p/src/users.rs").into(), line: 1 };
        let range = ide_core::Range::new(ide_core::Pos::new(1, 64), ide_core::Pos::new(1, 69));
        assert_eq!(found, [RouteProblem { range, mistake, fix: None }]);
        assert_eq!(problems_in(&saved, PathBuf::from("/p/src/users.rs").into(), users.to_owned()), []);
    }
}
