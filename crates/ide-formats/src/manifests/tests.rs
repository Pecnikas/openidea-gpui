use super::npm::{Call, Calls, scripts};
use super::*;
use crate::{Context, File, Format, check, complete, definition, hover, names};

/// The painted parts of `text` but for plain ones, as `Role text`.
fn parts(manifest: Manifest, text: &str) -> Vec<String> {
    let paints = manifest.paints(text);
    assert!(paints.windows(2).all(|w| w[0].0.end <= w[1].0.start), "{paints:?}");
    let named = paints.into_iter().filter(|(_, role)| *role != Role::Text);
    named.map(|(span, role)| format!("{role:?} {}", &text[span])).collect()
}

/// The parts of a file that may be cut anywhere, each with Windows line ends too.
fn survives(manifest: Manifest, text: &str) {
    let windows = text.replace('\n', "\r\n");
    for text in [text, &windows] {
        for (end, _) in text.char_indices() {
            manifest.paints(&text[..end]);
            manifest.paints(&text[end..]);
        }
    }
    let unix = parts(manifest, text);
    assert_eq!(parts(manifest, &windows), unix, "the same with CRLF");
}

const PACKAGE: &str = r#"{
  "name": "shop", "version": "1.2.3",
  "packageManager": "pnpm@9.1.0+sha512.abc",
  "scripts": {
    "prebuild": "rimraf dist",
    "build": "NODE_ENV=production vite build --mode=prod && npm run check -- --fast | tee \"лог файл.txt\"",
    "check": "tsc -p $npm_package_config_dir"
  },
  "engines": { "node": ">=20 <23" },
  "dependencies": {
    "react": "^18.2.0", "core": "workspace:*", "ui": "npm:@acme/ui@~2.0",
    "fork": "git+https://example.com/a/b.git#main", "near": "file:../near", "gh": "acme/tool", "tag": "latest"
  },
  "workspaces": ["packages/*"]
}
"#;

#[test]
fn a_package_json_tells_names_ranges_and_sources() {
    let found = parts(Manifest::PackageJson, PACKAGE);
    let expected = [
        "Version 1.2.3",
        "Package pnpm",
        "Separator @",
        "Version 9.1.0",
        "Muted +sha512.abc",
        "Program rimraf",
        "Variable NODE_ENV",
        "Separator =",
        "Program vite",
        "Flag --mode",
        "Separator =",
        "Separator &&",
        "Program npm",
        "Package check",
        "Flag --",
        "Flag --fast",
        "Separator |",
        "Program tee",
        "Program tsc",
        "Flag -p",
        "Variable $npm_package_config_dir",
        "Range >=",
        "Version 20",
        "Range <",
        "Version 23",
        "Range ^",
        "Version 18.2.0",
        "Keyword workspace:",
        "Version *",
        "Keyword npm:",
        "Group @acme/",
        "Package ui",
        "Separator @",
        "Range ~",
        "Version 2.0",
        "Source git+https://example.com/a/b.git#main",
        "Keyword file:",
        "Source ../near",
        "Source acme/tool",
        "Version latest",
        "Source packages/*",
    ];
    assert_eq!(found, expected);
    survives(Manifest::PackageJson, PACKAGE);
}

fn calls(command: &str) -> Vec<(String, Calls)> {
    let text = serde_json::json!({ "scripts": { "x": command } }).to_string();
    let calls = scripts(&text).remove(0).calls;
    for Call { name, span, .. } in &calls {
        assert_eq!(&text[span.clone()], name, "{command}");
    }
    calls.into_iter().map(|call| (call.name, call.calls)).collect()
}

