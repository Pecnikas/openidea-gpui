//! The HTTP endpoints a project declares, which Search Everywhere, the Endpoints tool window and the editor's
//! endpoint icons show. `ide-routes` reads them from the sources; here is what needs the project: which folders are
//! scanned, the lists kept per project until a source changes, and the commands.

use crate::{Host, Project};
use ide_command::command;
use ide_core::IdeResult;
use ide_routes::{CLIENTS, KINDS, KTOR, PYTHON, PYTHON_CLIENTS, RUST, RouteFiles, SPRING};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

pub(crate) use ide_routes::{
    Code, FlaskEndpoint, UrlNames, config, file_names, module_of, names_places, plugins, reach, resource_dirs,
};
pub use ide_routes::{
    Endpoint, EndpointClient, RouteCall, RouteMistake, RouteProblem, RouteSource, is_python, is_python_call,
    is_route_source, module_dir,
};

/// The folders to scan, each with the search excludes that hold in it.
fn scanned(project: &Project) -> Vec<(PathBuf, Vec<String>)> {
    let roots = ide_routes::scan_roots(&project.root, project.content_roots());
    roots
        .into_iter()
        .map(|root| {
            let excludes = project.search_excludes_in(&root);
            (root, excludes)
        })
        .collect()
}

/// The project's files of `kinds`, those of Ktor and all others. Walks the whole tree, so it runs on the blocking pool.
async fn kinds_of_sources(
    host: &Host,
    window: &str,
    kinds: &'static [RouteFiles],
) -> IdeResult<(Vec<RouteSource>, Vec<RouteSource>)> {
    let project = host.project(window)?;
    host.blocking(move || {
        let (ktor, out) = ide_routes::sources_by_kind(&scanned(&project), kinds);
        tracing::debug!("routes: {} route sources under {:?}", ktor.len() + out.len(), project.root);
        Ok((ktor, out))
    })
    .await
}

type CodeCache = Mutex<std::collections::HashMap<PathBuf, Arc<Code>>>;

fn code_cache() -> &'static CodeCache {
    static CODE: std::sync::OnceLock<CodeCache> = std::sync::OnceLock::new();
    CODE.get_or_init(Default::default)
}

/// The project's code as it is saved, read once until a source changes.
pub(crate) async fn code(host: &Host, window: &str) -> IdeResult<Arc<Code>> {
    let project = host.project(window)?;
    let root = project.root.clone();
    if let Some(code) = code_cache().lock().ok().and_then(|c| c.get(&root).cloned()) {
        return Ok(code);
    }
    let epoch = EPOCH.load(Ordering::SeqCst);
    let code = host.blocking(move || Ok(Arc::new(ide_routes::read_code(&scanned(&project))))).await?;
    if EPOCH.load(Ordering::SeqCst) == epoch
        && let Ok(mut cache) = code_cache().lock()
    {
        cache.insert(root, code.clone());
    }
    Ok(code)
}

async fn route_sources(host: &Host, window: &str, kinds: &'static [RouteFiles]) -> IdeResult<Vec<RouteSource>> {
    Ok(kinds_of_sources(host, window, kinds).await?.1)
}

type EndpointCache = Mutex<std::collections::HashMap<PathBuf, Arc<Vec<Endpoint>>>>;
static ENDPOINTS: std::sync::OnceLock<EndpointCache> = std::sync::OnceLock::new();
/// Bumped on every invalidation, so a scan that raced with a file change is not stored.
static EPOCH: AtomicUsize = AtomicUsize::new(0);

fn endpoint_cache() -> &'static EndpointCache {
    ENDPOINTS.get_or_init(Default::default)
}

type SourceCache = Mutex<std::collections::HashMap<PathBuf, Arc<Vec<RouteSource>>>>;

/// The Rust route sources of a project as they are saved: checking one that is being edited needs the others.
fn rust_cache() -> &'static SourceCache {
    static SOURCES: std::sync::OnceLock<SourceCache> = std::sync::OnceLock::new();
    SOURCES.get_or_init(Default::default)
}

