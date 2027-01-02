use super::*;

const MANIFEST: &str = "[package]\nname = \"shop\"\n[dependencies]\naxum = \"0.8\"\n";

fn read_files(files: &[(&str, &str)]) -> Axum {
    let source = |(path, text): &(&str, &str)| RouteSource {
        path: PathBuf::from(format!("/p/{path}")).into(),
        text: (*text).to_owned(),
    };
    read(&files.iter().map(source).collect::<Vec<_>>())
}

/// `METHOD url handler`, in the order of the URLs.
fn listed(files: &[(&str, &str)]) -> Vec<String> {
    let mut found: Vec<_> = read_files(files).endpoints;
    found.sort_by_key(|e| (e.url.clone(), e.method.clone()));
    found.iter().map(|e| format!("{} {} {}", e.method, e.url, e.target()).trim_end().to_owned()).collect()
}

/// The mistakes in a `main.rs`: the text they are at, and its replacement.
fn mistakes(manifest: &str, text: &str) -> Vec<(String, Mistake, Option<String>)> {
    let found = read_files(&[("Cargo.toml", manifest), ("src/main.rs", text)]).problems;
    found.into_iter().map(|p| (text[p.range].to_owned(), p.mistake, p.fix)).collect()
}

fn in_router(chain: &str) -> String {
    format!("use axum::{{Router, routing::{{get, post}}}};\nfn app() -> Router {{ Router::new(){chain} }}\n")
}

#[test]
fn methods_and_handlers_of_a_router() {
    let text = "use axum::{Router, routing::{self, get, any, on, MethodFilter}};\n\
        fn app(state: App) -> Router {\n    Router::new()\n        .route(\"/\", get(|| async { \"ok\" }))\n        \
        .route(\"/users\", get(users::list).post(users::add::<Db>).layer(log()))\n        \
        // .route(\"/gone\", get(gone))\n        \
        .route(\"/users/{id}\", routing::delete(remove))\n        .route(\"/ws\", any(socket))\n        \
        .route(\"/both\", on(MethodFilter::GET | MethodFilter::PUT, both))\n        \
        .route(r\"/files/{*path}\", get(file))\n        .layer(trace()).with_state(state)\n}\n";
    assert_eq!(
        listed(&[("src/main.rs", text)]),
        [
            "GET /",
            "GET /both both",
            "PUT /both both",
            "GET /files/{path} file",
            "GET /users users.list",
            "POST /users users.add",
            "DELETE /users/{id} remove",
            "ANY /ws socket",
        ]
    );
}

#[test]
fn a_router_is_followed_through_variables_and_conditions() {
    let text = "use axum::{Router, routing::get};\nasync fn main() {\n    let api = Router::new().route(\"/a\", get(a));\n    \
        let mut app = Router::new().nest(\"/api\", api);\n    app = app.route(\"/b\", get(b));\n    \
        if debug { app = app.route(\"/debug\", get(c)); }\n    let app = app.route(\"/last\", get(d));\n    \
        axum::serve(listener, app.into_make_service()).await;\n}\n";
    assert_eq!(listed(&[("src/main.rs", text)]), ["GET /api/a a", "GET /b b", "GET /debug c", "GET /last d"]);
}

#[test]
fn prefixes_come_from_other_modules_and_crates() {
    let files = [
        ("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n[workspace.dependencies]\naxum = \"0.8\"\n"),
        ("crates/web/Cargo.toml", "[package]\nname = \"shop-web\"\n[dependencies]\naxum.workspace = true\n"),
        ("crates/bills/Cargo.toml", "[package]\nname = \"shop-bills\"\n"),
        (
            "crates/web/src/main.rs",
            "mod users;\nuse axum::Router;\nuse shop_bills as bills;\nconst API: &str = \"/api\";\n\
             fn app() -> Router { Router::new().nest(API, users::router()).nest(&format!(\"{API}/bills\"), bills::router(\"/v2\")) }\n",
        ),
        (
            "crates/web/src/users/mod.rs",
            "mod admin;\nuse axum::{Router, routing::get};\n\
             pub fn router() -> Router { Router::new().route(\"/users\", get(list)).merge(self::admin::router()) }\n",
        ),
        (
            "crates/web/src/users/admin.rs",
            "use axum::{Router, routing::get};\npub fn router() -> Router { Router::new().route(\"/admin\", get(all)) }\n",
        ),
        ("crates/bills/src/lib.rs", "mod http;\npub use http::routes::router;\n"),
        (
            "crates/bills/src/http/routes.rs",
            "use axum::{Router, routing::get};\npub fn router(version: &str) -> Router {\n    \
             Router::new().nest(version, Router::new().route(\"/{id}\", get(one)))\n}\n",
        ),
    ];
    assert_eq!(listed(&files), ["GET /api/admin all", "GET /api/bills/v2/{id} one", "GET /api/users list"]);
}