#[test]
fn commands_tell_which_scripts_they_run() {
    use Calls::{Maybe, Script, ScriptOrProgram};
    let cases: &[(&str, &[(&str, Calls)])] = &[
        ("npm run build", &[("build", Script)]),
        ("npm --silent run build && npm test", &[("build", Script), ("test", Script)]),
        ("npm run build --if-present", &[("build", Maybe)]),
        ("npm run -w app build; npm --prefix web run build", &[]),
        ("npm run lint -- --filter x", &[("lint", Script)]),
        ("npm start", &[("start", Maybe)]),
        ("npm install && npm ci", &[]),
        ("pnpm lint && pnpm install && pnpm run test:unit", &[("lint", ScriptOrProgram), ("test:unit", Script)]),
        ("pnpm -r build; pnpm --filter=web build", &[]),
        ("yarn lint && yarn && yarn workspace a build", &[("lint", ScriptOrProgram)]),
        ("yarn run lint", &[("lint", ScriptOrProgram)]),
        ("bun run dev & bun test & bun ./a.ts", &[("dev", ScriptOrProgram)]),
        ("run-s clean \"build:* -- --watch\" --max-parallel 2", &[("clean", Script), ("build:*", Script)]),
        ("concurrently -n a,b \"npm:dev:*\" \"npm run api\"", &[("dev:*", Script), ("api", Script)]),
        ("concurrently \"vite\" 'pnpm run api -- --port 1'", &[("api", Script)]),
        ("node --run build && node --watch index.js", &[("build", Script)]),
        ("cross-env CI=1 npm run build", &[("build", Script)]),
        ("sh -c \"npm run a && npm run b\"", &[("a", Script), ("b", Script)]),
        ("npm run $TARGET; npm run {1}; npm run", &[]),
        ("echo npm run build", &[]),
    ];
    for (command, expected) in cases {
        let expected: Vec<(String, Calls)> = expected.iter().map(|(n, c)| ((*n).to_owned(), *c)).collect();
        assert_eq!(calls(command), expected, "{command}");
    }
}

#[test]
fn a_command_that_is_being_written_is_read_to_its_end() {
    for command in ["npm run \"", "a &&", "a >", "$", "${", "%", "'", "\\", "FOO=", "--", "a 2>&1", "%PATH%;$X", "é\\é"]
    {
        let text = serde_json::json!({ "scripts": { "x": command } }).to_string();
        parts(Manifest::PackageJson, &text);
    }
    let text = r#"{"scripts": {"a": "echo \u0416 \"x\" 'y' && vite"#;
    assert_eq!(parts(Manifest::PackageJson, text), ["Program echo", "Separator &&", "Program vite"]);
}

fn package<'a>(text: &'a str) -> File<'a> {
    File { format: Format::Json, path: Path::new("/p/package.json"), text }
}

#[test]
fn a_misspelled_script_has_a_fix() {
    let text = r#"{"scripts": {"build": "a", "ci": "npm run biuld && npm run other"}}"#;
    let found = crate::fixes(package(text), &Context::NONE);
    assert_eq!(found.len(), 1);
    assert_eq!(
        (found[0].title.as_str(), &text[found[0].span.clone()], found[0].text.as_str()),
        ("Change to build", "biuld", "build")
    );
}

fn problems(text: &str, programs: &[&str]) -> Vec<String> {
    let list = |folder: &Path| {
        let known = folder == Path::new("/p/node_modules/.bin");
        if known { programs.iter().map(|p| (*p).to_owned()).collect() } else { Vec::new() }
    };
    let found = check(package(text), &Context { list: &list, ..Context::NONE });
    found.into_iter().map(|p| format!("{}: {}", &text[p.span], p.message)).collect()
}