/// The project's route sources changed on disk: its endpoint list is read again on the next search.
pub(crate) fn sources_changed<'a>(root: &std::path::Path, changed: impl IntoIterator<Item = &'a PathBuf>) {
    let (mut sources, mut configs) = (false, false);
    for path in changed {
        sources |= is_route_source(path);
        configs |= path.extension().is_some_and(|e| e == "conf");
    }
    if sources || configs {
        EPOCH.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut cache) = code_cache().lock() {
            cache.remove(root);
        }
    }
    if sources {
        if let Ok(mut cache) = rust_cache().lock() {
            cache.remove(root);
        }
        if let Ok(mut cache) = endpoint_cache().lock() {
            cache.remove(root);
        }
    }
}

/// The names of the project's Django URL patterns and of its Flask endpoints.
pub(crate) async fn url_names(host: &Host, window: &str) -> IdeResult<(UrlNames, Vec<FlaskEndpoint>)> {
    let sources = route_sources(host, window, &[PYTHON]).await?;
    host.blocking(move || Ok(ide_routes::python_names(&sources))).await
}

pub(crate) async fn project_endpoints(host: &Host, window: &str) -> IdeResult<Arc<Vec<Endpoint>>> {
    let root = host.project(window)?.root.clone();
    if let Some(found) = endpoint_cache().lock().ok().and_then(|c| c.get(&root).cloned()) {
        return Ok(found);
    }
    let epoch = EPOCH.load(Ordering::SeqCst);
    let (ktor, sources) = kinds_of_sources(host, window, KINDS).await?;
    let found = Arc::new(host.blocking(move || Ok(ide_routes::endpoints(&ktor, &sources))).await?);
    if EPOCH.load(Ordering::SeqCst) == epoch
        && let Ok(mut cache) = endpoint_cache().lock()
    {
        cache.insert(root, found.clone());
    }
    Ok(found)
}

/// Search Everywhere's Endpoints tab: the HTTP endpoints of the project's route sources that match `query`.
/// The list is built once per project and read again after a route source changes.
#[command(trust = trusted)]
pub async fn routes_search(host: &Host, window: &str, query: String, limit: u32) -> IdeResult<Vec<Endpoint>> {
    let all = project_endpoints(host, window).await?;
    Ok(all.iter().filter(|e| ide_routes::route_matches(e, &query)).take(limit as usize).cloned().collect())
}

/// Every endpoint of the project, for the Endpoints tool window.
#[command(trust = trusted)]
pub async fn routes_list(host: &Host, window: &str) -> IdeResult<Vec<Endpoint>> {
    Ok(project_endpoints(host, window).await?.to_vec())
}

/// The calls in Python that a Python endpoint answers: `client.get("/items/1")`.
async fn python_clients(host: &Host, window: &str, endpoint: Endpoint) -> IdeResult<Vec<EndpointClient>> {
    let sources = route_sources(host, window, &[PYTHON_CLIENTS]).await?;
    let all = project_endpoints(host, window).await?;
    host.blocking(move || Ok(ide_routes::python_clients(&sources, &endpoint, &all))).await
}

/// The Feign, `RestTemplate`, `WebClient`, `RestClient` and Ktor client calls of a Java or Kotlin endpoint. Those that
/// name another service than the endpoint's (`spring.application.name`) are left out.
#[command(trust = trusted)]
pub async fn routes_clients(host: &Host, window: &str, endpoint: Endpoint) -> IdeResult<Vec<EndpointClient>> {
    if is_python(&endpoint) {
        return python_clients(host, window, endpoint).await;
    }
    // The route sources hold the constants the clients' paths may be written with.
    let (ktor, sources) = kinds_of_sources(host, window, &[CLIENTS, SPRING, KTOR]).await?;
    let all = project_endpoints(host, window).await?;
    host.blocking(move || Ok(ide_routes::jvm_clients(&ktor, &sources, &endpoint, &all))).await
}

/// The endpoint as a block of an `.http` file at `file`: the development server's address, or the environment's
/// `host` / `baseUrl` variable when `env` (or `$shared`) sets one.
#[command(trust = trusted)]
pub async fn routes_request(
    host: &Host,
    window: &str,
    endpoint: Endpoint,
    file: ide_core::IpcPath,
    env: Option<String>,
) -> IdeResult<String> {
    let project = host.project(window)?;
    host.blocking(move || {
        let roots = ide_routes::scan_roots(&project.root, project.content_roots());
        Ok(ide_routes::request_block(&endpoint, &project.root, &roots, &file.0, env.as_deref()))
    })
    .await
}