#[test]
fn routers_travel_through_methods_parameters_and_results() {
    let text = "use axum::{Router, routing::get};\nstruct Server;\nimpl Server {\n    \
        fn app(&self) -> anyhow::Result<Router> { let r = self.api()?; Ok(with_health(r).fallback(gone)) }\n    \
        fn api(&self) -> anyhow::Result<Router> { Ok(Router::new().nest(\"/v1\", Self::v1())) }\n    \
        fn v1() -> Router { Router::new().route(\"/x\", methods()) }\n}\n\
        fn with_health(router: Router) -> Router { router.route(\"/health\", get(ok)) }\n\
        fn methods() -> MethodRouter { get(x).put(y) }\n";
    assert_eq!(listed(&[("src/lib.rs", text)]), ["GET /health ok", "GET /v1/x x", "PUT /v1/x y"]);
}

#[test]
fn utoipa_routers_take_their_paths_from_the_attributes() {
    let text = "use utoipa_axum::{router::OpenApiRouter, routes};\n\
        #[utoipa::path(get, path = \"/pets\", responses((status = 200, body = [Pet])))]\nasync fn list() {}\n\
        #[utoipa::path(\n    post,\n    path = \"/pets\",\n)]\nasync fn add(Json(p): Json<Pet>) {}\n\
        fn app() { let (router, api) = OpenApiRouter::new().routes(routes!(list, self::add)).split_for_parts();\n    \
        let app = router.route(\"/plain\", axum::routing::get(plain)); }\n";
    let found = listed(&[("src/main.rs", text)]);
    assert_eq!(found, ["GET /pets list", "POST /pets add", "GET /plain plain"]);
}

#[test]
fn what_a_request_takes() {
    let text = "use axum::{Router, routing::{get, post}};\n\
        #[derive(Deserialize)]\n#[serde(rename_all = \"camelCase\")]\nstruct Page { page_size: u32, #[serde(rename = \"q\")] text: Option<String> }\n\
        async fn list(State(s): State<App>, Query(p): Query<Page>) {}\n\
        fn app() -> Router { Router::new().route(\"/a\", get(list)).route(\"/b\", post(|Json(b): Json<New>| async {})) }\n";
    let found = read_files(&[("src/main.rs", text)]).endpoints;
    let got: Vec<_> = found.iter().map(|e| (e.url.as_str(), e.query.join(","), e.body, e.line)).collect();
    assert_eq!(got, [("/a", "pageSize,q".to_owned(), false, 5), ("/b", String::new(), true, 5)]);
}

#[test]
fn what_is_no_route_of_the_project() {
    let text = "use axum::{Router, routing::get};\n\
        fn actix(app: App) { app.route(\"/actix\", web::get().to(index)); planner.route(\"/plan\", &stops); }\n\
        fn unknown(p: String) -> Router { Router::new().nest(&p, Router::new().route(\"/lost\", get(a))) }\n\
        #[cfg(test)]\nmod tests { fn fake() -> Router { Router::new().route(\"/fake\", get(a)) } }\n\
        #[tokio::test]\nasync fn one() { Router::new().route(\"/fake2\", get(a)); }\n";
    assert_eq!(listed(&[("src/main.rs", text)]), [""; 0]);
}

#[test]
fn functions_that_make_one_another_come_to_an_end() {
    let text = "use axum::{Router, routing::get};\nfn a() -> Router { b().route(\"/a\", get(x)) }\n\
        fn b() -> Router { a().route(\"/b\", get(x)) }\nfn c() { let mut r = r.route(\"/c\", get(x)); r = r.merge(r); }\n";
    read_files(&[("src/main.rs", text)]);
}