#[test]
fn scripts_that_do_not_exist_are_reported() {
    let text = r#"{"scripts": {"build:web": "vite", "test": "npm run biuld:web && run-p lint:* build:*", "all": "pnpm tsc; yarn tets"}}"#;
    let sure =
        ["biuld:web: There is no script biuld:web. Did you mean build:web?", "lint:*: No script matches lint:*."];
    assert_eq!(problems(text, &[]), sure, "programs are not known before they are installed");
    let all = problems(text, &["tsc"]);
    assert_eq!(all[2..], ["tets: There is no script tets. Did you mean test?"]);
    assert!(
        problems(r#"{"scripts": {"a": "npm run b","#, &[]).iter().all(|p| !p.contains("script b")),
        "being written"
    );
    assert!(problems(r#"{"config": {"scripts": {"a": "npm run b"}}}"#, &[]).is_empty());
}

#[test]
fn a_script_leads_to_its_calls_and_to_what_it_runs_around() {
    let text = r#"{"scripts": {"prebuild": "a", "build": "b", "ci": "npm run build && run-s build:*", "build:js": "c", "build:css": "d", "preview": "e"}}"#;
    let all = names(package(text));
    let build = all.iter().find(|n| n.name == "build").unwrap();
    let used: Vec<usize> = build.used.iter().map(|s| s.start).collect();
    assert_eq!(used, [text.find("run build").unwrap() + 4, text.find("prebuild").unwrap() + 3]);
    let at = |offset| crate::names::at(names(package(text)), offset).unwrap().0.name;
    assert_eq!(at(text.find("prebuild").unwrap() + 5), "build");
    assert_eq!(at(text.find("prebuild").unwrap() + 1), "prebuild");
    assert_eq!(at(text.find("preview").unwrap() + 5), "preview");
    let pattern = definition(package(text), text.find("build:*").unwrap(), &Context::NONE);
    let found: Vec<&str> = pattern.iter().map(|t| &text[t.span.clone()]).collect();
    assert_eq!(found, ["build:js", "build:css"]);

    let about = |offset| hover(package(text), offset, &Context::NONE).unwrap().1;
    let shown = about(text.find("run build").unwrap() + 5);
    assert!(shown.contains("```sh\nb\n```") && shown.contains("Before it: `prebuild`"), "{shown}");
    assert!(about(text.find("prebuild").unwrap()).contains("Runs before `build`"));
}

#[test]
fn script_names_complete_after_run() {
    let offered = |marked: &str| {
        let offset = marked.find('|').unwrap();
        let text = marked.replacen('|', "", 1);
        let items = complete(package(&text), offset, &Context::NONE);
        items.into_iter().map(|i| (i.label, text[i.replace].to_owned())).collect::<Vec<_>>()
    };
    let of =
        |command: &str| offered(&format!(r#"{{"scripts": {{"build": "b", "test:unit": "t", "ci": "{command}"}}}}"#));
    let names = |replaced: &str| ["build", "test:unit"].map(|n| (n.to_owned(), replaced.to_owned()));
    assert_eq!(of("a && npm run |"), names(""));
    assert_eq!(of("npm run b|uild && a"), names("build"));
    assert!(of("npm ru|").is_empty() && of("echo |").is_empty() && of("|").is_empty());
}

#[test]
fn cargo_dependencies_and_features() {
    let text = "[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[features]\ndefault = [\"std\", \"dep:serde\", \"tokio?/rt\"]\n\n[dependencies]\n# й\nserde = { version = \"1.0\", features = [\"derive\"] }\nanyhow = \"=1.0.5\"\ncore = { path = \"../core\", package = \"my-core\" }\nlog.workspace = true\n\n[dependencies.tokio]\nversion = \">=1, <2\"\ngit = \"https://a.b/c\"\n\n[target.'cfg(unix)'.dev-dependencies]\nnix = \"0.27\"\n\n[workspace.dependencies]\nrand = '0.8'\n\n[workspace]\nmembers = [\"crates/*\"]\n";
    let expected = [
        "Version 0.1.0",
        "Keyword dep:",
        "Package serde",
        "Package tokio",
        "Separator ?/",
        "Version 1.0",
        "Range =",
        "Version 1.0.5",
        "Source ../core",
        "Package my-core",
        "Range >=",
        "Version 1",
        "Separator ,",
        "Range <",
        "Version 2",
        "Source https://a.b/c",
        "Version 0.27",
        "Version 0.8",
        "Source crates/*",
    ];
    assert_eq!(parts(Manifest::Cargo, text), expected);
    survives(Manifest::Cargo, text);
}

#[test]
fn a_string_or_list_that_is_not_closed_ends_where_the_next_thing_starts() {
    let text =
        "[dependencies]\na = \"1.0\nb = \"2.0\"\n[workspace]\nmembers = [\n  \"x\",\n[package]\nversion = \"3.0\"\n";
    assert_eq!(parts(Manifest::Cargo, text), ["Version 1.0", "Version 2.0", "Source x", "Version 3.0"]);
    let list = "[project]\ndependencies = [\n  \"a>1\",\nversion = \"2\"\n";
    assert_eq!(parts(Manifest::Pyproject, list), ["Distribution a", "Range >", "Release 1", "Version 2"]);
}

#[test]
fn python_requirements_inside_toml() {
    let line = "uvicorn[standard, x]>=0.30,!=0.31; python_version < '3.12' and extra == 'тест'";
    let same = [
        "Distribution uvicorn",
        "Separator [",
        "Extra standard",
        "Separator ,",
        "Extra x",
        "Separator ]",
        "Range >=",
        "Release 0.30",
        "Separator ,",
        "Range !=",
        "Release 0.31",
        "Separator ;",
        "Marker python_version",
        "Range <",
        "Distribution and",
        "Marker extra",
        "Range ==",
    ];
    for table in ["[project]\ndependencies", "[dependency-groups]\ndev", "[project.optional-dependencies]\ndev"] {
        let text = format!("{table} = [\n  # c\n  \"{line}\",\n]\n");
        assert_eq!(parts(Manifest::Pyproject, &text), same);
        survives(Manifest::Pyproject, &text);
    }
}

#[test]
fn pyproject_entry_points_and_tools() {
    let text = "[project]\nrequires-python = \">=3.11\"\n[project.scripts]\nshop = \"shop.cli:main\"\n[tool.poetry.dependencies]\npython = \"^3.11\"\nweb = { version = \"~1\", extras = [\"a\"] }\nlib = { path = \"../lib\" }\n[tool.uv.sources]\nlib = { git = \"https://a.b/c\", tag = \"v1\" }\n[tool.ruff]\nline-length = 100\n";
    let expected = [
        "Range >=",
        "Version 3.11",
        "Separator :",
        "Program main",
        "Range ^",
        "Version 3.11",
        "Range ~",
        "Version 1",
        "Source ../lib",
        "Source https://a.b/c",
    ];
    assert_eq!(parts(Manifest::Pyproject, text), expected);
    survives(Manifest::Pyproject, text);
}

#[test]
fn a_catalog_splits_its_coordinates() {
    let text = "[versions]\nkotlin = \"2.1.0\"\nguava = { strictly = \"[1, 2)\" }\n[libraries]\na = \"com.x:core:1.0\"\nb = { module = \"com.x:b\", version.ref = \"kotlin\" }\nc = { group = \"com.x\", name = \"c\", version = \"3\" }\n[bundles]\nall = [\"a\", \"b\"]\n[plugins]\njvm = { id = \"org.jvm\", version.ref = \"kotlin\" }\nk = \"org.k:1.1\"\n";
    let expected = [
        "Version 2.1.0",
        "Separator [",
        "Version 1",
        "Separator ,",
        "Version 2",
        "Separator )",
        "Group com.x",
        "Joint :",
        "Package core",
        "Joint :",
        "Version 1.0",
        "Group com.x",
        "Joint :",
        "Package b",
        "Group com.x",
        "Package c",
        "Version 3",
        "Group org.",
        "Package jvm",
        "Group org.",
        "Package k",
        "Joint :",
        "Version 1.1",
    ];
    assert_eq!(parts(Manifest::Catalog, text), expected);
    survives(Manifest::Catalog, text);
}

#[test]
fn gradle_kotlin_dependencies_and_plugins() {
    let text = "plugins {\n    kotlin(\"jvm\") version \"2.1.0\"\n    id(\"org.x\") version \"1.2\" apply false\n    alias(libs.plugins.y)\n    application // й\n    `maven-publish`\n}\n\nversion = \"0.1\"\nval junitVersion = \"5.11\" // й\n\nrepositories { maven(\"https://a.b/c\") }\n\n// implementation(\"no:no:1\")\ndependencies {\n    implementation(\"com.x:core:1.0\")\n    api(project(\":lib\"))\n    testImplementation(platform(\"org.junit:bom:$junit\"))\n    ksp(libs.ktor)\n    debugRuntimeOnly(\"a.b:c\") { because(\"a:b:c\") }\n}\n\nval url = \"a:b:c\"\n";
    let expected = [
        "Marked plugins",
        "Extension kotlin",
        "Package jvm",
        "Extension version",
        "Version 2.1.0",
        "Marked id",
        "Group org.",
        "Package x",
        "Extension version",
        "Version 1.2",
        "Extension apply",
        "Keyword false",
        "Marked alias",
        "Property libs",
        "Property plugins",
        "Property y",
        "Property application",
        "Property `maven-publish`",
        "Mutable version",
        "Version 0.1",
        "Version 5.11",
        "Extension repositories",
        "Extension maven",
        "Source https://a.b/c",
        "Extension dependencies",
        "Extension implementation",
        "Group com.x",
        "Joint :",
        "Package core",
        "Joint :",
        "Version 1.0",
        "Extension api",
        "Extension project",
        "Source :lib",
        "Extension testImplementation",
        "Group org.junit",
        "Joint :",
        "Package bom",
        "Joint :",
        "Property $junit",
        "Extension ksp",
        "Property libs",
        "Property ktor",
        "Extension debugRuntimeOnly",
        "Group a.b",
        "Joint :",
        "Package c",
    ];
    assert_eq!(parts(Manifest::GradleKotlin, text), expected);
    survives(Manifest::GradleKotlin, text);
}

#[test]
fn gradle_tasks_source_sets_and_publications() {
    let text = "java { toolchain { languageVersion = JavaLanguageVersion.of(21) } }\nkotlin {\n    jvmToolchain(21)\n    sourceSets {\n        val commonMain by getting {\n            dependencies { implementation(\"a.b:c:1\") }\n        }\n        named(\"jvmMain\") { }\n    }\n    compilerOptions { jvmTarget = \"17\" }\n}\nfun helper(a: Int) = if (a > 1) listOf<String>() else Regex(\"a:b\")\ntasks.register<Copy>(\"отчёт\") { dependsOn(\"build\") }\ntasks.withType<Test> { useJUnitPlatform() }\npublishing { publications { create<MavenPublication>(\"maven\") { artifactId = \"core\" } } }\n";
    let expected = [
        "Extension java",
        "Property languageVersion",
        "Extension kotlin",
        "Marked jvmToolchain",
        "Extension getting",
        "Extension implementation",
        "Group a.b",
        "Joint :",
        "Package c",
        "Joint :",
        "Version 1",
        "Package jvmMain",
        "Property jvmTarget",
        "Version 17",
        "Extension listOf",
        "Property tasks",
        "Extension register",
        "Package отчёт",
        "Package build",
        "Property tasks",
        "Extension withType",
        "Extension publishing",
        "Extension create",
        "Package maven",
        "Mutable artifactId",
        "Package core",
    ];
    assert_eq!(parts(Manifest::GradleKotlin, text), expected);
    survives(Manifest::GradleKotlin, text);
}

/// What IDEA tells apart by what a name resolves to, here by the block it is in.
#[test]
fn gradle_words_mean_what_their_place_says() {
    let role = |text: &str, word: &str| {
        let at = text.find(word).unwrap();
        let found = Manifest::GradleKotlin.paints(text).into_iter().find(|(span, _)| span.contains(&at));
        found.map(|(_, role)| role)
    };
    use Role::{Argument, Extension, Keyword, Marked, Mutable, Property};
    for (text, word, expected) in [
        // A method goes before an extension of its name, unless it can't be called so.
        ("repositories { mavenCentral() }", "mavenCentral", None),
        ("repositories { maven { } }", "maven", None),
        ("repositories { maven(\"https://a.b\") }", "maven", Some(Extension)),
        ("pluginManagement { repositories { } }", "repositories", None),
        ("subprojects { repositories { } }", "repositories", Some(Extension)),
        ("tasks.register(\"a\") { }", "register", None),
        ("tasks.register<Copy>(\"a\") { }", "register", Some(Extension)),
        ("project(\":a\")", "project", None),
        ("dependencies { api(project(\":a\")) }", "project", Some(Extension)),
        ("dependencies { api(platform(\"a:b:1\")) }", "platform", None),
        ("dependencies { api(files(\"a.jar\")) }", "files", None),
        // A block of a plugin is an accessor, one of Gradle's containers a property.
        ("application { }", "application", Some(Extension)),
        ("publishing { publications { } }", "publications", None),
        ("tasks { }", "tasks", Some(Property)),
        ("configurations { }", "configurations", Some(Property)),
        ("application {\n    mainClass = \"a.B\"\n}", "mainClass", Some(Property)),
        ("apply(plugin = \"java\")", "plugin", Some(Argument)),
        ("apply(plugin = \"java\")", "apply", Some(Extension)),
        // The script's own names are plain.
        ("val a = 1\nprintln(a)", "a)", None),
        ("tasks { val own = 1\n println(own) }", "own)", None),
        ("fun run(own: String) { println(own) }", "own)", None),
        ("listOf(1).forEach { own -> println(own) }", "own)", None),
        ("tasks { val group = 1 }\ngroup = \"a\"", "group = \"a", Some(Mutable)),
        ("publishing { publications { create<A>(\"a\") { pom { url = \"b\" } } } }", "url", Some(Property)),
        ("rootProject.name = \"a\"", "name", Some(Mutable)),
        ("tasks.test { }", "test", Some(Property)),
        ("tasks.all { }", "all", None),
        ("a(true)", "true", Some(Keyword)),
        ("import a.b.group\n", "group", None),
        ("buildscript { dependencies { classpath(\"a:b:1\") } }", "buildscript", Some(Marked)),
        ("buildscript { dependencies { classpath(\"a:b:1\") } }", "classpath", Some(Extension)),
    ] {
        assert_eq!(role(text, word), expected, "{word} in {text}");
        survives(Manifest::GradleKotlin, text);
    }
}

#[test]
fn the_words_of_gradle_are_sorted() {
    use super::gradle_words::*;
    let all = [
        SCRIPT,
        PLUGINS,
        KOTLIN,
        EXTENSIONS,
        MEMBERS_WITH_BLOCK,
        MEMBERS_WITH_VALUE,
        PROJECT_WITH_BLOCK,
        PROJECT_WITH_VALUE,
        PROJECT_PROPERTIES,
        DEPENDENCIES,
        LIBRARY,
    ];
    assert!(all.iter().all(|words| words.is_sorted()), "they are looked up by halves");
}

#[test]
fn gradle_settings_with_a_catalog() {
    let text = "pluginManagement { repositories { gradlePluginPortal() } }\ndependencyResolutionManagement {\n    versionCatalogs {\n        create(\"libs\") {\n            version(\"ktor\", \"3.0\")\n            library(\"core\", \"io.ktor:core:3.0\")\n            library(\"cio\", \"io.ktor\", \"cio\").versionRef(\"ktor\")\n        }\n    }\n}\ninclude(\":core\", \":app\")\n";
    let expected = [
        "Package libs",
        "Package ktor",
        "Version 3.0",
        "Package core",
        "Group io.ktor",
        "Joint :",
        "Package core",
        "Joint :",
        "Version 3.0",
        "Package cio",
        "Package cio",
        "Source :core",
        "Source :app",
    ];
    assert_eq!(parts(Manifest::GradleKotlin, text), expected);
    survives(Manifest::GradleKotlin, text);
}

#[test]
fn a_groovy_script_is_coloured_whole() {
    let text = "plugins {\n    id 'java'\n    id \"org.x\" version '1.2'\n}\n/* й */\ndef v = '3'\next.y = 5\ndependencies {\n    implementation \"com.x:core:${v}\"\n    implementation libs.ktor.client\n    testImplementation group: 'org.j', name: 'junit', version: '4.13'\n    api project(':lib')\n}\ntasks.register('hi') { doLast { println 'a:b:c' } }\n";
    let expected = [
        "Package java",
        "Group org.",
        "Package x",
        "Version 1.2",
        "Comment /* й */",
        "Keyword def",
        "Field y",
        "Version 5",
        "Group com.x",
        "Joint :",
        "Package core",
        "Joint :",
        "Variable ${v}",
        "Field ktor",
        "Field client",
        "Group org.j",
        "Package junit",
        "Version 4.13",
        "Source :lib",
        "Field tasks",
        "Package hi",
    ];
    assert_eq!(parts(Manifest::GradleGroovy, text), expected);
    survives(Manifest::GradleGroovy, text);
}

#[test]
fn go_mod_directives_paths_and_versions() {
    let text = "module example.com/shop\n\ngo 1.27.0\ntoolchain go1.27.1\n\nrequire (\n\tgo.uber.org/zap v1.27.0 // indirect\n\tgolang.org/x/y v0.0.0-20230817173708-d852ddb80c63\n\ta.b/c v4.4.0+incompatible\n)\nreplace a.b/c => ../c\nexclude a.b/d v1.0.0\nretract [v1.0.0, v1.9.9] // плохо\n";
    let expected = [
        "Keyword module",
        "Group example.com/",
        "Package shop",
        "Keyword go",
        "Version 1.27.0",
        "Keyword toolchain",
        "Version go1.27.1",
        "Keyword require",
        "Separator (",
        "Group go.uber.org/",
        "Package zap",
        "Version v1.27.0",
        "Comment // indirect",
        "Group golang.org/x/",
        "Package y",
        "Version v0.0.0",
        "Muted -20230817173708-d852ddb80c63",
        "Group a.b/",
        "Package c",
        "Version v4.4.0",
        "Muted +incompatible",
        "Separator )",
        "Keyword replace",
        "Group a.b/",
        "Package c",
        "Range =>",
        "Source ../c",
        "Keyword exclude",
        "Group a.b/",
        "Package d",
        "Version v1.0.0",
        "Keyword retract",
        "Separator [",
        "Version v1.0.0",
        "Separator ,",
        "Version v1.9.9",
        "Separator ]",
        "Comment // плохо",
    ];
    assert_eq!(parts(Manifest::GoMod, text), expected);
    survives(Manifest::GoMod, text);
    let go = |text: &str| parts(Manifest::GoMod, text);
    for version in ["1.26rc1", "1.9beta2", "1.21.0rc3", "v0.9.0-rc.1"] {
        assert_eq!(go(&format!("go {version}"))[1], format!("Version {version}"));
    }
    for path in ["1.26rc1.example.com/x", "1.26rc", "3rdparty"] {
        let (group, name) = path.rsplit_once('/').map_or(("", path), |(group, name)| (group, name));
        let found = go(&format!("tool {path}"));
        assert_eq!(found.last(), Some(&format!("Package {name}")));
        assert!(group.is_empty() || found[1] == format!("Group {group}/"), "{found:?}");
    }
    assert_eq!(go("use (\n\t./a\n\tb\n)")[2..4], ["Source ./a", "Source b"]);
}

#[test]
fn go_sum_names_a_module_once() {
    let text = "a.b/c v1.0.0 h1:x=\na.b/c v1.0.0/go.mod h1:y=\na.b/d v0.1.0/go.mod h1:z=\n";
    let expected = [
        "Group a.b/",
        "Package c",
        "Version v1.0.0",
        "Muted h1:x=",
        "Muted a.b/c",
        "Version v1.0.0",
        "Muted /go.mod",
        "Muted h1:y=",
        "Group a.b/",
        "Package d",
        "Version v0.1.0",
        "Muted /go.mod",
        "Muted h1:z=",
    ];
    assert_eq!(parts(Manifest::GoSum, text), expected);
    survives(Manifest::GoSum, text);
}

/// The group of a name is apart from it, the same way in every file.
#[test]
fn groups_are_apart_from_names() {
    for (manifest, text, group, name) in [
        (Manifest::GradleKotlin, "dependencies { api(\"com.x.y:core:1.0\") }", "com.x.y", "core"),
        (Manifest::GradleGroovy, "dependencies { api 'com.x.y:core:1.0' }", "com.x.y", "core"),
        (Manifest::GradleKotlin, "plugins { id(\"com.gradleup.shadow\") }", "com.gradleup.", "shadow"),
        (Manifest::Catalog, "[libraries]\na = { module = \"com.x:core\" }", "com.x", "core"),
        (Manifest::Catalog, "[libraries]\na = { group = \"com.x\", name = \"core\" }", "com.x", "core"),
        (Manifest::Catalog, "[plugins]\na = { id = \"com.x.jvm\" }", "com.x.", "jvm"),
        (Manifest::GoMod, "require github.com/owner/name/v2 v2.0.0", "github.com/owner/", "name/v2"),
        (Manifest::GoSum, "go.uber.org/zap v1.0.0 h1:x=", "go.uber.org/", "zap"),
    ] {
        let found = parts(manifest, text);
        assert!(found.contains(&format!("Group {group}")) && found.contains(&format!("Package {name}")), "{found:?}");
        survives(manifest, text);
    }
    // The name after the scope of a key has the colour of the key already.
    let text = r#"{"dependencies": {"@scope/name": "1", "plain": "1"}, "scripts": {"@a/b": "x"}}"#;
    let groups: Vec<String> =
        parts(Manifest::PackageJson, text).into_iter().filter(|part| part.starts_with("Group")).collect();
    assert_eq!(groups, ["Group @scope/"]);
    // The group of a task is a word for people.
    let text = "group = \"org.x\"\ntasks { register(\"a\") { group = \"build\" } }";
    let groups: Vec<String> =
        parts(Manifest::GradleKotlin, text).into_iter().filter(|part| part.starts_with("Group")).collect();
    assert_eq!(groups, ["Group org.x"]);
}

#[test]
fn files_are_known_by_their_names() {
    let of = |path: &str| Manifest::of(Path::new(path));
    assert_eq!(of("a/build.gradle.kts"), Some(Manifest::GradleKotlin));
    assert_eq!(of("settings.gradle"), Some(Manifest::GradleGroovy));
    assert_eq!(of("gradle/libs.versions.toml"), Some(Manifest::Catalog));
    for other in ["main.kts", "a.toml", "package-lock.json", "requirements.txt", "Cargo.lock", "tsconfig.json"] {
        assert_eq!(of(other), None, "{other}");
    }
}

/// The longest files that come up are read on a keystroke, and nothing that is never closed makes the reading quadratic.
/// Compared with an eighth of the same file, because a limit in seconds says more about the machine: linear time is
/// eight times as long, quadratic time 64 times.
#[test]
fn the_time_to_read_a_file_grows_with_its_length_only() {
    type Text = fn(usize) -> String;
    let sums: Text = |lines| {
        (0..lines).map(|n| format!("example.com/m{} v1.{n}.0/go.mod h1:{}=\n", n / 2, "a".repeat(43))).collect()
    };
    let packages: Text = |lines| {
        let packages: String = (0..lines).map(|n| format!("    \"package-{n}\": \"^{n}.0.0\",\n")).collect();
        format!("{{\n  \"dependencies\": {{\n{packages}  }}\n}}\n")
    };
    let cargo: Text = |lines| {
        let crates: String = (0..lines).map(|n| format!("crate-{n} = {{ version = \"{n}.0\" }}\n")).collect();
        format!("[dependencies]\n{crates}")
    };
    for (manifest, text, length, least) in [
        (Manifest::GoSum, sums, 20_000, 60_000),
        (Manifest::PackageJson, packages, 8_000, 16_000),
        (Manifest::Cargo, cargo, 8_000, 8_000),
        (Manifest::Cargo, |n| "a = [\n".repeat(n), 50_000, 0),
        (Manifest::PackageJson, |n| "{\"a\": [".repeat(n), 50_000, 0),
        (Manifest::GradleKotlin, |n| "a(\"${".repeat(n), 50_000, 0),
        (Manifest::GradleGroovy, |n| "'".repeat(n), 100_000, 0),
    ] {
        // The shortest of a few: another program can only make it longer.
        let time = |text: &str| {
            let once = |_| {
                let start = std::time::Instant::now();
                manifest.paints(text);
                start.elapsed()
            };
            (0..3).map(once).min().unwrap()
        };
        let (short, long) = (text(length / 8), text(length));
        assert!(manifest.paints(&long).len() >= least, "{manifest:?}");
        let (short, long) = (time(&short).max(std::time::Duration::from_millis(1)), time(&long));
        assert!(long < short * 32, "{manifest:?}: {short:?} for an eighth, {long:?} for all");
    }
}

#[test]
fn the_files_of_ios_tools_show_their_packages_versions_and_lanes() {
    let podfile = "platform :ios, '15.0'\ntarget 'App' do\n  pod 'Net', '~> 5.8', :git => 'https://e.com/n.git'\nend\n";
    assert_eq!(
        parts(Manifest::Podfile, podfile),
        [
            "Keyword platform",
            "Version 15.0",
            "Keyword target",
            "Keyword pod",
            "Package Net",
            "Range ~>",
            "Version 5.8",
            "Argument :git",
            "Source https://e.com/n.git",
        ]
    );
    survives(Manifest::Podfile, podfile);
    let fastfile =
        "lane :beta do |options|\n  gym(scheme: \"A\", x: ENV[\"T\"])\n  helper\nend\nprivate_lane :helper do\nend\n";
    assert_eq!(
        parts(Manifest::Fastfile, fastfile),
        [
            "Keyword lane",
            "Program :beta",
            "Marked gym",
            "Argument scheme",
            "Argument x",
            "Variable T",
            "Program helper",
            "Keyword private_lane",
            "Program :helper",
        ]
    );
    survives(Manifest::Fastfile, fastfile);
    assert_eq!(parts(Manifest::FastlaneSettings, "scheme(\"A\")\nclean true\n"), ["Argument scheme", "Argument clean"]);
    let manifest = "let p = Package(name: \"A\", dependencies: [\n  .package(url: \"https://g.com/a/Kit.git\", from: \"1.3.0\"),\n  .package(url: \"https://g.com/b\", \"1.0\"..<\"2.0\"),\n  .package(path: \"../Core\"),\n])\n";
    assert_eq!(
        parts(Manifest::PackageSwift, manifest),
        [
            "Group https://g.com/a/",
            "Package Kit",
            "Group .git",
            "Version 1.3.0",
            "Group https://g.com/",
            "Package b",
            "Version 1.0",
            "Version 2.0",
            "Group ../",
            "Package Core",
        ]
    );
    survives(Manifest::PackageSwift, manifest);
    let resolved = r#"{"originHash":"ab","pins":[{"identity":"kit","location":"https://g.com/Kit","state":{"revision":"cd","version":"1.3.1"}}],"version":3}"#;
    assert_eq!(
        parts(Manifest::PackageResolved, resolved),
        ["Muted ab", "Package kit", "Source https://g.com/Kit", "Muted cd", "Version 1.3.1"]
    );
    survives(Manifest::PackageResolved, resolved);
}
