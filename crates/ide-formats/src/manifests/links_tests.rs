use crate::{Context, File, Format, check, definition, names, references};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// A path of the project as the tests write it: joined on Windows, it has backslashes.
fn slashes(path: &Path) -> String {
    path.to_str().unwrap().replace('\\', "/")
}

/// The files of a project at `/p`.
struct Project(BTreeMap<&'static str, String>);

impl Project {
    fn new(files: &[(&'static str, &str)]) -> Self {
        Self(files.iter().map(|(name, text)| (*name, (*text).to_owned())).collect())
    }

    fn read(&self, path: &Path) -> Option<String> {
        self.0.get(slashes(path.strip_prefix("/p").ok()?).as_str()).cloned()
    }

    fn with<T>(&self, name: &str, ask: impl FnOnce(File<'_>, &Context<'_>) -> T) -> T {
        let path = Path::new("/p").join(name);
        let language = match path.extension().and_then(|e| e.to_str()) {
            Some("toml") => "toml",
            Some("sum") => "go.sum",
            _ => "json",
        };
        let files = |accepts: &dyn Fn(&Path) -> bool| {
            self.0.keys().map(|name| Path::new("/p").join(name)).filter(|p| accepts(p)).collect::<Vec<PathBuf>>()
        };
        let read = |path: &Path| self.read(path);
        let context = Context { root: Some(Path::new("/p")), read: &read, files: &files, ..Context::NONE };
        ask(File { format: Format::of(language, &path).unwrap(), path: &path, text: &self.0[name] }, &context)
    }

    /// Where the first `at` of the file leads: `file: text`, the text that of the file asked about without the file.
    fn leads(&self, name: &str, at: &str) -> Vec<String> {
        let offset = self.0[name].find(at).unwrap_or_else(|| panic!("{at} in {name}")) + at.len() - 1;
        self.with(name, |file, context| {
            let found = definition(file, offset, context).into_iter();
            found
                .map(|target| match target.file {
                    Some((path, text)) => {
                        format!("{}: {}", slashes(path.strip_prefix("/p").unwrap()), &text[target.span])
                    }
                    None => format!("{}", target.span.start),
                })
                .collect()
        })
    }

    fn problems(&self, name: &str) -> Vec<String> {
        self.with(name, |file, context| check(file, context).into_iter().map(|p| p.message).collect())
    }
}

/// The same with Unix and with Windows line ends.
fn both(files: &[(&'static str, &str)], test: impl Fn(&Project)) {
    test(&Project::new(files));
    let windows: Vec<(&'static str, String)> = files.iter().map(|(n, t)| (*n, t.replace('\n', "\r\n"))).collect();
    test(&Project(windows.into_iter().collect()));
}

#[test]
fn package_json_leads_to_packages_and_files() {
    let files = [
        (
            "web/package.json",
            "{\n  \"description\": \"магазин\",\n  \"main\": \"./dist/index.js\",\n  \"dependencies\": {\n    \"react\": \"^18.0.0\",\n    \"@a/b\": \"1\",\n    \"theme\": \"file:../theme\",\n    \"gone\": \"1\"\n  }\n}\n",
        ),
        ("web/node_modules/react/package.json", "{}"),
        ("node_modules/@a/b/package.json", "{}"),
        ("theme/package.json", "{}"),
        ("web/dist/index.js", ""),
    ];
    both(&files, |p| {
        assert_eq!(p.leads("web/package.json", "react"), ["web/node_modules/react/package.json: "]);
        assert_eq!(p.leads("web/package.json", "^18"), ["web/node_modules/react/package.json: "]);
        assert_eq!(p.leads("web/package.json", "@a/b"), ["node_modules/@a/b/package.json: "], "of a folder above");
        assert_eq!(p.leads("web/package.json", "file:.."), ["theme/package.json: "]);
        assert_eq!(p.leads("web/package.json", "./dist"), ["web/dist/index.js: "]);
        assert!(p.leads("web/package.json", "gone").is_empty());
    });
}

#[test]
fn tsconfig_leads_to_what_it_extends_and_maps() {
    let text = "{\n  // общее\n  \"extends\": \"./base\",\n  \"compilerOptions\": { \"paths\": { \"~a\": [\"./src/a\"] } },\n  \"references\": [{ \"path\": \"../lib\" }]\n}\n";
    let files =
        [("web/tsconfig.json", text), ("web/base.json", "{}"), ("web/src/a.ts", ""), ("lib/tsconfig.json", "{}")];
    both(&files, |p| {
        assert_eq!(p.leads("web/tsconfig.json", "./base"), ["web/base.json: "]);
        assert_eq!(p.leads("web/tsconfig.json", "./src/a"), ["web/src/a.ts: "]);
        assert_eq!(p.leads("web/tsconfig.json", "../lib"), ["lib/tsconfig.json: "]);
    });
}

#[test]
fn cargo_features_dependencies_and_folders() {
    let member = "[package]\nname = \"a\" # й\n\n[features]\ndefault = [\"json\", \"jsom\"]\njson = [\"dep:serde\", \"tokio?/rt\", \"dep:gone\"]\n\n[dependencies]\nserde = { version = \"1\", optional = true }\ntokio = { path = \"../tokio\", optional = true }\nlog.workspace = true\nrand = { workspace = true }\n";
    let files = [
        ("Cargo.toml", "[workspace]\nmembers = [\"a\"]\n\n[workspace.dependencies]\nlog = \"0.4\"\nrand = \"0.8\"\n"),
        ("a/Cargo.toml", member),
        ("tokio/Cargo.toml", ""),
    ];
    both(&files, |p| {
        let text = &p.0["a/Cargo.toml"];
        let at = |what: &str| vec![text.find(what).unwrap().to_string()];
        assert_eq!(p.leads("a/Cargo.toml", "[\"json"), at("json = ["));
        assert_eq!(p.leads("a/Cargo.toml", "dep:serde"), at("serde = {"));
        assert_eq!(p.leads("a/Cargo.toml", "tokio?"), at("tokio = {"));
        assert_eq!(p.leads("a/Cargo.toml", "../tokio"), ["tokio/Cargo.toml: "]);
        assert_eq!(p.leads("a/Cargo.toml", "log"), ["Cargo.toml: log"]);
        assert_eq!(p.leads("a/Cargo.toml", "log.workspace"), ["Cargo.toml: log"]);
        assert_eq!(p.leads("a/Cargo.toml", "rand"), ["Cargo.toml: rand"]);
        assert_eq!(p.leads("Cargo.toml", "[\"a"), ["a/Cargo.toml: "]);
        let wrong =
            ["There is no feature jsom in this file. Did you mean json?", "There is no dependency gone in this file."];
        assert_eq!(p.problems("a/Cargo.toml"), wrong);
        let json = p.with("a/Cargo.toml", |file, _| names(file)).into_iter().find(|n| n.name == "json").unwrap();
        assert_eq!(json.used.len(), 1);
    });
}

#[test]
fn entry_points_lead_to_their_functions() {
    let text = "[project]\nreadme = \"README.md\"\n[project.scripts]\nshop = \"shop.cli:main\"\napp = \"shop:app\"\nbad = \"shop.cli:gone\"\n[dependency-groups]\ndev = [{ include-group = \"test\" }]\ntest = []\n";
    let files = [
        ("pyproject.toml", text),
        ("README.md", ""),
        ("src/shop/cli.py", "# привет\ndef mainly(): ...\n\n\ndef main() -> None: ...\n"),
        ("shop/__init__.py", "app = 1\n"),
    ];
    both(&files, |p| {
        assert_eq!(p.leads("pyproject.toml", "shop.cli"), ["src/shop/cli.py: main"]);
        assert_eq!(p.leads("pyproject.toml", "shop:app"), ["shop/__init__.py: app"]);
        assert_eq!(p.leads("pyproject.toml", "cli:gone"), ["src/shop/cli.py: "]);
        assert_eq!(p.leads("pyproject.toml", "README"), ["README.md: "]);
        assert_eq!(
            p.leads("pyproject.toml", "= \"test"),
            [p.0["pyproject.toml"].find("test = []").unwrap().to_string()]
        );
    });
}

#[test]
fn a_catalog_is_linked_with_the_scripts() {
    let catalog = "[versions]\nktor = \"3\" # версия\n\n[libraries]\nktor-client = { module = \"io.ktor:c\", version.ref = \"ktor\" }\nktor = { module = \"io.ktor:k\", version.ref = \"ktr\" }\n\n[bundles]\nall = [\"ktor.client\", \"gone\"]\n";
    let script = "dependencies {\n    implementation(libs.ktor.client)\n    api(libs.ktor)\n    api(mylibs.ktor)\n    println(libs.versions.ktor.get())\n}\n";
    both(&[("gradle/libs.versions.toml", catalog), ("build.gradle.kts", script)], |p| {
        let name = "gradle/libs.versions.toml";
        let text = &p.0[name];
        assert_eq!(p.leads(name, "ref = \"ktor"), [text.find("ktor").unwrap().to_string()]);
        assert_eq!(p.leads(name, "[\"ktor.client"), [text.find("ktor-client").unwrap().to_string()]);
        let wrong =
            ["There is no version ktr in this file. Did you mean ktor?", "There is no library gone in this file."];
        assert_eq!(p.problems(name), wrong);
        let used = |at: &str| {
            let offset = text.find(at).unwrap();
            let found = p.with(name, |file, context| references(file, offset, context, false)).into_iter();
            let lines = found.map(|t| match t.file {
                Some((_, script)) => script[..t.span.start].matches('\n').count() + 1,
                None => 0,
            });
            lines.collect::<Vec<_>>()
        };
        assert_eq!(used("ktor = \"3"), [0, 5]);
        assert_eq!(used("ktor-client"), [0, 2]);
        assert_eq!(used("ktor = {"), [3]);
        // Go to Declaration on a declaration shows the same.
        let in_bundle = text.find("ktor.client").unwrap().to_string();
        assert_eq!(p.leads(name, "ktor-client"), [in_bundle.as_str(), "build.gradle.kts: libs.ktor.client"]);
    });
}

#[test]
fn go_sum_leads_to_go_mod() {
    let sum = "a.b/c v1.0.0 h1:x=\na.b/c v1.0.0/go.mod h1:y=\na.b/gone v1.0.0/go.mod h1:y=\n";
    both(&[("go.mod", "module m // м\n\nrequire (\n\ta.b/c v1.0.0\n)\n"), ("go.sum", sum)], |p| {
        assert_eq!(p.leads("go.sum", "h1:y"), ["go.mod: a.b/c"]);
        assert!(p.leads("go.sum", "a.b/gone").is_empty());
    });
}