#[test]
fn paths_axum_refuses() {
    let text = in_router(
        ".route(\"users\", get(a)).route(\"/u/:id/*rest\", get(a)).nest(\"/\", Router::new().route(\"/x\", get(a)))",
    );
    let expected = [
        ("\"users\"".to_owned(), Mistake::NoSlash, Some("/users".to_owned())),
        ("\"/u/:id/*rest\"".to_owned(), Mistake::OldCapture, Some("/u/{id}/{*rest}".to_owned())),
        ("\"/\"".to_owned(), Mistake::NestAtRoot, None),
    ];
    assert_eq!(mistakes(MANIFEST, &text), expected);
    let old = in_router(".route(\"/u/:id\", get(a)).nest(\"/\", Router::new().route(\"/x\", get(a)))");
    // Axum 0.7 writes them so, and an unknown version may.
    assert_eq!(mistakes(&MANIFEST.replace("0.8", "0.7"), &old), []);
    assert_eq!(mistakes("", &old), []);
    let checks = in_router(".without_v07_checks().route(\"/:id\", get(a))");
    assert_eq!(mistakes(MANIFEST, &checks), []);
}

#[test]
fn routes_that_cannot_be_there_together() {
    let overlap =
        |route: &str| Mistake::Overlap { route: route.to_owned(), file: PathBuf::from("/p/src/main.rs"), line: 1 };
    for (chain, at, route) in [
        (".route(\"/a\", get(x)).merge(Router::new().route(\"/a\", get(y)))", "\"/a\"", "GET /a"),
        (".route(\"/u/{id}\", get(x)).route(\"/u/{name}\", post(y))", "\"/u/{name}\"", "GET /u/{id}"),
        (".route(\"/v/a\", get(x)).nest(\"/v\", Router::new().route(\"/a\", get(y)))", "\"/a\"", "GET /v/a"),
        (".route(\"/a\", get(x).get(y))", "\"/a\"", "GET /a"),
    ] {
        assert_eq!(mistakes(MANIFEST, &in_router(chain)), [(at.to_owned(), overlap(route), None)], "{chain}");
    }
    for chain in [
        ".route(\"/a\", get(x)).route(\"/a\", post(y))",
        ".route(\"/u/{id}\", get(x)).route(\"/u/me\", get(y)).route(\"/u/{id}/x\", get(y))",
        ".route(\"/a\", get(x)).route(\"/a/\", get(y))",
        ".nest(\"/a\", v()).nest(\"/b\", v())",
    ] {
        let text = in_router(chain) + "fn v() -> Router { Router::new().route(\"/x\", get(x)) }\n";
        assert_eq!(mistakes(MANIFEST, &text), [], "{chain}");
    }
    let either = "use axum::{Router, routing::get};\nfn app() -> Router {\n    \
        if a { Router::new().route(\"/a\", get(x)) } else { Router::new().route(\"/a\", get(y)) }\n}\n\
        fn main() { app().route(\"/b\", get(z)); }\n";
    assert_eq!(mistakes(MANIFEST, either), []);
}

#[test]
fn field_names_in_other_alphabets_are_renamed() {
    assert_eq!(cased("размер_страницы", Some("camelCase")), "размерСтраницы");
    assert_eq!(cased("размер_страницы", Some("PascalCase")), "РазмерСтраницы");
    assert_eq!(cased("page_size", Some("camelCase")), "pageSize");
}