/// The routes that answer the call whose path the byte `at` of a Python file is in: `client.get("/items/1")`.
#[command(trust = trusted)]
pub async fn routes_python_call(host: &Host, window: &str, text: String, at: u32) -> IdeResult<Option<RouteCall>> {
    if !is_python_call(&text, at as usize) {
        return Ok(None);
    }
    let all = project_endpoints(host, window).await?;
    Ok(ide_routes::python_call(&text, at as usize, &all))
}

/// The full URL of an endpoint on its development server, for Copy Full URL.
#[command(trust = trusted)]
pub async fn routes_url(host: &Host, window: &str, endpoint: Endpoint) -> IdeResult<String> {
    let root = host.project(window)?.root.clone();
    host.blocking(move || Ok(ide_routes::full_url(&endpoint, &root))).await
}

/// The mistakes in the Axum routes of the file `path`, whose text is `text`: ones that compile and panic when the
/// program starts.
#[command(trust = trusted)]
pub async fn routes_problems(
    host: &Host,
    window: &str,
    path: ide_core::IpcPath,
    text: String,
) -> IdeResult<Vec<RouteProblem>> {
    let sources = rust_sources(host, window).await?;
    host.blocking(move || Ok(ide_routes::problems_in(&sources, path, text))).await
}

/// The other side of an Axum route at `pos` in the file `path`, whose text is `text`: the function that answers the
/// path the caret is in, or the paths the function around the caret answers.
#[command(trust = trusted)]
pub async fn routes_related(
    host: &Host,
    window: &str,
    path: ide_core::IpcPath,
    text: String,
    pos: ide_core::Pos,
) -> IdeResult<Vec<ide_core::Location>> {
    let sources = rust_sources(host, window).await?;
    host.blocking(move || Ok(ide_routes::related_in(&sources, path, text, pos))).await
}

/// The project's Rust files and manifests, read again after a change.
async fn rust_sources(host: &Host, window: &str) -> IdeResult<Arc<Vec<RouteSource>>> {
    let root = host.project(window)?.root.clone();
    let cached = rust_cache().lock().ok().and_then(|c| c.get(&root).cloned());
    Ok(match cached {
        Some(sources) => sources,
        None => {
            let epoch = EPOCH.load(Ordering::SeqCst);
            let sources = Arc::new(route_sources(host, window, &[RUST]).await?);
            if EPOCH.load(Ordering::SeqCst) == epoch
                && let Ok(mut cache) = rust_cache().lock()
            {
                cache.insert(root, sources.clone());
            }
            sources
        }
    })
}

ide_command::domain!(routes: routes_search, routes_list, routes_clients, routes_request, routes_url, routes_problems, routes_related, routes_python_call);

#[cfg(test)]
mod tests {
    use super::*;

    /// The sources of the Ktor fixture, copied to where a test may change them.
    fn ktor_fixture() -> (tempfile::TempDir, PathBuf) {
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

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_edited_constant_changes_the_listed_urls() {
        let (tmp, root) = ktor_fixture();
        let host = crate::Host::new(crate::HostConfig::for_test(tmp.path()));
        host.open_project("main", &root).unwrap();
        let paths = root.join("src/main/kotlin/com/example/orders/Paths.kt");
        let urls = async || -> Vec<String> {
            let found = project_endpoints(&host, "main").await.unwrap();
            found.iter().filter(|e| e.method == "POST").map(|e| e.url.clone()).collect()
        };
        assert_eq!(urls().await, ["/api/v1/orders"]);
        let text = std::fs::read_to_string(&paths).unwrap();
        assert!(!text.contains("io.ktor"));
        std::fs::write(&paths, text.replace("$API/v1", "$API/v2")).unwrap();
        sources_changed(&root, [&paths]);
        assert_eq!(urls().await, ["/api/v2/orders"]);
    }

    #[test]
    fn a_changed_route_source_drops_the_cached_endpoints_of_its_project() {
        let root = PathBuf::from("/p/cache-test");
        endpoint_cache().lock().unwrap().insert(root.clone(), Default::default());
        sources_changed(&root, &[PathBuf::from("/p/cache-test/notes.txt")]);
        assert!(endpoint_cache().lock().unwrap().contains_key(&root));
        sources_changed(&root, &[PathBuf::from("/p/cache-test/A.kt")]);
        assert!(!endpoint_cache().lock().unwrap().contains_key(&root));
    }
}