#[test]
fn a_path_with_more_parameters_than_the_handler_takes() {
    let found = |route: &str, parameters: &str| {
        let text = format!("{}async fn h({parameters}) {{}}\n", in_router(route));
        mistakes(MANIFEST, &text).into_iter().map(|(_, mistake, _)| mistake).collect::<Vec<_>>()
    };
    let two = ".route(\"/{a}/{b}\", get(h))";
    assert_eq!(found(two, "Path(a): Path<u32>"), [Mistake::Captures { path: 2, handler: 1 }]);
    assert_eq!(
        found(two, "State(s): State<S>, Path((a,)): Path<(Uuid,)>"),
        [Mistake::Captures { path: 2, handler: 1 }]
    );
    assert_eq!(
        found(".route(\"/{a}/{b}/{*c}\", get(h))", "p: extract::Path<(u8, String)>"),
        [Mistake::Captures { path: 3, handler: 2 }]
    );
    for (route, parameters) in [
        (two, "Path((a, b)): Path<(u32, String)>"),
        (two, "Path(p): Path<Params>"),
        (two, "Path(p): Path<HashMap<String, String>>"),
        (two, "Path(p): Path<Vec<(String, String)>>"),
        (two, ""),
        (two, "a: AxumPath<u32>"),
        // The prefix of a router that is nested elsewhere may have the other one.
        (".route(\"/{b}\", get(h))", "Path((a, b)): Path<(u32, u32)>"),
        (".route(\"/{{a}}/{b}\", get(h))", "Path(b): Path<u32>"),
    ] {
        assert_eq!(found(route, parameters), [], "{route} {parameters}");
    }
    let nested = format!(
        "{}fn all() -> Router {{ Router::new().nest(\"/{{org}}\", app()) }}\nasync fn h(Path(b): Path<u32>) {{}}\n",
        in_router(".route(\"/{b}\", get(h))")
    );
    assert_eq!(mistakes(MANIFEST, &nested).len(), 1, "a nested path has the parameters of its prefix");
}

#[test]
fn a_route_and_its_handler_lead_to_each_other() {
    let main = "use axum::{Router, routing::get};\nmod users;\nfn app() -> Router {\n    Router::new().route(\"/я/{id}\", get(users::show)).route(\"/me\", get(users::show))\n}\n";
    let users = "// é\npub async fn show() {\n}\n";
    let sources = [("Cargo.toml", MANIFEST), ("src/main.rs", main), ("src/users.rs", users)]
        .map(|(path, text)| RouteSource { path: PathBuf::from(format!("/p/{path}")).into(), text: text.to_owned() });
    let related = |file: &str, text: &str, line, col| {
        let path = PathBuf::from(format!("/p/{file}"));
        let found = super::super::related_in(&sources, path.into(), text.to_owned(), ide_core::Pos::new(line, col));
        found
            .iter()
            .map(|l| (l.path.0.to_string_lossy().into_owned(), l.range.start.line, l.range.start.col))
            .collect::<Vec<_>>()
    };
    assert_eq!(related("src/main.rs", main, 3, 27), [("/p/src/users.rs".to_owned(), 1, 13)]);
    let routes = [("/p/src/main.rs".to_owned(), 3, 24), ("/p/src/main.rs".to_owned(), 3, 59)];
    assert_eq!(related("src/users.rs", users, 1, 15), routes);
    assert!(related("src/users.rs", users, 2, 0).is_empty());
    assert!(related("src/main.rs", main, 0, 3).is_empty());
}

/// A prelude that every module brings in and that brings in every module: once, such a crate took a minute.
#[test]
fn modules_that_bring_in_one_another_are_read_at_once() {
    let names: Vec<String> = (0..12).map(|n| format!("m{n}")).collect();
    let all: String = names.iter().map(|n| format!("pub mod {n};\npub use {n}::*;\n")).collect();
    let mut files = vec![("Cargo.toml".to_owned(), MANIFEST.to_owned())];
    files.push(("src/lib.rs".to_owned(), format!("{all}{}", in_router(".merge(gone()).route(\"/a\", get(show))"))));
    files.extend(names.iter().map(|n| (format!("src/{n}.rs"), all.replace("pub use ", "pub use crate::"))));
    files.push(("src/m11.rs".to_owned(), "pub use crate::*;\npub async fn show() {}\n".to_owned()));
    let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (p.as_str(), t.as_str())).collect();
    let started = std::time::Instant::now();
    assert_eq!(listed(&files), ["GET /a show"]);
    assert!(started.elapsed() < std::time::Duration::from_secs(10), "{:?}", started.elapsed());
}

/// Playwright's: no router, whose paths have no scheme.
#[test]
fn the_route_of_a_browser_is_no_route() {
    let text = "async fn t(page: Page) { page.route_service(\"http://app.test/**\", app()).await; }\n";
    assert_eq!(mistakes(MANIFEST, text), []);
}
