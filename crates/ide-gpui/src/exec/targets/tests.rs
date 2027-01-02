#[cfg(unix)]
use super::js::{ask_node_version, probe_version};
use super::js::{claim_node_version, node_versions, record_node_version};
use super::ruby::declares_rake_test;
use super::rust::{with_saved_test_template, with_test_template};
use super::*;

#[test]
fn a_typescript_file_that_is_no_test_runs_as_a_script() {
    let t = script("src/index.ts").unwrap();
    assert_eq!((t.kind, t.name.as_str(), title(&t).as_str()), (Kind::Main, "index.ts", "Run 'index.ts'"));
    assert!(script("src/a.mts").is_some() && script("src/a.cts").is_some());
    for no in ["src/a.d.ts", "src/a.test.ts", "src/__tests__/a.ts", "src/a.test.tsx", "src/a.test.js", "src/a.rs"] {
        assert!(script(no).is_none(), "{no}");
    }
    // The tree hands Windows paths over as they are.
    for no in ["src\\__tests__\\cart.ts", "__tests__\\cart.ts", "src\\cart.test.ts"] {
        assert!(script(no).is_none(), "{no}");
    }
    assert!(!find("src\\__tests__\\cart.ts", "describe('cart', () => {});\n").is_empty());
    let main = Target { row: 1, kind: Kind::Main, name: "main".into(), path: Vec::new() };
    assert_eq!((title(&main).as_str(), label(&main).as_str()), ("Run 'main'", "main"));
}

#[test]
fn the_typescript_runtime_follows_the_node_version_then_the_project_runners() {
    use std::path::PathBuf;
    assert_eq!(node_type_stripping("v22.23.5"), Some(TsRuntime::Node));
    assert_eq!(node_type_stripping("v23.6.0"), Some(TsRuntime::Node));
    assert_eq!(node_type_stripping("v24.1.0"), Some(TsRuntime::Node));
    assert_eq!(node_type_stripping("v22.6.0"), Some(TsRuntime::NodeFlag));
    assert_eq!(node_type_stripping("v23.5.1"), Some(TsRuntime::NodeFlag));
    assert_eq!(node_type_stripping("v20.11.0"), None);
    assert_eq!(node_type_stripping("garbage"), None);
    let tsx = PathBuf::from("/p/node_modules/.bin/tsx");
    assert_eq!(ts_runtime(Some("v22.18.0"), false, Some(tsx.clone()), None), TsRuntime::Node);
    assert_eq!(ts_runtime(Some("v20.0.0"), false, Some(tsx.clone()), None), TsRuntime::Runner(tsx.clone()));
    let ts_node = PathBuf::from("/p/node_modules/.bin/ts-node");
    assert_eq!(ts_runtime(Some("v20.0.0"), false, None, Some(ts_node.clone())), TsRuntime::Runner(ts_node));
    assert_eq!(ts_runtime(Some("v20.0.0"), false, None, None), TsRuntime::Npx);
    assert_eq!(ts_runtime(None, false, Some(tsx.clone()), None), TsRuntime::Runner(tsx.clone()));
    assert_eq!(ts_runtime(None, false, None, None), TsRuntime::Npx);
    // Code that Node.js cannot only strip goes to the project's runner.
    assert_eq!(ts_runtime(Some("v22.18.0"), true, Some(tsx.clone()), None), TsRuntime::Runner(tsx));
    assert_eq!(ts_runtime(Some("v22.18.0"), true, None, None), TsRuntime::Npx);
}

#[test]
fn typescript_that_node_cannot_only_strip_is_recognized() {
    for yes in [
        "enum Color { Red }\nconsole.log(Color.Red)\n",
        "export const enum E { A }\n",
        "namespace N { export const a = 1; }\n",
        "class A {\n  constructor(\n    private readonly b: number,\n  ) {}\n}\n",
        "import fs = require('fs');\n",
        "export = Foo;\n",
    ] {
        assert!(needs_transform(yes), "{yes}");
    }
    for no in [
        "declare enum D { A }\n",
        "declare namespace N { const a: number; }\n",
        "const enumerate = 1;\nmodule.exports = {};\n",
        "class A { constructor(b: number) {} }\nconst x: Array<string> = [];\n",
    ] {
        assert!(!needs_transform(no), "{no}");
    }
}

/// `node_modules/.bin/<name>` under `dir` as npm names it for the platform.
fn npm_bin(dir: &Path, name: &str) -> PathBuf {
    dir.join("node_modules").join(".bin").join(if cfg!(windows) { format!("{name}.cmd") } else { name.to_owned() })
}

#[test]
fn a_script_with_an_enum_runs_with_the_project_runner_even_where_node_strips_types() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("package.json"), "{}").unwrap();
    let tsx = npm_bin(dir.path(), "tsx");
    std::fs::create_dir_all(tsx.parent().unwrap()).unwrap();
    std::fs::write(&tsx, "").unwrap();
    let file = dir.path().join("colors.ts");
    std::fs::write(&file, "enum Color { Red }\nconsole.log(Color.Red)\n").unwrap();
    assert!(claim_node_version(dir.path(), None));
    record_node_version(dir.path(), None, Some("v22.18.0".into()));
    let c = script_config(&script("colors.ts").unwrap(), &file, "colors.ts", None).unwrap();
    assert_eq!((c.command.as_str(), c.args.as_slice()), (tsx.to_str().unwrap(), ["colors.ts".to_owned()].as_slice()));
    let c = script_config(&script("colors.ts").unwrap(), &file, "colors.ts", Some("console.log(1)\n")).unwrap();
    assert_eq!((c.command.as_str(), c.args.as_slice()), ("node", ["colors.ts".to_owned()].as_slice()));
}

#[test]
fn the_node_version_is_asked_per_folder_and_once_at_a_time() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    assert!(claim_node_version(a.path(), None));
    assert!(!claim_node_version(a.path(), None), "asked already");
    assert_eq!(node_version_of(a.path()), None);
    assert!(claim_node_version(b.path(), None), "another project asks its own");
    record_node_version(a.path(), None, Some("v20.0.0".into()));
    assert_eq!(node_version_of(a.path()), Some(Some("v20.0.0".into())));
    assert!(!claim_node_version(a.path(), None));
}

#[test]
fn changing_the_node_sdk_invalidates_the_probe_and_discards_late_results() {
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("old/node");
    let second = dir.path().join("new/node");
    assert!(claim_node_version(dir.path(), Some(&first)));
    assert!(claim_node_version(dir.path(), Some(&second)));
    record_node_version(dir.path(), Some(&second), Some("v22.17.1".into()));
    record_node_version(dir.path(), Some(&first), Some("v24.22.3".into()));
    assert_eq!(node_version_of(dir.path()), Some(Some("v22.17.1".into())));
    assert!(claim_node_version(dir.path(), None));
    assert_eq!(node_version_of(dir.path()), None);
}

#[cfg(unix)]
#[test]
fn the_version_probe_uses_the_project_node_before_path() {
    let dir = tempfile::tempdir().unwrap();
    let node = dir.path().join("node");
    std::fs::write(&node, "#!/bin/sh\ntest \"$1\" = --version && echo v22.17.1\n").unwrap();
    ide_core::script::make_executable(&node);
    let version = ask_node_version(dir.path(), Some(&node)).unwrap().unwrap();
    assert_eq!(version, "v22.17.1");
    assert_eq!(node_type_stripping(&version), Some(TsRuntime::NodeFlag));
}

#[cfg(unix)]
#[test]
fn a_stalled_version_probe_is_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let mut sleep = std::process::Command::new("sh");
    sleep.args(["-c", "sleep 30"]);
    let start = std::time::Instant::now();
    assert_eq!(probe_version(sleep, dir.path(), std::time::Duration::from_millis(200)), None);
    assert!(start.elapsed() < std::time::Duration::from_secs(5), "{:?}", start.elapsed());
}

#[test]
fn a_tsx_file_runs_as_a_script_only_without_jsx_and_never_with_node_stripping() {
    assert!(has_jsx("export const A = () => <div>{1}</div>;"));
    assert!(has_jsx("return <Card title=\"x\" />;"));
    assert!(has_jsx("return <>{a}</>;"));
    assert!(!has_jsx("const xs: Array<number> = [];\nif (a < b && c > d) {}\n// </div>\n"));
    assert_eq!(script_in("src/cli.tsx", "console.log(1 as number);\n").map(|t| t.name), Some("cli.tsx".into()));
    assert!(script_in("src/App.tsx", "export const A = () => <div />;\n").is_none());
    assert!(script_in("src/a.test.tsx", "console.log(1);\n").is_none());
    assert!(script_in("src/a.d.ts", "").is_none());

    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("package.json"), "{}").unwrap();
    let file = dir.path().join("src/cli.tsx");
    std::fs::write(&file, "").unwrap();
    let target = script("src/cli.tsx").unwrap();
    let c = config(&target, &file, "src/cli.tsx").unwrap();
    assert_eq!((c.command.as_str(), c.args.clone()), ("npx", vec!["tsx".to_owned(), "src/cli.tsx".into()]));
    let tsx = npm_bin(dir.path(), "tsx");
    std::fs::create_dir_all(tsx.parent().unwrap()).unwrap();
    std::fs::write(&tsx, "").unwrap();
    let c = config(&target, &file, "src/cli.tsx").unwrap();
    assert_eq!((c.command, c.debug_adapter.as_deref()), (tsx.to_string_lossy().into_owned(), Some("js-debug")));
}

#[test]
fn a_ts_test_runs_in_the_package_that_has_its_runner() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for (path, text) in [
        ("package.json", r#"{"name": "mono", "private": true}"#),
        ("pnpm-workspace.yaml", "packages:\n  - 'packages/*'\n"),
        ("packages/a/package.json", r#"{"name": "a", "devDependencies": {"vitest": "^3"}}"#),
        ("packages/a/src/x.test.ts", "describe('cart', () => {\n  it('adds', () => {});\n});\n"),
        ("packages/a/src/types.test-d.ts", "test('types', () => {});\n"),
        ("packages/b/package.json", r#"{"name": "b", "devDependencies": {"ts-jest": "^29"}}"#),
        ("packages/b/jest.config.ts", "export default { preset: 'ts-jest' };\n"),
        ("packages/b/test/y.spec.ts", "test('totals', () => {});\n"),
        ("packages/c/package.json", r#"{"name": "c"}"#),
        ("packages/c/z.test.ts", "test('z', () => {});\n"),
    ] {
        std::fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
        std::fs::write(root.join(path), text).unwrap();
    }
    let run = |rel: &str, row: usize| {
        let text = std::fs::read_to_string(root.join(rel)).unwrap();
        let found = find(rel, &text);
        let c = config(&found[row], &root.join(rel), rel).unwrap();
        let cwd = c.cwd.as_ref().unwrap().0.strip_prefix(root).unwrap().to_string_lossy().into_owned();
        assert_eq!((c.kind.as_str(), c.debug_adapter.as_deref(), c.is_test), ("node", Some("js-debug"), true));
        (c.command, c.args, cwd)
    };
    let s = |v: &[&str]| v.iter().map(|a| a.to_string()).collect::<Vec<_>>();
    assert_eq!(
        run("packages/a/src/x.test.ts", 1),
        ("npx".into(), s(&["vitest", "run", "src/x.test.ts", "-t", "^cart (?:> )?adds$"]), "packages/a".into())
    );
    assert_eq!(run("packages/a/src/x.test.ts", 0).1, s(&["vitest", "run", "src/x.test.ts"]));
    assert_eq!(
        run("packages/a/src/types.test-d.ts", 0).1,
        s(&["vitest", "run", "--typecheck", "src/types.test-d.ts", "-t", "^types$"])
    );
    assert_eq!(
        run("packages/b/test/y.spec.ts", 0),
        ("npx".into(), s(&["jest", "test/y.spec.ts", "-t", "^totals$"]), "packages/b".into())
    );
    // A package without a runner of its own: its folder, and Jest unless Vitest is installed above it.
    assert_eq!(run("packages/c/z.test.ts", 0).1[0], "jest");
    std::fs::create_dir_all(root.join("node_modules/.bin")).unwrap();
    std::fs::write(root.join("node_modules/.bin/vitest"), "").unwrap();
    assert_eq!(
        run("packages/c/z.test.ts", 0),
        ("npx".into(), s(&["vitest", "run", "z.test.ts", "-t", "^z$"]), "packages/c".into())
    );
    assert!(script("src/types.test-d.ts").is_none());
}

#[test]
fn a_script_runner_is_looked_up_inside_the_project_only() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("proj");
    std::fs::create_dir_all(project.join("src")).unwrap();
    let outside = npm_bin(dir.path(), "tsx");
    std::fs::create_dir_all(outside.parent().unwrap()).unwrap();
    std::fs::write(&outside, "").unwrap();
    std::fs::write(dir.path().join("package.json"), "{}").unwrap();
    let file = project.join("src/a.ts");
    std::fs::write(&file, "").unwrap();
    let c = script_config(&script("src/a.ts").unwrap(), &file, "src/a.ts", None).unwrap();
    assert_eq!(c.cwd.as_ref().map(|p| p.to_path_buf()), Some(project.join("src")));
    assert!(!c.command.starts_with(dir.path().to_str().unwrap()), "{}", c.command);
    let local = npm_bin(&project, "tsx");
    std::fs::create_dir_all(local.parent().unwrap()).unwrap();
    std::fs::write(&local, "").unwrap();
    let c = script_config(&script("src/a.ts").unwrap(), &file, "src/a.ts", None).unwrap();
    assert_eq!(c.command, local.to_string_lossy());
}

#[test]
fn a_script_with_an_unknown_node_version_runs_through_npx_without_asking_node() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    let file = dir.path().join("src/a.ts");
    std::fs::write(&file, "").unwrap();
    let c = script_config(&script("src/a.ts").unwrap(), &file, "src/a.ts", None).unwrap();
    assert_eq!((c.command.as_str(), c.args.first().map(String::as_str)), ("npx", Some("tsx")));
    assert!(node_versions().get(&dir.path().join("src")).is_none());
}

#[cfg(unix)]
#[test]
fn a_script_built_before_the_node_version_was_known_is_rebuilt_once_it_is() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    let file = dir.path().join("src/a.ts");
    std::fs::write(&file, "").unwrap();
    let node = dir.path().join("node");
    std::fs::write(&node, "#!/bin/sh\ntest \"$1\" = --version && echo v22.17.1\n").unwrap();
    ide_core::script::make_executable(&node);
    let early = config(&script("src/a.ts").unwrap(), &file, "src/a.ts").unwrap();
    assert!(awaits_node_version(&early));
    // The warm-up answers after the configuration was built, before it starts.
    let package = dir.path().join("src");
    claim_node_version(&package, None);
    record_node_version(&package, None, Some("v24.1.0".into()));
    assert!(awaits_node_version(&early));
    let c = with_node_version(early.clone(), None);
    assert_eq!((c.command.as_str(), c.args.as_slice()), ("node", &["a.ts".to_owned()][..]));
    claim_node_version(&package, Some(&node));
    let c = with_node_version(early, Some(node));
    assert_eq!(c.command, "node");
    assert_eq!(c.args, ["--experimental-strip-types", "a.ts"]);
    assert!(!awaits_node_version(&c));
}

#[test]
fn a_script_runs_from_its_package_folder() {
    let dir = tempfile::tempdir().unwrap();
    let pkg = dir.path().join("packages/app");
    std::fs::create_dir_all(pkg.join("src")).unwrap();
    std::fs::write(pkg.join("package.json"), "{}").unwrap();
    let file = pkg.join("src/main.ts");
    std::fs::write(&file, "console.log(1)\n").unwrap();
    let target = script("packages/app/src/main.ts").unwrap();
    let c = config(&target, &file, "packages/app/src/main.ts").unwrap();
    assert_eq!(c.cwd.as_ref().map(|p| p.to_path_buf()), Some(pkg.clone()));
    assert_eq!(c.args.last().map(String::as_str), Some("src/main.ts"));
    assert_eq!((c.kind.as_str(), c.debug_adapter.as_deref(), c.is_test), ("node", Some("js-debug"), false));
}

#[test]
fn a_script_whose_name_starts_with_a_dash_is_not_taken_for_an_option() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("package.json"), "{}").unwrap();
    let file = dir.path().join("-demo.ts");
    std::fs::write(&file, "console.log(1)\n").unwrap();
    let c = config(&script("-demo.ts").unwrap(), &file, "-demo.ts").unwrap();
    assert_eq!(c.args.last().map(String::as_str), Some("./-demo.ts"));
}

fn summary(t: &[Target]) -> Vec<(u32, Kind, String)> {
    t.iter().map(|t| (t.row, t.kind, t.path.join("::"))).collect()
}

#[test]
fn rust_finds_main_tests_and_the_test_module() {
    let text = "fn helper() {}\n\nfn main() {\n    let s = \"{\";\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn adds() {}\n\n    fn not_a_test() {}\n}\n";
    let found = find("src/main.rs", text);
    assert_eq!(
        summary(&found),
        [(2, Kind::Main, "".into()), (7, Kind::Suite, "tests".into()), (9, Kind::Test, "tests::adds".into())]
    );
    assert_eq!(summary(&find("src/util/mod.rs", "#[test]\nfn a() {}\n")), [(1, Kind::Test, "util::a".into())]);
    assert!(find("src/lib.rs", "fn main() {}\n").is_empty());
}

/// A crate whose doctest names were taken from `cargo test --doc` (rustc 1.100).
const DOCTESTS: &str = r#"pub mod parser;

/// Formats.
///
/// ```
/// assert_eq!(probe::price(1), 1);
/// ```
pub fn price(c: u64) -> u64 { c }

pub struct Inv;

impl Inv {
    /// New.
    ///
    /// ```rust,no_run
    /// let _ = probe::Inv::new();
    /// ```
    pub fn new() -> Self { Inv }
}

pub struct Wrap<T>(pub T);

impl<T: Clone> Wrap<T> {
    /// ```
    /// assert_eq!(probe::Wrap(1).get(), 1);
    /// ```
    pub fn get(&self) -> T { self.0.clone() }
}

pub trait Speak {
    /// ```
    /// assert!(true);
    /// ```
    fn speak(&self) {}
}

impl Speak for Inv {
    /// ```
    /// assert!(false, "fails");
    /// ```
    fn speak(&self) {}
}

pub mod inner {
    /// ```text
    /// not rust
    /// ```
    ///
    /// ```ignore
    /// nope
    /// ```
    ///
    /// ~~~
    /// assert!(true);
    /// ~~~
    pub const X: u8 = 1;
}
"#;

fn rust_picks(src: &str, rel: &str) -> Vec<(u32, Kind, String)> {
    find(rel, src).into_iter().map(|t| (t.row, t.kind, t.path.join("/"))).collect()
}

#[test]
fn rust_async_main_is_a_program_and_only_test_attributes_make_a_test() {
    for attr in ["#[tokio::main]", "#[tokio::main(flavor = \"current_thread\")]", "#[async_std::main]"] {
        let src = format!("{attr}\nasync fn main() {{}}\nfn next() {{}}");
        assert_eq!(rust_picks(&src, "src/main.rs"), [(1, Kind::Main, String::new())], "{attr}");
    }
    assert!(find("src/lib.rs", "#[rstest::fixture]\nfn x() {}").is_empty());
    for attr in [
        "#[tokio::test(flavor = \"multi_thread\")]",
        "#[::core::prelude::v1::test]",
        "#[rstest]",
        "#[rstest::rstest]",
        "#[gpui::test(iterations = 10)]",
        "#[proptest]",
    ] {
        let src = format!("{attr}\nfn x() {{}}");
        assert_eq!(rust_picks(&src, "src/lib.rs"), [(1, Kind::Test, "x".into())], "{attr}");
    }
}

#[test]
fn rust_attributes_on_the_line_of_their_item() {
    let src = "#[tokio::main] async fn main() {}\nmod plain {\n    #[test] fn a() {}\n}\n#[cfg(test)] mod checks {\n    #[test] #[ignore] pub fn b() {}\n    #[rstest] #[case([1, 2])] fn c(#[case] v: [u8; 2]) {}\n    #[inline] fn helper() {}\n    #[test] /* slow */\n    fn d() {}\n    #[rstest]\n    #[case(\"](http://x)\")]\n    fn e(#[case] s: &str) {}\n}\n";
    let expected = [
        (0, Kind::Main, ""),
        (2, Kind::Test, "plain/a"),
        (4, Kind::Suite, "checks"),
        (5, Kind::Test, "checks/b"),
        (6, Kind::Suite, "checks/c"),
        (9, Kind::Test, "checks/d"),
        (12, Kind::Suite, "checks/e"),
    ];
    assert_eq!(rust_picks(src, "src/main.rs"), expected.map(|(r, k, n)| (r, k, n.to_owned())));
}

#[test]
fn rust_attributes_that_span_lines() {
    let src = [
        "#[tokio::main(",
        "    flavor = \"current_thread\"",
        ")]",
        "async fn main() {}",
        "#[cfg(test)]",
        "#[allow(",
        "    dead_code,",
        ")]",
        "mod checks {",
        "    #[rstest]",
        "    #[case(",
        "        // ünïcode ]",
        "        Point { x: 1 },",
        "",
        "        [[1, 2], [3, 4]],",
        "    )] #[ignore]",
        "    fn b(#[case] p: Point, #[case] v: [[u8; 2]; 2]) {}",
        "    #[test]",
        "    #[should_panic(",
        "        expected = \"no\"",
        "    )] fn c() {}",
        "    #[allow(",
        "        dead_code",
        "    )]",
        "    fn helper() {}",
        "    #[test]",
        "    const N: [u8; 2] = [",
        "        1, 2",
        "    ];",
        "    fn not_a_test() {}",
        "}",
    ]
    .join("\n");
    let expected =
        [(3, Kind::Main, ""), (8, Kind::Suite, "checks"), (16, Kind::Suite, "checks/b"), (20, Kind::Test, "checks/c")];
    assert_eq!(rust_picks(&src, "src/main.rs"), expected.map(|(r, k, n)| (r, k, n.to_owned())));
    for src in [
        "#[test]\n#[allow(\n    dead_code\n)] const N: u8 = 1;\nfn helper() {}",
        "#[test] const N: u8 = 1;\nfn helper() {}",
        "#[tokio::test(\nstruct Foo;\nfn helper() {}",
    ] {
        assert!(find("src/lib.rs", src).is_empty(), "{src}");
    }
    // An attribute left unclosed does not hide the tests below.
    let open = "#[allow(\nfn a() {}\n#[derive(\n#[test]\nfn b() {}\n#[path(\nmod tests {\n#[test]\nfn c() {}\n}";
    let expected = [(4, Kind::Test, "b"), (6, Kind::Suite, "tests"), (8, Kind::Test, "tests/c")];
    assert_eq!(rust_picks(open, "src/lib.rs"), expected.map(|(r, k, n)| (r, k, n.to_owned())));
}

#[test]
fn rust_doc_comment_examples_are_doctests_named_as_rustdoc_names_them() {
    let found = find("src/lib.rs", DOCTESTS);
    let names: Vec<(u32, Kind, &str, &str)> =
        found.iter().map(|t| (t.row, t.kind, t.name.as_str(), t.path[0].as_str())).collect();
    assert_eq!(
        names,
        [
            (4, Kind::Doctest, "price (line 5)", "price (line 5)"),
            (14, Kind::Doctest, "Inv::new (line 15)", "Inv::new (line 15) - compile"),
            (23, Kind::Doctest, "Wrap<T>::get (line 24)", "Wrap<T>::get (line 24)"),
            (30, Kind::Doctest, "Speak::speak (line 31)", "Speak::speak (line 31)"),
            (37, Kind::Doctest, "Inv::speak (line 38)", "Inv::speak (line 38)"),
            (52, Kind::Doctest, "inner::X (line 53)", "inner::X (line 53)"),
        ]
    );
    let parser = find("src/parser.rs", "/// ```\n/// assert_eq!(1, 1);\n/// ```\npub fn parse() {}\n");
    assert_eq!(parser.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["parser::parse (line 1)"]);
    assert!(find("src/main.rs", "/// ```\n/// x\n/// ```\nfn f() {}\n").is_empty());
    let file = Path::new("/p/src/lib.rs");
    let config = config(&found[1], file, "src/lib.rs").unwrap();
    assert_eq!(config.args, ["test", "--doc", "--", "Inv::new"]);
    let windows = find(r"src\lib.rs", DOCTESTS);
    assert_eq!(windows.len(), found.len(), "a Windows path finds the same doctests");
    assert!(config.is_test && !debuggable(&found[1]));
    let target = |kind| Target { kind, ..found[1].clone() };
    assert!(!debuggable(&target(Kind::Generate)) && debuggable(&target(Kind::Main)));
    assert_eq!(title(&found[0]), "Run doctest 'price (line 5)'");
}

#[test]
fn rust_benches_run_with_cargo_bench() {
    let libtest = "#![feature(test)]\n#[cfg(test)]\nmod benches {\n    #[bench]\n    fn adds(b: &mut Bencher) {}\n}\n";
    let found = find("src/lib.rs", libtest);
    assert_eq!(summary(&found)[1], (4, Kind::Bench, "benches::adds".into()));
    let file = Path::new("/p/src/lib.rs");
    assert_eq!(config(&found[1], file, "src/lib.rs").unwrap().args, ["bench", "--", "benches::adds", "--exact"]);

    let criterion = r#"use criterion::{criterion_group, criterion_main, Criterion};
use std::hint::black_box;

fn plain(c: &mut Criterion) {
    c.bench_function("fib 10", |b| b.iter(|| critprobe::fib(black_box(10))));
}

fn grouped(c: &mut Criterion) {
    let mut group = c.benchmark_group("small");
    group.bench_function("fib 5", |b| b.iter(|| critprobe::fib(black_box(5))));
    group.finish();
}

criterion_group!(benches, plain, grouped);
criterion_main!(benches);
"#;
    let found = find("benches/fib.rs", criterion);
    assert_eq!(
        found.iter().map(|t| (t.row, t.name.as_str(), t.path.len())).collect::<Vec<_>>(),
        [(4, "fib 10", 1), (9, "small/fib 5", 1), (14, "fib", 0)]
    );
    let file = Path::new("/p/benches/fib.rs");
    let args = |t: &Target| config(t, file, "benches/fib.rs").unwrap().args;
    assert_eq!(args(&found[1]), ["bench", "--bench", "fib", "--", "small/fib 5", "--exact"]);
    assert_eq!(args(&found[2]), ["bench", "--bench", "fib"]);
    assert_eq!(title(&found[2]), "Run benchmarks of 'fib'");
    assert!(config(&found[2], file, "benches/fib.rs").unwrap().is_test && debuggable(&found[2]));
}

#[test]
fn rust_targets_of_windows_paths() {
    let doc = "/// ```\n/// f();\n/// ```\npub fn f() {}\n";
    let found = find("src\\lib.rs", doc);
    assert_eq!(found.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["f (line 1)"]);
    let found = find("benches\\speed.rs", "criterion_main!(benches);\n");
    assert_eq!(found[0].name, "speed");
    let file = Path::new("C:\\work\\app\\benches\\speed.rs");
    // The package (`-p`) comes from the folders above `file`, which a Linux test cannot have.
    let args = config(&found[0], file, "benches\\speed.rs").unwrap().args;
    assert!(args[0] == "bench" && args.ends_with(&["--bench".to_owned(), "speed".to_owned()]), "{args:?}");
    assert!(find("src\\main.rs", doc).is_empty());
}

fn write(root: &Path, rel: &str, text: &str) -> PathBuf {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, text).unwrap();
    path
}

const LOOSE: &str = "fn main() {}\n#[test]\nfn a() {}\nmod tests {\n    #[test]\n    fn b() {}\n}\n\
        /// ```\n/// f();\n/// ```\npub fn f() {}\ncriterion_main!(benches);\n";

#[test]
fn only_a_file_no_cargo_package_owns_is_loose() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let loose = write(root, "my dir/a.rs", "fn main() {}\n");
    write(root, "member/Cargo.toml", "[package]\nname = \"m\"\n");
    let member = write(root, "member/src/lib.rs", "");
    write(root, "virtual/Cargo.toml", "[workspace]\nmembers = []\n");
    let under_virtual = write(root, "virtual/b.rs", "");
    write(root, "broken/Cargo.toml", "[package\nname =");
    let under_broken = write(root, "broken/c.rs", "");
    assert!(is_loose(&loose) && is_loose(&under_virtual));
    assert!(!is_loose(&member) && !is_loose(&under_broken));
    assert!(!is_loose(&root.join("missing.rs")), "nothing to compile");
    write(root, "Cargo.toml", "[package]\nname = \"top\"\n");
    assert!(!is_loose(&loose), "a package above the project owns it too");
    assert!(!is_loose(&under_virtual));
}

#[test]
fn a_jvm_test_file_in_a_gradle_project_is_not_a_loose_file() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "build.gradle.kts", "");
    let text = "import org.junit.jupiter.api.Test\nclass ATest {\n    @Test\n    fn_a() {}\n}\n";
    for name in ["src/test/kotlin/ATest.kt", "src/test/java/ATest.java"] {
        let file = write(dir.path(), name, text);
        assert!(!is_loose(&file), "{name}");
        let found = find_at(&file, name, text);
        assert!(loose_whole(&found, &file, is_loose(&file)).is_none(), "{name}");
    }
}

#[test]
fn a_loose_rust_file_is_its_own_crate_and_runs_with_rustc() {
    let dir = tempfile::tempdir().unwrap();
    let file = write(dir.path(), "my dir/src/x.rs", LOOSE);
    let rel = "my dir/src/x.rs";
    let found = find_at(&file, rel, LOOSE);
    let list = |found: &[Target]| found.iter().map(|t| (t.kind, t.path.join("::"))).collect::<Vec<_>>();
    assert_eq!(
        list(&found),
        [
            (Kind::Main, String::new()),
            (Kind::Test, "a".into()),
            (Kind::Suite, "tests".into()),
            (Kind::Test, "tests::b".into())
        ]
    );
    assert!(list(&find(rel, LOOSE)).contains(&(Kind::Test, "x::a".into())), "Cargo's paths carry the file");

    let main = config(&found[0], &file, rel).unwrap();
    let output = crate::exec::runtypes::rustc_output(&file.to_string_lossy(), false);
    assert_eq!((main.kind.as_str(), main.command.as_str(), main.is_test), ("rustc", output.as_str(), false));
    assert_eq!(main.cwd.as_ref().map(|c| c.to_path_buf()), file.parent().map(Path::to_path_buf));
    assert_eq!(main.debug_adapter.as_deref(), Some("codelldb"));
    let step = &main.extras.before_launch[0];
    assert_eq!(step.kind, "command");
    assert!(step.target.contains(" -g --crate-name x --edition 2024 -o "), "{}", step.target);
    assert!(step.target.contains("my dir/src/x.rs"), "the absolute path: {}", step.target);

    let test = config(&found[3], &file, rel).unwrap();
    assert_eq!((test.args.as_slice(), test.is_test), (["tests::b".to_owned(), "--exact".to_owned()].as_slice(), true));
    assert_eq!(test.command, crate::exec::runtypes::rustc_output(&file.to_string_lossy(), true));
    assert!(test.extras.before_launch[0].target.contains(" -g --test "));
    assert_eq!(config(&found[2], &file, rel).unwrap().args, ["tests::"]);

    let doctest = Target { row: 0, kind: Kind::Doctest, name: "f (line 9)".into(), path: vec!["f".into()] };
    let bench = Target { row: 0, kind: Kind::Bench, name: "benches".into(), path: Vec::new() };
    assert!(config(&doctest, &file, rel).is_none() && config(&bench, &file, rel).is_none());
}

#[test]
fn a_loose_file_with_only_tests_runs_them_as_a_whole() {
    let dir = tempfile::tempdir().unwrap();
    let text = "#[test]\nfn a() {}\n#[test]\nfn b() { panic!(); }\n";
    let file = write(dir.path(), "t.rs", text);
    let found = find_at(&file, "t.rs", text);
    assert!(found.iter().all(|t| t.kind == Kind::Test));
    let whole = loose_whole(&found, &file, true).unwrap();
    let c = config(&whole, &file, "t.rs").unwrap();
    assert_eq!((c.kind.as_str(), c.is_test, c.args.len()), ("rustc", true, 0));
    assert_eq!(loose_whole(&find_at(&file, "t.rs", "fn main() {}\n#[test]\nfn a() {}\n"), &file, true), None);
}

#[test]
fn rust_files_of_a_package_keep_cargo() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "app/Cargo.toml", "[package]\nname = \"app\"\n");
    write(root, "broken/Cargo.toml", "[package\n");
    let text = "fn main() {}\n#[test]\nfn a() {}\n/// ```\n/// f();\n/// ```\npub fn f() {}\n";
    for (rel, kinds) in [
        ("app/src/main.rs", vec![Kind::Main, Kind::Test]),
        ("app/src/lib.rs", vec![Kind::Test, Kind::Doctest]),
        ("app/examples/demo.rs", vec![Kind::Main, Kind::Test]),
        ("app/tests/it.rs", vec![Kind::Test]),
        ("broken/src/lib.rs", vec![Kind::Test, Kind::Doctest]),
    ] {
        let file = write(root, rel, text);
        let found = find_at(&file, rel, text);
        assert_eq!(found.iter().map(|t| t.kind).collect::<Vec<_>>(), kinds, "{rel}");
        assert_eq!(found, find(rel, text), "{rel}");
        for t in &found {
            assert_eq!(config(t, &file, rel).map(|c| c.kind), Some("cargo".to_owned()), "{rel}");
        }
    }
}

#[test]
fn cargo_window_features_and_profile_reach_the_ide_s_own_runs() {
    let cargo = |args: &[&str]| RunConfig {
        id: "gutter:src/main.rs:main".into(),
        name: "main".into(),
        kind: "cargo".into(),
        command: "cargo".into(),
        args: args.iter().map(|a| a.to_string()).collect(),
        cwd: None,
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    };
    let chosen = ["app/tls".to_owned(), "core/simd".to_owned()];
    let with = |args: &[&str], profile, root: Option<&str>| {
        let defaults: Vec<String> = root.into_iter().map(str::to_owned).collect();
        with_cargo_options(cargo(args), &chosen, profile, &defaults).args
    };
    assert_eq!(with(&["run"], "dev", Some("app")), ["run", "--features", "app/tls"]);
    assert_eq!(with(&["run", "-p", "core"], "dev", Some("app")), ["run", "--features", "core/simd", "-p", "core"]);
    assert_eq!(
        with(&["test", "--", "tests::a", "--exact"], "release", None),
        ["test", "--release", "--features", "app/tls,core/simd", "--", "tests::a", "--exact"]
    );
    assert_eq!(
        with(&["+nightly", "nextest", "run", "--features=x", "--release"], "release", Some("app")),
        ["+nightly", "nextest", "run", "--features=x,app/tls", "--release"]
    );
    assert_eq!(with(&["test", "--features", "tls"], "dev", Some("app")), ["test", "--features", "tls"]);
    assert_eq!(with(&["test", "--all-features"], "dev", Some("app")), ["test", "--all-features"]);
    assert_eq!(
        with(&["bench", "--bench", "b"], "release", Some("app")),
        ["bench", "--features", "app/tls", "--bench", "b"]
    );
    assert_eq!(with(&["fmt"], "release", Some("app")), ["fmt"]);
    assert_eq!(
        with(&["test", "--workspace"], "dev", Some("app")),
        ["test", "--features", "app/tls,core/simd", "--workspace"]
    );
    assert_eq!(
        with(&["test", "-p", "app", "-p", "core"], "dev", None),
        ["test", "--features", "app/tls,core/simd", "-p", "app", "-p", "core"]
    );
    assert_eq!(
        with(&["test", "--workspace", "--exclude", "app"], "dev", None),
        ["test", "--features", "core/simd", "--workspace", "--exclude", "app"]
    );
    assert_eq!(
        with(&["test", "--workspace", "--exclude=core"], "dev", None),
        ["test", "--features", "app/tls", "--workspace", "--exclude=core"]
    );
    // Cargo's package specs: globs and `name@version`, and a workspace's default members.
    assert_eq!(
        with(&["test", "--workspace", "--exclude", "co*"], "dev", None),
        ["test", "--features", "app/tls", "--workspace", "--exclude", "co*"]
    );
    assert_eq!(
        with(&["test", "--workspace", "--exclude", "core@0.1.0"], "dev", None),
        ["test", "--features", "app/tls", "--workspace", "--exclude", "core@0.1.0"]
    );
    assert_eq!(
        with(&["run", "-p", "core@0.1.0"], "dev", Some("app")),
        ["run", "--features", "core/simd", "-p", "core@0.1.0"]
    );
    assert_eq!(with(&["test", "-p", "a?p"], "dev", None), ["test", "--features", "app/tls", "-p", "a?p"]);
    assert_eq!(
        with(&["nextest", "run", "--profile", "ci"], "release", None)[..3],
        ["nextest", "run", "--release"],
        "a profile of nextest, not of cargo"
    );
    let cargo_profile = ["nextest", "run", "--cargo-profile", "bench"];
    assert!(!with(&cargo_profile, "release", None).contains(&"--release".to_owned()));
    let members = vec!["app".to_owned(), "core".to_owned()];
    assert_eq!(
        with_cargo_options(cargo(&["test"]), &chosen, "dev", &members).args,
        ["test", "--features", "app/tls,core/simd"]
    );
    assert!(takes_cargo_options(&cargo(&["run"])));
    let mut own = cargo(&["run"]);
    own.id = "cargo:run:mine".into();
    assert!(!takes_cargo_options(&own));
}

#[test]
fn the_test_options_of_the_cargo_template_reach_the_ide_s_own_test_runs() {
    let cargo = |id: &str, args: &[&str]| -> RunConfig {
        serde_json::from_value(serde_json::json!({
            "id": id, "name": "t", "kind": "cargo", "command": "cargo", "args": args, "cwd": null, "env": {},
            "detected": false, "isTest": true, "debugAdapter": null,
        }))
        .unwrap()
    };
    let with = |args: &[&str], template: &[&str]| {
        with_test_template(cargo("gutter:src/lib.rs:t", args), &cargo("template:cargo", template)).args
    };
    let template = ["test", "--", "--nocapture", "--test-threads", "1", "--skip", "slow", "--exact", "name"];
    assert_eq!(
        with(&["test", "--", "a::b", "--exact"], &template),
        ["test", "--", "a::b", "--exact", "--nocapture", "--test-threads", "1", "--skip", "slow"]
    );
    assert_eq!(with(&["test"], &["test", "--", "--nocapture"]), ["test", "--", "--nocapture"]);
    assert_eq!(
        with(&["+beta", "test", "--", "--test-threads=4", "--skip", "x"], &template),
        ["+beta", "test", "--", "--test-threads=4", "--skip", "x", "--nocapture", "--skip", "slow"]
    );
    assert_eq!(with(&["run"], &template), ["run"]);
    assert_eq!(with(&["test"], &["run", "--", "--port", "1"]), ["test"], "a program's arguments are no test's");
    assert_eq!(with(&["nextest", "run"], &template), ["nextest", "run"]);

    let dir = tempfile::tempdir().unwrap();
    ide_run::save_templates(dir.path(), &[cargo("template:cargo", &["test", "--", "--nocapture"])]).unwrap();
    let run = with_saved_test_template(cargo("gutter:src/lib.rs:t", &["test"]), dir.path());
    assert_eq!(run.args, ["test", "--", "--nocapture"]);
}

#[test]
fn a_workspace_s_default_members_are_its_default_packages() {
    let dir = tempfile::tempdir().unwrap();
    let write = |rel: &str, text: &str| {
        let path = dir.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write(
        "Cargo.toml",
        "[package]\nname = \"app\"\n[workspace]\nmembers = [\"crates/*\"]\ndefault-members = [\"crates/core\", \".\"]\n",
    );
    write("crates/core/Cargo.toml", "[package]\nname = \"core\"\n");
    write("crates/extra/Cargo.toml", "[package]\nname = \"extra\"\n");
    assert_eq!(default_packages(dir.path()), ["core", "app"]);
    write(
        "Cargo.toml",
        "[package]\nname = \"app\"\n[workspace]\nmembers = [\"crates/*\"]\ndefault-members = [\"crates/*\"]\n",
    );
    write("crates/notes/README", "not a package\n");
    assert_eq!(default_packages(dir.path()), ["core", "extra"], "a glob names every package folder it matches");
    write("Cargo.toml", "[package]\nname = \"app\"\n[workspace]\nmembers = [\"crates/*\"]\n");
    assert_eq!(default_packages(dir.path()), ["app"]);
    write("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n");
    assert!(default_packages(dir.path()).is_empty());
}

#[test]
fn a_gleam_file_runs_in_its_nearest_project() {
    let gleam = |id: &str, module: &str, source: Option<&str>| {
        let mut c = single_file_config(Path::new("/p/a.c"), "a.c").unwrap();
        (c.id, c.kind, c.detected, c.is_test) = (id.into(), "gleam".into(), true, source.is_none());
        c.extras.module = (!module.is_empty()).then(|| module.to_owned());
        c.extras.params = source.map(|s| ("source".to_owned(), s.to_owned())).into_iter().collect();
        c
    };
    let configs =
        [gleam("run", "", Some("src/app.gleam")), gleam("test", "", None), gleam("inner-test", "libs/inner", None)];
    let id = |rel: &str| gleam_config(rel, &configs).map(|c| c.id);
    assert_eq!(id("src/app.gleam").as_deref(), Some("run"));
    assert_eq!(id("test/support/helpers.gleam").as_deref(), Some("test"));
    assert_eq!(id("libs/inner/test/inner_test.gleam").as_deref(), Some("inner-test"));
    for nothing in ["src/other.gleam", "dev/app_dev.gleam", "libs/inner/src/inner.gleam"] {
        assert_eq!(id(nothing), None, "{nothing}");
    }
    let main = "import gleam/io\n\npub fn main() {\n  io.println(\"a\")\n}\n";
    assert_eq!(summary(&find("src/app.gleam", main)), [(2, Kind::Main, "".into())]);
    assert!(find("src/app.gleam", "pub fn mainly() {}\nfn main() {}\n").is_empty());
    assert_eq!(title(&find("test/app_test.gleam", "pub fn a_test() {}\n")[0]), "Run 'gleam test'");
}

#[test]
fn a_gutter_run_selects_the_package_that_owns_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let member = dir.path().join("worker");
    std::fs::create_dir_all(member.join("src")).unwrap();
    std::fs::write(dir.path().join("Cargo.toml"), "[package]\nname = \"root\"\n[workspace]\nmembers = [\"worker\"]\n")
        .unwrap();
    std::fs::write(member.join("Cargo.toml"), "[package]\nname = \"worker\"\n").unwrap();
    let rel = "worker/src/lib.rs";
    let doc = find(rel, "/// ```\n/// f();\n/// ```\npub fn f() {}\n");
    let c = config(&doc[0], &dir.path().join(rel), rel).unwrap();
    assert_eq!(c.args, ["test", "-p", "worker", "--doc", "--", "f"]);
}

/// Each test binary of a package takes a while to link, and a big package has hundreds.
#[test]
fn a_gutter_run_builds_only_the_target_of_its_file() {
    let dir = tempfile::tempdir().unwrap();
    for (rel, text) in [
        ("Cargo.toml", "[package]\nname = \"app\"\n[[example]]\nname = \"show\"\nrequired-features = [\"ui\"]\n"),
        ("src/lib.rs", ""),
        ("src/bin/tool/main.rs", ""),
        ("tests/it/main.rs", ""),
    ] {
        let path = dir.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let test = "#[test]\nfn works() {}\n";
    let main = "fn main() {}\n";
    for (rel, text, expected) in [
        ("src/a.rs", test, "test -p app --lib -- a::works --exact"),
        ("tests/api.rs", test, "test -p app --test api -- works --exact"),
        ("tests/it/users.rs", test, "test -p app --test it -- users::works --exact"),
        ("src/bin/tool/main.rs", main, "run -p app --bin tool"),
        ("examples/show.rs", main, "run -p app --example show --features ui"),
        ("examples/big/main.rs", main, "run -p app --example big"),
    ] {
        let found = find(rel, text);
        let c = config(&found[0], &dir.path().join(rel), rel).unwrap();
        assert_eq!(c.args.join(" "), expected, "{rel}");
    }
}

#[test]
fn a_rust_test_of_several_cases_runs_as_a_group() {
    for (src, row) in [
        ("#[rstest]\n#[case(1)]\n#[case::two(2)]\nfn x(#[case] a: u8) {}\n", 3),
        ("#[rstest]\nfn x(\n    #[values(1, 2)] a: u8,\n) {\n}\n", 1),
        ("#[rstest]\nfn x(#[files(\"a/*.txt\")] p: PathBuf) {}\n", 1),
        ("#[test_case(1; \"one\")]\n#[tokio::test]\nasync fn x(a: u8) {}\n", 2),
        ("#[test_case::test_case(1)]\nfn x(a: u8) {}\n", 1),
    ] {
        let found = find("src/lib.rs", src);
        assert_eq!(rust_picks(src, "src/lib.rs"), [(row, Kind::Suite, "x".into())], "{src}");
        let c = config(&found[0], Path::new("/p/src/lib.rs"), "src/lib.rs").unwrap();
        assert_eq!(c.args, ["test", "--", "x::"], "{src}");
    }
    let plain = "#[rstest]\nfn x(pool: Pool) { let a = [1]; }\n#[test]\nfn y() {}\n#[quickcheck]\nfn z(a: u8) -> bool { true }\n";
    let expected = [(1, Kind::Test, "x".to_owned()), (3, Kind::Test, "y".into()), (5, Kind::Test, "z".into())];
    assert_eq!(rust_picks(plain, "src/lib.rs"), expected);
}

#[test]
fn go_and_python_targets() {
    let go = find("a_test.go", "package main\n\nfunc TestAdd(t *testing.T) {\n}\nfunc main() {\n}\n");
    assert_eq!(summary(&go), [(2, Kind::Test, "TestAdd".into()), (4, Kind::Main, "".into())]);
    assert!(find("a.go", "package a\n\nfunc TestAdd(t *testing.T) {\n}\n").is_empty(), "only test files");
    let generate = find(
        "tools/gen.go",
        "package tools\n//go:generate go run gen.go -out=$GOFILE\nfunc helper() {}\n// go:generate ignored\n//go:generate   \n\t//go:generate indented\n",
    );
    assert_eq!(
        generate.iter().map(|t| (t.row, t.kind, t.name.as_str())).collect::<Vec<_>>(),
        [(1, Kind::Generate, "//go:generate go run gen.go -out=$GOFILE")]
    );
    let c = config(&generate[0], Path::new("/p/tools/gen.go"), "tools/gen.go").unwrap();
    assert_eq!(c.args, ["generate", "-run", r"^//go:generate go run gen\.go -out=\$GOFILE$", "gen.go"]);
    assert_eq!(c.cwd.unwrap().0, Path::new("/p/tools"));
    let py =
        find("t.py", "class TestX:\n    def test_a(self):\n        pass\n\nif __name__ == \"__main__\":\n    pass\n");
    assert_eq!(
        summary(&py),
        [(0, Kind::Suite, "TestX".into()), (1, Kind::Test, "TestX::test_a".into()), (4, Kind::Main, "".into())]
    );
    assert!(find("a.txt", "fn main() {}").is_empty());
}

#[test]
fn an_unsaved_python_test_is_classified_from_the_buffer() {
    let text = "import unittest\n\nclass TestNew(unittest.TestCase):\n    def test_a(self):\n        pass\n";
    let test = find("t.py", text).into_iter().find(|t| t.kind == Kind::Test).unwrap();
    let file = Path::new("/nonexistent/t.py");
    assert_eq!(config_in(&test, file, "t.py", Some(text)).unwrap().kind, "unittest");
    assert_eq!(config_in(&test, file, "t.py", None).unwrap().kind, "pytest");
}

#[test]
fn other_languages_find_their_tests_the_way_web_does() {
    let js = find(
        "src/a.test.ts",
        "describe('math', () => {\n  it.only(\"adds\", () => {});\n  test.each([1])('x %d', () => {});\n});\nconst it = 1;\n",
    );
    assert_eq!(
        js.iter().map(|t| (t.row, t.kind, t.name.as_str())).collect::<Vec<_>>(),
        [(0, Kind::Suite, "math"), (1, Kind::Test, "math > adds"), (2, Kind::Test, "math > x %d")]
    );
    assert!(find("src/a.ts", "it('a', f)").is_empty());
    let conditional = "it.skipIf(!process.env.CI)('on CI', f);\ntest.runIf(isOn(x))(\"when on\", f);\n";
    let vitest = find("src/a.test.ts", conditional);
    assert_eq!(
        vitest.iter().map(|t| (t.row, t.name.as_str())).collect::<Vec<_>>(),
        [(0, "on CI"), (1, "when on")],
        "Vitest's conditional tests"
    );
    let php = find(
        "tests/FooTest.php",
        "<?php\nclass FooTest extends TestCase {\n    public function testA() {}\n    #[Test]\n    public function other() {}\n    public function helper() {}\n}\n",
    );
    assert_eq!(
        summary(&php),
        [
            (1, Kind::Suite, "FooTest".into()),
            (2, Kind::Test, "FooTest::testA".into()),
            (4, Kind::Test, "FooTest::other".into())
        ]
    );
    let php = find(
        "tests/CalcTest.php",
        "<?php\nnamespace App;\nclass CalcTest extends TestCase\n{\n    function testImplicit() { close('}'); }\n    #[Test] public function attribute() {}\n    /** @test */ function documented() {}\n    /*\n    function testCommented() {}\n    */\n    public function testLast()\n    {\n        function testInner() {}\n    }\n}\n",
    );
    assert_eq!(
        php.iter().map(|t| (t.row, t.path.join("::"))).collect::<Vec<_>>(),
        [
            (2, "App\\CalcTest".into()),
            (4, "App\\CalcTest::testImplicit".into()),
            (5, "App\\CalcTest::attribute".into()),
            (6, "App\\CalcTest::documented".into()),
            (10, "App\\CalcTest::testLast".into())
        ]
    );
    let rb = find("test/a_test.rb", "class AddTest < Minitest::Test\n  def test_adds\n  end\nend\nclass Plain\nend\n");
    assert_eq!(summary(&rb), [(0, Kind::Suite, "AddTest".into()), (1, Kind::Test, "AddTest::test_adds".into())]);
    let java = find(
        "src/test/A.java",
        "package p;\nclass A {\n  @Test\n  void adds() {}\n  public static void main(String[] a) {}\n}\n",
    );
    assert_eq!(
        summary(&java),
        [(1, Kind::Suite, "p.A".into()), (3, Kind::Test, "p.A::adds".into()), (4, Kind::Main, "p.A".into())]
    );
    let kt = find("A.kt", "class B {\n  @Test fun works() {}\n}\nfun main() {}\n");
    assert_eq!(
        kt.iter().map(|t| (t.row, t.kind)).collect::<Vec<_>>(),
        [(0, Kind::Suite), (1, Kind::Test), (3, Kind::Main)]
    );
    let cs = find("A.cs", "namespace N;\nclass T {\n  [Fact]\n  public void Adds() {}\n}\n");
    assert_eq!(summary(&cs), [(1, Kind::Suite, "N.T".into()), (3, Kind::Test, "N.T::Adds".into())]);
}

#[test]
fn csharp_tests_with_array_arguments_generic_ones_and_nested_classes_are_found() {
    let paths = |text: &str| -> Vec<(u32, String)> {
        find("A.cs", text).into_iter().map(|t| (t.row, t.path.join("::"))).collect()
    };
    let text = "class Sums {\n  [Theory]\n  [InlineData(new[] { 1, 2 }, 3)]\n  [InlineData(new int[] { 4, 5 },\n    9)]\n  public void Adds(int[] values, int sum) { var all = new[] { 1, 2 }; }\n  [TestCase(new[] { typeof(int[]) }, TestName = \"types\")]\n  public void Types(Type[] types) {}\n  [Test]\n  public void Lengths([Values(new[] { 1 }, new Demo.Color[2] { Color.Red, Color.Blue })] object values) {}\n  public void Helper(int[] values) {}\n}\nclass After {\n  [Fact] public void Runs() {}\n}\n";
    let expected =
        [(0, "Sums"), (5, "Sums::Adds"), (7, "Sums::Types"), (9, "Sums::Lengths"), (12, "After"), (13, "After::Runs")];
    assert_eq!(paths(text), expected.map(|(r, p)| (r, p.to_owned())));
    let text = "namespace N.M {\nclass Generic {\n  [Theory, InlineData(1, \"a\")]\n  public void Two<TKey, TValue>(TKey key, TValue value)\n    where TKey : struct\n    where TValue : class, IComparable<TValue>\n  {}\n  [Fact]\n  public Task<List<int>> Three<T>() where T : new() => Load<T>();\n  public void Helper<T>(T value) where T : class { Call<T>(value); }\n  class Inner { [Fact] public void Runs() {} }\n}\n}\n";
    let expected = [
        (1, "N.M.Generic"),
        (3, "N.M.Generic::Two"),
        (8, "N.M.Generic::Three"),
        (10, "N.M.Generic+Inner"),
        (10, "N.M.Generic+Inner::Runs"),
    ];
    assert_eq!(paths(text), expected.map(|(r, p)| (r, p.to_owned())));
}

#[test]
fn a_cargo_package_above_the_project_root_is_not_selected() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("Cargo.toml"), "[package]\nname = \"outer\"\n").unwrap();
    let project = dir.path().join("proj");
    std::fs::create_dir_all(project.join("src")).unwrap();
    let rs = find("src/lib.rs", "mod tests {\n    #[test]\n    fn adds() {}\n}\n");
    let c = config(&rs[1], &project.join("src/lib.rs"), "src/lib.rs").unwrap();
    assert!(!c.args.contains(&"outer".to_owned()), "{:?}", c.args);
    std::fs::write(project.join("Cargo.toml"), "[package]\nname = \"inner\"\n").unwrap();
    let c = config(&rs[1], &project.join("src/lib.rs"), "src/lib.rs").unwrap();
    assert!(c.args.windows(2).any(|w| w == ["-p", "inner"]), "{:?}", c.args);
}

#[test]
fn the_gutter_offers_debug_only_when_a_session_can_start() {
    let rs = find("src/lib.rs", "mod tests {\n    #[test]\n    fn adds() {}\n}\n");
    let cargo = config(&rs[1], Path::new("/p/src/lib.rs"), "src/lib.rs").unwrap();
    assert!(can_debug(&rs[1], &cargo) && crate::exec::launch::launch_config(&cargo, "/p").is_ok());
    let doc = find("src/lib.rs", "/// ```\n/// assert!(true);\n/// ```\npub fn f() {}\n");
    assert!(!can_debug(&doc[0], &config(&doc[0], Path::new("/p/src/lib.rs"), "src/lib.rs").unwrap()));
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("build.gradle.kts"), "").unwrap();
    let rel = "src/test/kotlin/MoneyTest.kt";
    let kt = find(rel, "class MoneyTest {\n  @Test fun adds() {}\n}\n");
    let test = kt.iter().find(|t| t.kind == Kind::Test).unwrap();
    let jc = config(test, &dir.path().join(rel), rel).unwrap();
    assert!(can_debug(test, &jc));
    let mut go = cargo.clone();
    go.debug_adapter = Some("delve".into());
    assert!(can_debug(&rs[1], &go));
}

#[test]
fn nextest_replaces_cargo_test_but_not_doctests() {
    let t = find("src/lib.rs", "mod tests {\n    #[test]\n    fn adds() {}\n}\n");
    let c = config(&t[1], Path::new("/p/src/lib.rs"), "src/lib.rs").unwrap();
    assert_eq!(with_rust_test_runner(c.clone(), false).args, c.args);
    assert_eq!(with_rust_test_runner(c, true).args, ["nextest", "run", "--", "tests::adds", "--exact"]);
    let mut doc = config(&t[1], Path::new("/p/src/lib.rs"), "src/lib.rs").unwrap();
    doc.args = vec!["+nightly".into(), "test".into(), "--doc".into()];
    assert_eq!(with_rust_test_runner(doc.clone(), true).args, doc.args);
    doc.args.retain(|a| a != "--doc");
    assert_eq!(with_rust_test_runner(doc, true).args, ["+nightly", "nextest", "run"]);
}

#[test]
fn a_test_runs_through_cargo_with_its_module_path() {
    let t = find("src/lib.rs", "mod tests {\n    #[test]\n    fn adds() {}\n}\n");
    let args = |t: &Target| config(t, Path::new("/p/src/lib.rs"), "src/lib.rs").unwrap().args;
    assert_eq!(args(&t[1]), ["test", "--", "tests::adds", "--exact"]);
    assert_eq!(args(&t[0]), ["test", "--", "tests::"], "a module runs its own tests, not `more_tests`");
    assert!(config(&t[1], Path::new("/p/src/lib.rs"), "src/lib.rs").unwrap().is_test);
}

const SPECS: &str = r#"package shop

import io.kotest.core.spec.style.BehaviorSpec
import io.kotest.core.spec.style.DescribeSpec
import io.kotest.core.spec.style.FunSpec
import io.kotest.core.spec.style.StringSpec
import io.kotest.datatest.withData

class CartSpec : FunSpec({
    test("adds items") { 1 shouldBe 1 }
    context("discounts") {
        test("ten percent") { }
        withData(
            "alpha",
            "beta",
        ) { }
    }
})

class PriceSpec : DescribeSpec({
    describe("rounding") {
        it("rounds up") { }
    }
})

class NameSpec : StringSpec({
    "trims (spaces)" { }
    "upper".config(enabled = true) { }
})

class OrderSpec : BehaviorSpec({
    Given("an order") {
        `when`("paid") {
            then("it ships") { }
        }
    }
})
"#;

#[test]
fn kotest_specs_have_their_containers_tests_and_rows() {
    let found = find("src/test/kotlin/shop/CartSpec.kt", SPECS);
    let rows: Vec<(u32, Kind, String)> = found.iter().map(|t| (t.row, t.kind, t.path.join(" / "))).collect();
    assert_eq!(
        rows,
        [
            (8, Kind::Suite, "shop.CartSpec".into()),
            (9, Kind::Test, "shop.CartSpec / adds items".into()),
            (10, Kind::Suite, "shop.CartSpec / discounts".into()),
            (11, Kind::Test, "shop.CartSpec / discounts / ten percent".into()),
            (13, Kind::Test, "shop.CartSpec / discounts / alpha".into()),
            (14, Kind::Test, "shop.CartSpec / discounts / beta".into()),
            (19, Kind::Suite, "shop.PriceSpec".into()),
            (20, Kind::Suite, "shop.PriceSpec / rounding".into()),
            (21, Kind::Test, "shop.PriceSpec / rounding / rounds up".into()),
            (25, Kind::Suite, "shop.NameSpec".into()),
            (26, Kind::Test, "shop.NameSpec / trims (spaces)".into()),
            (27, Kind::Test, "shop.NameSpec / upper".into()),
            (30, Kind::Suite, "shop.OrderSpec".into()),
            (31, Kind::Suite, "shop.OrderSpec / an order".into()),
            (32, Kind::Suite, "shop.OrderSpec / an order / paid".into()),
            (33, Kind::Test, "shop.OrderSpec / an order / paid / it ships".into()),
        ]
    );
    assert_eq!(found[3].name, "CartSpec > discounts > ten percent");
}

#[test]
fn a_kotest_filter_matches_the_containers_on_the_way_and_escapes_names() {
    assert_eq!(kotest_filter(&["adds items".into()]), "adds items( -- *)?");
    assert_eq!(
        kotest_filter(&["an order".into(), "paid".into(), "it ships".into()]),
        "an order( -- paid( -- it ships( -- *)?)?)?"
    );
    assert_eq!(kotest_filter(&["Row(a=1, b=2)".into()]), r"Row\(a=1. b=2\)( -- *)?");
}

#[test]
fn a_kotest_test_runs_its_spec_with_kotest_filters() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("build.gradle.kts"), "").unwrap();
    let file = dir.path().join("src/test/kotlin/shop/CartSpec.kt");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, SPECS).unwrap();
    let found = find("src/test/kotlin/shop/CartSpec.kt", SPECS);
    let c = config(&found[3], &file, "src/test/kotlin/shop/CartSpec.kt").unwrap();
    assert_eq!(c.args, ["test", "--tests", "shop.CartSpec"]);
    assert_eq!(c.env["kotest_filter_specs"], "shop.CartSpec");
    assert_eq!(c.env["kotest_filter_tests"], "discounts( -- ten percent( -- *)?)?");
    let spec = config(&found[0], &file, "src/test/kotlin/shop/CartSpec.kt").unwrap();
    assert_eq!(spec.args, ["test", "--tests", "shop.CartSpec"]);
    assert!(!spec.env.contains_key("kotest_filter_tests"));
}

#[test]
fn a_spock_feature_runs_by_its_name() {
    let text = "package com.acme\n\nclass CalcSpec extends Specification {\n  def 'max of #a, v1.5'() { expect: true }\n}\n\nclass CalcTest {\n  @Test\n  void adds() {}\n}\n";
    let rel = "src/test/groovy/com/acme/CalcSpec.groovy";
    let run = |build: &str| -> Vec<String> {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(build), "").unwrap();
        let last = |t: &Target| config(t, &dir.path().join(rel), rel).unwrap().args.pop().unwrap();
        find(rel, text).iter().filter(|t| t.path[0] == "com.acme.CalcSpec").map(last).collect()
    };
    assert_eq!(run("build.gradle"), ["com.acme.CalcSpec", "com.acme.CalcSpec.max of #a, v1*5"]);
    assert_eq!(run("pom.xml"), ["-Dtest=com.acme.CalcSpec", "-Dtest=com.acme.CalcSpec#max of #a? v1.5"]);
    assert!(has_language(Path::new(rel)));
    // The JUnit class below is another one.
    let junit: Vec<_> = find(rel, text).into_iter().skip(2).map(|t| (t.row, t.path.join("#"))).collect();
    assert_eq!(junit, [(6, "com.acme.CalcTest".to_owned()), (8, "com.acme.CalcTest#adds".to_owned())]);
}

#[test]
fn a_kotlin_test_in_words_and_a_nested_one_run_alone_with_gradle_and_maven() {
    let text = "package shop\n\nclass CartTest {\n    @Test\n    fun `overdue loans, twice`() {}\n\n    @Nested\n    inner class Paid {\n        @Test\n        fun `is sent`() {}\n    }\n\n    @Test\n    fun last() {}\n}\n";
    let rel = "src/test/kotlin/shop/CartTest.kt";
    let args = |build: &str| {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), build, "");
        let file = write(dir.path(), rel, text);
        let found = find(rel, text);
        found.iter().map(|t| config(t, &file, rel).unwrap().args.pop().unwrap()).collect::<Vec<_>>()
    };
    assert_eq!(
        args("build.gradle.kts"),
        [
            "shop.CartTest",
            "shop.CartTest.overdue loans, twice",
            "shop.CartTest$Paid",
            "shop.CartTest$Paid.is sent",
            "shop.CartTest.last",
        ]
    );
    assert_eq!(
        args("pom.xml"),
        [
            "-Dtest=shop.CartTest",
            "-Dtest=shop.CartTest#overdue loans? twice",
            "-Dtest=shop.CartTest$Paid",
            "-Dtest=shop.CartTest$Paid#is sent",
            "-Dtest=shop.CartTest#last",
        ]
    );
}

#[test]
fn a_junit_class_beside_a_kotest_spec_runs_only_its_method() {
    let text = "package shop\n\nimport io.kotest.core.spec.style.FunSpec\nimport org.junit.jupiter.api.Test\n\nclass PriceTest {\n    @Test\n    fun adds() {}\n\n    @Test\n    fun subtracts() {}\n}\n\nclass CartSpec : FunSpec({\n    test(\"empty\") {}\n})\n";
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("build.gradle.kts"), "").unwrap();
    let rel = "src/test/kotlin/shop/PriceTest.kt";
    let file = dir.path().join(rel);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, text).unwrap();
    let found = find(rel, text);
    let adds = found.iter().find(|t| t.path == ["shop.PriceTest", "adds"]).expect("adds");
    let c = config(adds, &file, rel).unwrap();
    assert_eq!(c.args, ["test", "--tests", "shop.PriceTest.adds"]);
    assert!(c.env.is_empty(), "{:?}", c.env);
    let spec = found.iter().find(|t| t.path == ["shop.CartSpec", "empty"]).expect("the spec's test");
    let c = config(spec, &file, rel).unwrap();
    assert_eq!(c.args, ["test", "--tests", "shop.CartSpec"]);
    assert_eq!(c.env["kotest_filter_tests"], "empty( -- *)?");
}

#[test]
fn a_gradle_test_uses_the_wrapper_and_a_go_test_has_a_debugger() {
    let dir = tempfile::tempdir().unwrap();
    let kt = dir.path().join("src/test/kotlin/MoneyTest.kt");
    std::fs::create_dir_all(kt.parent().unwrap()).unwrap();
    std::fs::write(dir.path().join("build.gradle.kts"), "").unwrap();
    let found = find("src/test/kotlin/MoneyTest.kt", "class MoneyTest {\n  @Test fun adds() {}\n}\n");
    let test = found.iter().find(|t| t.kind == Kind::Test).unwrap();
    let command = |file: &Path| config(test, file, "src/test/kotlin/MoneyTest.kt").unwrap().command;
    assert_eq!(command(&kt), "gradle");
    std::fs::write(dir.path().join(ide_core::process::wrapper_file("gradlew", cfg!(windows))), "").unwrap();
    assert_eq!(command(&kt), "./gradlew");

    let module = dir.path().join("feature/billing");
    std::fs::create_dir_all(module.join("src/test/kotlin")).unwrap();
    std::fs::write(dir.path().join("settings.gradle.kts"), "").unwrap();
    std::fs::write(module.join("build.gradle.kts"), "").unwrap();
    let file = module.join("src/test/kotlin/MoneyTest.kt");
    let rel = "feature/billing/src/test/kotlin/MoneyTest.kt";
    let c = config(test, &file, rel).unwrap();
    assert_eq!(c.cwd.as_ref().unwrap().0, dir.path(), "runs where the wrapper is");
    assert_eq!(c.args[..2], [":feature:billing:test", "--tests"]);
    // Another source set's tests run with its own task, once the build script declares it.
    let it = module.join("src/integrationTest/kotlin/MoneyTest.kt");
    let it_rel = "feature/billing/src/integrationTest/kotlin/MoneyTest.kt";
    assert_eq!(config(test, &it, it_rel).unwrap().args[0], ":feature:billing:test");
    let suites = "testing { suites { register<JvmTestSuite>(\"integrationTest\") } }\n";
    std::fs::write(module.join("build.gradle.kts"), suites).unwrap();
    assert_eq!(config(test, &it, it_rel).unwrap().args[0], ":feature:billing:integrationTest");
    assert_eq!(config(test, &file, rel).unwrap().args[0], ":feature:billing:test");
    let main = find("feature/billing/src/main/kotlin/Main.kt", "package shop.billing\n\nfun main() {\n}\n");
    let c =
        config(&main[0], &module.join("src/main/kotlin/Main.kt"), "feature/billing/src/main/kotlin/Main.kt").unwrap();
    assert_eq!((c.kind.as_str(), c.command.as_str(), c.is_test), ("application", "java", false));
    assert_eq!(c.args, ["-cp", "${classpath}", "shop.billing.MainKt"]);
    assert_eq!(c.extras.module.as_deref(), Some("feature/billing"));
    let java = find("A.java", "package p;\npublic class A {\n  public static void main(String[] a) {}\n}\n");
    let c = config(&java[0], &dir.path().join("A.java"), "A.java").unwrap();
    assert_eq!(c.args[2], "p.A");

    // The build is the nearest settings file; a wrapper above it is used by its path.
    std::fs::write(module.join("settings.gradle.kts"), "").unwrap();
    let c = config(test, &file, rel).unwrap();
    assert_eq!(c.cwd.as_ref().unwrap().0, module);
    assert_eq!(c.args[0], "test");
    assert_eq!(c.command, "../../gradlew");
    let go = find("a_test.go", "package main\n\nfunc TestAdd(t *testing.T) {\n}\n");
    let go = config(&go[0], Path::new("/p/a_test.go"), "a_test.go").unwrap();
    assert_eq!(go.debug_adapter.as_deref(), Some("delve"));
}

#[test]
fn a_kotlin_file_outside_any_build_runs_with_kotlinc() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("my app/9-hello world.kt");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let rel = "my app/9-hello world.kt";
    let found = find(
        rel,
        "package a.b

fun main() {}
",
    );
    let c = config(&found[0], &file, rel).unwrap();
    assert_eq!((c.kind.as_str(), c.command.as_str()), ("kotlin-file", "java"));
    assert_eq!(c.args[2], "a.b._9_hello_worldKt");
    assert_eq!(c.cwd.as_ref().unwrap().0, file.parent().unwrap());
    assert_eq!(c.extras.before_launch.len(), 1);
    assert!(!c.detected && c.debug_adapter.is_none());

    std::fs::write(&file, "@file:JvmName(\"Tool\")\nfun main() {}\n").unwrap();
    let c = config(&found[0], &file, rel).unwrap();
    assert_eq!(c.args[2], "a.b.Tool", "JvmName keeps the package");

    let object = find("A.kt", "object App {\n    @JvmStatic\n    fun main(a: Array<String>) {}\n}\n");
    let c = config(&object[0], &dir.path().join("A.kt"), "A.kt").unwrap();
    assert_eq!(c.args[2], "App");
    assert!(c.id.ends_with(":App"));

    let java = find("A.java", "public class A {\n  public static void main(String[] a) {}\n}\n");
    assert!(config(&java[0], &dir.path().join("A.java"), "A.java").is_none());
}

#[test]
fn a_kts_script_is_one_target_unless_it_is_a_build_script() {
    let found = find("tools/run.kts", "fun main() {}\nprintln(1)\n");
    assert_eq!((found.len(), found[0].kind, found[0].name.as_str()), (1, Kind::Main, "run.kts"));
    assert!(find("build.gradle.kts", "plugins {}\n").is_empty());
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("tools/run.kts");
    let c = config(&found[0], &file, "tools/run.kts").unwrap();
    assert_eq!(
        (c.kind.as_str(), c.command.as_str(), c.args.clone()),
        ("kotlin-file", "kotlinc", vec!["-script".into(), file.to_string_lossy().into_owned()])
    );
    assert!(c.extras.before_launch.is_empty());

    std::fs::write(dir.path().join("build.gradle.kts"), "").unwrap();
    assert!(config(&found[0], &file, "tools/run.kts").is_none());
    let kt = find("src/Main.kt", "fun main() {}\n");
    let c = config(&kt[0], &dir.path().join("src/Main.kt"), "src/Main.kt").unwrap();
    assert_eq!((c.kind.as_str(), c.args[2].as_str()), ("application", "MainKt"));
}

#[test]
fn a_kotlin_main_a_build_owns_but_no_config_runs_has_no_run_entry() {
    let dir = tempfile::tempdir().unwrap();
    let kts = find("a.kts", "println(1)\n");
    let kt = find("src/A.kt", "fun main() {}\n");
    let (kts_file, kt_file) = (dir.path().join("a.kts"), dir.path().join("src/A.kt"));
    assert!(!kotlin_main_runs_nothing(&kts[0], &kts_file) && !kotlin_main_runs_nothing(&kt[0], &kt_file));
    std::fs::write(dir.path().join("settings.gradle.kts"), "").unwrap();
    assert!(kotlin_main_runs_nothing(&kts[0], &kts_file), "a script in a build");
    assert!(kotlin_main_runs_nothing(&kt[0], &kt_file), "only a settings file above it");
    std::fs::write(dir.path().join("build.gradle.kts"), "").unwrap();
    assert!(!kotlin_main_runs_nothing(&kt[0], &kt_file), "a build runs it as before");
    let c = find("a$b.kt", "fun main() {}\n");
    assert_eq!(config(&c[0], &dir.path().join("a$b.kt"), "a$b.kt").unwrap().args[2], "A_bKt");
}

#[test]
fn a_maven_module_uses_the_wrapper_of_the_build() {
    let dir = tempfile::tempdir().unwrap();
    let module = dir.path().join("billing");
    let rel = "billing/src/test/java/MoneyTest.java";
    std::fs::create_dir_all(module.join("src/test/java")).unwrap();
    std::fs::write(dir.path().join("pom.xml"), "").unwrap();
    std::fs::write(module.join("pom.xml"), "").unwrap();
    let found = find(rel, "public class MoneyTest {\n  @Test void adds() {}\n}\n");
    let test = found.iter().find(|t| t.kind == Kind::Test).unwrap();
    let file = module.join("src/test/java/MoneyTest.java");
    let command = || config(test, &file, rel).unwrap().command;
    assert_eq!(command(), "mvn");
    let script = ide_core::process::wrapper_file("mvnw", cfg!(windows));
    std::fs::write(dir.path().join(script), "").unwrap();
    assert_eq!(command(), "../mvnw");
    std::fs::write(module.join(script), "").unwrap();
    assert_eq!(command(), "./mvnw");
}

#[test]
fn go_benchmarks_and_subtests_run_only_themselves() {
    let text = "package calc\n\nimport \"testing\"\n\nfunc BenchmarkSum(b *testing.B) {}\n\nfunc TestSum(t *testing.T) {\n\tfor _, tc := range []struct{ name string }{\n\t\t{name: \"two items\"},\n\t} {\n\t\tt.Run(tc.name, func(t *testing.T) {})\n\t}\n}\n";
    let found = find("calc/sum_test.go", text);
    let args = |t: &Target| config(t, Path::new("/p/calc/sum_test.go"), "calc/sum_test.go").unwrap().args;
    assert_eq!(args(&found[0]), ["test", "-run", "^$", "-bench", "^BenchmarkSum$"]);
    assert_eq!(
        (found[2].row, args(&found[2])),
        (8, vec!["test".into(), "-run".into(), "^TestSum$/^two_items$".into()])
    );
    let c = config(&found[2], Path::new("/p/calc/sum_test.go"), "calc/sum_test.go").unwrap();
    assert_ne!(c.id, config(&found[1], Path::new("/p/calc/sum_test.go"), "calc/sum_test.go").unwrap().id);
}

#[test]
fn ruby_tests_run_through_rake_or_minitest_with_bundler_and_exact_names() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("test")).unwrap();
    std::fs::create_dir_all(root.join("lib")).unwrap();
    let text = "require_relative \"test_helper\"\n\nmodule Outer\n  class LibraryTest < Minitest::Test\n    def test_by_author\n    end\n  end\nend\n";
    let file = root.join("test/library_test.rb");
    std::fs::write(&file, text).unwrap();
    let found = find("test/library_test.rb", text);
    let pick = |kind: Kind, name: &str| found.iter().find(|t| t.kind == kind && t.name == name).unwrap().clone();
    let (test, class, module) = (
        pick(Kind::Test, "Outer::LibraryTest#test_by_author"),
        pick(Kind::Suite, "Outer::LibraryTest"),
        pick(Kind::Suite, "Outer"),
    );
    let line = |t: &Target| {
        let c = config(t, &file, "test/library_test.rb").unwrap();
        assert!(c.is_test);
        assert_eq!(c.debug_adapter.as_deref(), Some("rdbg"));
        assert_eq!(c.cwd.as_ref().unwrap().0, root);
        (c.kind, std::iter::once(c.command).chain(c.args).collect::<Vec<_>>().join(" "))
    };
    // No Gemfile, no Rakefile.
    assert_eq!(
        line(&test),
        ("ruby".into(), "ruby -Ilib -Itest test/library_test.rb --name=Outer::LibraryTest#test_by_author".into())
    );
    assert_eq!(line(&class).1, "ruby -Ilib -Itest test/library_test.rb --name=/^Outer::LibraryTest(#|::)/");
    assert_eq!(line(&module).1, "ruby -Ilib -Itest test/library_test.rb --name=/^Outer(#|::)/");
    // Bundler.
    std::fs::write(root.join("Gemfile"), "source \"https://rubygems.org\"\n").unwrap();
    assert_eq!(
        line(&test).1,
        "bundle exec ruby -Ilib -Itest test/library_test.rb --name=Outer::LibraryTest#test_by_author"
    );
    // The project's `rake test`.
    std::fs::write(root.join("Rakefile"), "require \"rake/testtask\"\nRake::TestTask.new(:test) do |t|\nend\n")
        .unwrap();
    assert_eq!(
        line(&test),
        (
            "rake".into(),
            "bundle exec rake test TEST=test/library_test.rb TESTOPTS=--name=Outer::LibraryTest#test_by_author".into()
        )
    );
    if cfg!(unix) {
        assert_eq!(
            line(&class).1,
            "bundle exec rake test TEST=test/library_test.rb TESTOPTS='--name=/^Outer::LibraryTest(#|::)/'"
        );
    }
    // A file the project does not contain finds its root from the Gemfile.
    let c = config(&test, &file, file.to_str().unwrap()).unwrap();
    assert_eq!(c.cwd.as_ref().unwrap().0, root);
    assert!(c.args.contains(&"TEST=test/library_test.rb".to_owned()), "{:?}", c.args);
    for unusual in ["price$USD", "price[1]", "a,b", "#{season}", "with spaces"] {
        let rel = format!("test/{unusual}_test.rb");
        let c = config(&test, &root.join(&rel), &rel).unwrap();
        assert_eq!(c.kind, "ruby");
        assert_eq!(c.args[4], rel);
        assert!(!c.args.iter().any(|arg| arg.starts_with("TEST=")));
    }
    // So does a project file in an app inside the project (a monorepo's backend/).
    let backend = root.join("backend");
    std::fs::create_dir_all(backend.join("test")).unwrap();
    std::fs::write(backend.join("Gemfile"), "").unwrap();
    let file = backend.join("test/library_test.rb");
    std::fs::write(&file, text).unwrap();
    let c = config(&test, &file, "backend/test/library_test.rb").unwrap();
    assert_eq!(c.cwd.as_ref().unwrap().0, backend);
    assert_eq!(c.args, ["exec", "ruby", "-Itest", "test/library_test.rb", "--name=Outer::LibraryTest#test_by_author"]);
}

#[test]
fn a_rake_test_task_is_recognised_with_or_without_its_name() {
    for line in [
        "Rake::TestTask.new do |t|",
        "Rake::TestTask.new { |t| t.libs << \"test\" }",
        "Rake::TestTask.new(:test) do |t|",
        "Rake::TestTask.new :test do |t|",
        "Rake::TestTask.new(\"test\")",
        "Rake::TestTask.new(test: :prepare) do |t|",
        "Rake::TestTask.new(:test => [:prepare])",
        "Rake::TestTask.new(name: :test)",
    ] {
        assert!(declares_rake_test(line), "{line}");
    }
    for line in ["Rake::TestTask.new(:integration) do |t|", "Rake::TestTask.new(\"spec\")", "task :test"] {
        assert!(!declares_rake_test(line), "{line}");
    }
}

#[test]
fn a_ruby_script_with_a_shebang_runs_through_bundler() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("bin")).unwrap();
    std::fs::write(root.join("Gemfile"), "").unwrap();
    let text = "#!/usr/bin/env ruby\n# frozen_string_literal: true\nputs 1\n";
    assert!(has_language(Path::new("bin/shelf")) && !has_language(Path::new("LICENSE")));
    let found = find("bin/shelf", text);
    assert_eq!(summary(&found), [(0, Kind::Main, String::new())]);
    let c = config(&found[0], &root.join("bin/shelf"), "bin/shelf").unwrap();
    assert_eq!((c.kind.as_str(), c.command.as_str(), c.is_test), ("ruby", "bundle", false));
    assert_eq!(c.args, ["exec", "ruby", "bin/shelf"]);
    assert_eq!(c.debug_adapter.as_deref(), Some("rdbg"));
    assert!(find("lib/a.rb", "class A\nend\n").is_empty());
    assert!(find("bin/tool", "#!/bin/sh\necho\n").is_empty());
    assert_eq!(find("tools/report.rb", "#!/usr/bin/ruby -w\n").len(), 1);
}

#[test]
fn rake_tasks_run_by_their_full_names_through_bundler() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("lib/tasks")).unwrap();
    std::fs::write(root.join("Gemfile"), "").unwrap();
    std::fs::write(root.join("Rakefile"), "").unwrap();
    let rakefile = "require \"rake/testtask\"\n\nRake::TestTask.new(:test) do |t|\n  t.libs << \"test\"\nend\n\n# task :commented\ndesc \"Print the report\"\ntask :report do\n  ruby \"bin/shelf\"\nend\n\ntask default: :test\n";
    assert!(has_language(Path::new("Rakefile")) && has_language(Path::new("lib/tasks/db.rake")));
    let found = find("Rakefile", rakefile);
    let names: Vec<(u32, &str)> = found.iter().map(|t| (t.row, t.name.as_str())).collect();
    assert_eq!(names, [(2, "test"), (8, "report"), (12, "default")]);
    assert_eq!((label(&found[1]), title(&found[1])), ("report".to_owned(), "Run 'rake report'".to_owned()));
    let c = config(&found[1], &root.join("Rakefile"), "Rakefile").unwrap();
    assert_eq!((c.kind.as_str(), c.command.as_str(), c.is_test), ("rake", "bundle", false));
    assert_eq!(c.args, ["exec", "rake", "report"]);
    assert_eq!(c.debug_adapter.as_deref(), Some("rdbg"));
    assert!(config(&found[0], &root.join("Rakefile"), "Rakefile").unwrap().is_test);

    let db = "namespace :db do\n  desc \"Seed\"\n  task seed: :environment do\n    puts 1\n  end\n\n  namespace \"cache\" do\n    task(:clear)\n  end\nend\n\ntask \"stats\"\n";
    let found = find("lib/tasks/db.rake", db);
    let names: Vec<(u32, &str)> = found.iter().map(|t| (t.row, t.name.as_str())).collect();
    assert_eq!(names, [(2, "db:seed"), (7, "db:cache:clear"), (11, "stats")]);
    let file = root.join("lib/tasks/db.rake");
    let c = config(&found[1], &file, &file.to_string_lossy()).unwrap();
    assert_eq!(c.args, ["exec", "rake", "db:cache:clear"]);
    assert_eq!(c.cwd.map(|c| c.to_path_buf()), Some(root.to_path_buf()), "from the project, found by its markers");
}

#[test]
fn rspec_groups_and_examples_are_named_as_rspec_names_them() {
    let text = r##"# frozen_string_literal: true

require "spec_helper"

RSpec.describe Shelf::Book do
  subject(:book) { described_class.new("  Dune ", "Frank Herbert", 1965) }

  it "strips the title" do
    expect(book.title).to eq("Dune")
  end

  describe "#classic?" do
    it 'is true after fifty years' do
    end

    it("is false for a new book") { expect(1).to eq(1) }
  end

  context "when \"quoted\"", :slow do
    xit "is pending" do
    end
    it { is_expected.to be_a(Shelf::Book) }
  end

  describe Shelf::Library, "with books" do
    specify "counts" do
    end
  end
end
"##;
    let found = find("spec/book_spec.rb", text);
    let got: Vec<(u32, Kind, String)> = found.iter().map(|t| (t.row, t.kind, t.name.clone())).collect();
    assert_eq!(
        got,
        [
            (4, Kind::Suite, "Shelf::Book".into()),
            (7, Kind::Test, "Shelf::Book strips the title".into()),
            (11, Kind::Suite, "Shelf::Book#classic?".into()),
            (12, Kind::Test, "Shelf::Book#classic? is true after fifty years".into()),
            (15, Kind::Test, "Shelf::Book#classic? is false for a new book".into()),
            (18, Kind::Suite, "Shelf::Book when \"quoted\"".into()),
            (19, Kind::Test, "Shelf::Book when \"quoted\" is pending".into()),
            (21, Kind::Test, "Shelf::Book when \"quoted\" example at line 22".into()),
            (24, Kind::Suite, "Shelf::Book Shelf::Library with books".into()),
            (25, Kind::Test, "Shelf::Book Shelf::Library with books counts".into()),
        ]
    );
    assert_eq!(found[3].path, ["Shelf::Book", "#classic?", "is true after fifty years"]);

    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("spec")).unwrap();
    std::fs::write(dir.path().join("Gemfile"), "").unwrap();
    let c = config(&found[3], &dir.path().join("spec/book_spec.rb"), "spec/book_spec.rb").unwrap();
    assert_eq!((c.kind.as_str(), c.command.as_str(), c.is_test), ("rspec", "bundle", true));
    assert_eq!(c.args, ["exec", "rspec", "spec/book_spec.rb:13"]);
    assert_eq!(c.debug_adapter.as_deref(), Some("rdbg"));
}

fn cmake_target(id: &str, runner: Option<&str>, sources: &[&str]) -> RunConfig {
    let mut extras = ide_run::RunExtras { test_runner: runner.map(Into::into), ..Default::default() };
    extras.params.insert("cmakeSources".into(), sources.join("\n"));
    RunConfig {
        id: id.into(),
        name: id.rsplit(':').next().unwrap_or(id).into(),
        kind: "cmake-application".into(),
        command: format!("/p/build/{id}"),
        args: vec!["--verbose".into()],
        cwd: None,
        env: Default::default(),
        detected: true,
        is_test: runner.is_some(),
        debug_adapter: Some("lldb-dap".into()),
        allow_parallel: false,
        extras,
    }
}

#[test]
fn c_and_cpp_find_main_and_the_tests_of_each_framework() {
    let text = "#include <gtest/gtest.h>\n\nint main(int argc, char** argv) {}\nvoid  main ()\nint mainly() {}\nstatic int main_(void);\nTEST(Math, Adds) {}\nTEST_F(Fix, Works) {}\nTEST_CASE(\"a, b\", \"[x]\") {}\n";
    let found = find("/p/src/t.cpp", text);
    let rows: Vec<(u32, Kind, String)> = found.iter().map(|t| (t.row, t.kind, t.name.clone())).collect();
    assert_eq!(
        rows,
        [
            (2, Kind::Main, "main".into()),
            (3, Kind::Main, "main".into()),
            (6, Kind::Test, "Math.Adds".into()),
            (7, Kind::Test, "Fix.Works".into()),
            (8, Kind::Test, "a, b".into())
        ]
    );
    assert_eq!(found[2].path, ["Math", "Adds"]);
    assert_eq!(find("/p/a.c", "int main(void) {}\n").len(), 1);
    assert!(has_language(Path::new("/p/a.cc")) && !has_language(Path::new("/p/a.h")));
    // C / C++ targets run through the CMake target that builds the file, never on their own.
    assert!(config(&found[0], Path::new("/p/src/t.cpp"), "src/t.cpp").is_none());
}

#[test]
fn a_cpp_target_runs_its_cmake_target_and_a_test_adds_its_filter() {
    let configs = [
        cmake_target("cmake:app", None, &["/p/src/main.cpp", "/p/src/shapes.cpp"]),
        cmake_target("cmake:gt", Some("gtest"), &["/p/tests/gt.cpp", "/p/src/shapes.cpp"]),
        cmake_target("cmake:ct", Some("catch2"), &["/p/tests/ct.cpp"]),
    ];
    let main = find("/p/src/main.cpp", "int main() {}\n").remove(0);
    let run = native_config(&main, Path::new("/p/src/main.cpp"), "src/main.cpp", "", &configs).unwrap();
    assert_eq!((run.id.as_str(), run.args.as_slice()), ("cmake:app", &["--verbose".to_owned()][..]));
    assert!(native_owner(Kind::Main, Path::new("/p/src/other.cpp"), &configs).is_none());

    let line = "TEST_P(Param, Works) {";
    let test = find("/p/tests/gt.cpp", line).remove(0);
    let run = native_config(&test, Path::new("/p/tests/gt.cpp"), "tests/gt.cpp", line, &configs).unwrap();
    assert_eq!(run.args, ["--verbose", "--gtest_filter=*Param.Works/*"]);
    assert_eq!(
        (run.id.as_str(), run.name.as_str()),
        ("context:target:cmake:gt:tests/gt.cpp:Param/Works", "Param.Works")
    );
    assert!(run.is_test && run.detected && run.command == "/p/build/cmake:gt");

    let line = "TEST_CASE(\"adds, with [brackets]\") {";
    let test = find("/p/tests/ct.cpp", line).remove(0);
    let run = native_config(&test, Path::new("/p/tests/ct.cpp"), "tests/ct.cpp", line, &configs).unwrap();
    assert_eq!(run.args.last().unwrap(), "adds\\, with \\[brackets\\]");
    // A test declared in a file no test executable builds has nothing to run.
    assert!(native_owner(Kind::Test, Path::new("/p/src/main.cpp"), &configs).is_none());
}

#[test]
fn a_javascript_program_runs_with_node_from_its_package() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for (path, text) in [
        ("package.json", "{}"),
        ("src/main.js", ""),
        ("tools/package.json", "{}"),
        ("tools/bin/gen.mjs", ""),
        ("loose/a.cjs", ""),
    ] {
        std::fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
        std::fs::write(root.join(path), text).unwrap();
    }
    let run = |rel: &str| {
        let t = script_in(rel, "console.log(1)\n").unwrap();
        assert_eq!((t.kind, title(&t)), (Kind::Main, format!("Run '{}'", rel.rsplit('/').next().unwrap())));
        let c = config(&t, &root.join(rel), rel).unwrap();
        let cwd = c.cwd.as_ref().unwrap().0.strip_prefix(root).unwrap().to_string_lossy().into_owned();
        (c.kind, c.command, c.args, cwd, c.debug_adapter, c.is_test)
    };
    let node = |args: &str, cwd: &str| {
        ("node".into(), "node".into(), vec![args.to_owned()], cwd.to_owned(), Some("js-debug".into()), false)
    };
    assert_eq!(run("src/main.js"), node("src/main.js", ""));
    assert_eq!(run("tools/bin/gen.mjs"), node("bin/gen.mjs", "tools"));
    // Without a package of its own the nearest one above it: the project's.
    assert_eq!(run("loose/a.cjs"), node("loose/a.cjs", ""));

    // A test file runs its tests, a JSX file is not run as a program.
    assert_eq!(find("src/a.test.js", "describe('a', () => {});\n")[0].kind, Kind::Suite);
    assert!(script("src/a.test.js").is_none() && script("src/A.jsx").is_none());
}

#[test]
fn package_json_scripts_are_found_on_their_lines() {
    let text = "{\n  \"name\": \"x\",\n  \"config\": { \"scripts\": { \"no\": 1 } },\n  \"scripts\": {\n    \"build\": \"tsc\",\n    \"te\\\"st\": \"jest --x \\\"{\\\"\",\n    \"start:dev\": \"node a.js\"\n  },\n  \"files\": [\"a\", {\"b\": 1}]\n}\n";
    assert_eq!(package_scripts(text), [(4, "build".to_owned()), (5, "te\"st".to_owned()), (6, "start:dev".to_owned())]);
    let found = find("web/package.json", text);
    assert_eq!(
        found.iter().map(|t| (t.row, t.kind, title(t))).collect::<Vec<_>>()[0],
        (4, Kind::Script, "Run 'build'".into())
    );
    assert!(has_language(Path::new("/p/web/package.json")));
    assert!(package_scripts("{\"scripts\": 1, \"a\": {\"b\": 2}}").is_empty());
}

#[test]
fn a_script_runs_as_the_configuration_detection_lists() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for (path, text) in [
        ("package.json", r#"{"name": "top", "scripts": {"build": "tsc", "test": "jest"}, "packageManager": "pnpm@9"}"#),
        ("pnpm-workspace.yaml", "packages:\n  - 'packages/*'\n"),
        ("packages/ui/package.json", r#"{"name": "@acme/ui", "scripts": {"dev": "vite"}}"#),
        ("tools/gen/package.json", r#"{"scripts": {"gen": "node gen.js"}}"#),
    ] {
        std::fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
        std::fs::write(root.join(path), text).unwrap();
    }
    let detected = ide_run::detect(root);
    for (rel, script) in
        [("package.json", "test"), ("packages/ui/package.json", "dev"), ("tools/gen/package.json", "gen")]
    {
        let text = std::fs::read_to_string(root.join(rel)).unwrap();
        let target = find(rel, &text).into_iter().find(|t| t.name == script).unwrap();
        let c = config(&target, &root.join(rel), rel).unwrap();
        let listed = detected
            .iter()
            .find(|d| d.id == c.id)
            .unwrap_or_else(|| panic!("{} not among {:?}", c.id, detected.iter().map(|d| &d.id).collect::<Vec<_>>()));
        assert_eq!((&c.command, &c.args, &c.cwd, &c.name), (&listed.command, &listed.args, &listed.cwd, &listed.name));
    }
}

#[test]
fn a_javascript_test_runs_with_its_packages_runner_and_name_filter() {
    let dir = tempfile::tempdir().unwrap();
    let files = [
        ("unit/package.json", r#"{"scripts": {"test": "node --test"}}"#),
        ("unit/test/a.js", "describe('inventory', () => {\n  it('ships %s', () => {});\n});\n"),
        ("specs/package.json", r#"{"devDependencies": {"mocha": "^10"}}"#),
        ("specs/test/b.spec.js", "describe('pricing', () => {\n  it('adds (tax)', () => {});\n});\n"),
        ("cart/package.json", r#"{"scripts": {"test": "jasmine"}}"#),
        ("cart/spec/cartSpec.js", "describe('cart', () => {\n  it('totals', () => {});\n});\n"),
        ("own/package.json", r#"{"devDependencies": {"jest": "^30"}}"#),
        ("own/test/c.test.js", "import { test } from 'node:test';\ntest('alone', () => {});\n"),
        ("web/package.json", r#"{"devDependencies": {"jest": "^30"}}"#),
        ("web/test/helper.js", "export const x = 1;\n"),
        ("site/package.json", r#"{"name": "site"}"#),
        ("site/vite.config.js", "export default {\n  test: { environment: 'node' },\n};\n"),
        ("site/test/home.test.js", "describe('home', () => {\n  it('renders', () => {});\n});\n"),
    ];
    for (rel, text) in files {
        let path = dir.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let run = |rel: &str, row: usize| {
        let text = std::fs::read_to_string(dir.path().join(rel)).unwrap();
        let found = find(rel, &text);
        config(&found[row], &dir.path().join(rel), rel).unwrap()
    };

    let node = run("unit/test/a.js", 1);
    assert_eq!((node.command.as_str(), node.args.clone()), ("node", vec!["--test".to_owned(), "test/a.js".into()]));
    assert_eq!(node.cwd.as_ref().unwrap().0, dir.path().join("unit"));
    assert_eq!(node.env["NODE_OPTIONS"], r#"--test-name-pattern="^inventory ships .*$""#);
    assert_eq!(node.extras.test_runner.as_deref(), Some("node-test"));
    let suite = run("unit/test/a.js", 0);
    assert_eq!(suite.env["NODE_OPTIONS"], r#"--test-name-pattern="^inventory""#);

    let mocha = run("specs/test/b.spec.js", 1);
    assert_eq!(mocha.command, "npx");
    assert_eq!(mocha.args, ["mocha", "test/b.spec.js", "--grep", r"^pricing adds \(tax\)$"]);
    let jasmine = run("cart/spec/cartSpec.js", 1);
    assert_eq!(
        (jasmine.command.as_str(), jasmine.args.clone()),
        ("npx", vec!["jasmine".to_owned(), "spec/cartSpec.js".into(), "--filter=^cart totals$".into()])
    );
    assert_eq!(run("own/test/c.test.js", 0).command, "node", "the file's own node:test import wins");
    assert!(find("web/test/helper.js", "export const x = 1;\n").is_empty(), "no test calls, no icons");

    // A Vite configuration with a `test` section configures Vitest, installed or not.
    let vitest = run("site/test/home.test.js", 1);
    assert_eq!(vitest.command, "npx");
    assert_eq!(vitest.args, ["vitest", "run", "test/home.test.js", "-t", "^home (?:> )?renders$"]);
    assert_eq!(vitest.extras.test_runner.as_deref(), Some("vitest"));
    assert_eq!(crate::testing::testtree::framework_of(&vitest), Some(crate::testing::testtree::Framework::Js));
    assert_eq!(crate::testing::testtree::framework_of(&mocha), Some(crate::testing::testtree::Framework::Mocha));
}

#[test]
fn the_run_point_at_a_line_is_the_innermost_declaration_around_it() {
    let text = "package acme;\nimport org.junit.jupiter.api.Test;\nclass CartTest {\n  @Test\n  void adds() {\n    // }\n    go();\n  }\n\n  int helper;\n}\n";
    let rel = "src/test/java/acme/CartTest.java";
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("pom.xml"), "<project/>").unwrap();
    let file = &dir.path().join(rel);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
    let names = |at| run_points(file, rel, text, at).into_iter().map(|p| (p.row, p.name)).collect::<Vec<_>>();
    let (class, method) = ((2, "CartTest".to_owned()), (4, "CartTest.adds".to_owned()));
    assert_eq!(names(None), [class.clone(), method.clone()]);
    for row in [3, 4, 6, 7] {
        assert_eq!(names(Some(row)), std::slice::from_ref(&method), "row {row}");
    }
    assert_eq!(names(Some(9)), [class]);
    assert_eq!(names(Some(0)), []);
}

#[test]
fn tests_in_a_browser_run_with_their_own_runner() {
    use crate::testing::testtree::{Framework, framework_of};
    let dir = tempfile::tempdir().unwrap();
    let suite = "test.describe('cart', () => {\n  test('adds (1)', async ({ page }) => {});\n});\n";
    let imported = format!("import {{ test }} from '@playwright/test';\n{suite}");
    let files = [
        // Unit tests run with Vitest beside both.
        ("package.json", r#"{"scripts": {"test": "vitest"}, "devDependencies": {"vitest": "^4", "cypress": "^16"}}"#),
        ("playwright.config.ts", "export default defineConfig({ testDir: './e2e' });\n"),
        ("e2e/cart.spec.ts", imported.as_str()),
        ("e2e/own.spec.ts", suite),
        ("src/cart.test.ts", "test('adds', () => {});\n"),
        ("cypress.config.ts", "export default defineConfig({\n  e2e: {},\n  component: { devServer },\n});\n"),
        ("cypress/e2e/cart.cy.ts", "describe('cart', () => {\n  it('adds', () => {});\n});\n"),
        ("src/Cart.cy.tsx", "describe('cart', () => {\n  it('adds', () => {});\n});\n"),
        ("tools/a.test.ts", "import { test } from \"bun:test\";\ntest('a', () => {});\n"),
    ];
    for (rel, text) in files {
        let path = dir.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let run = |rel: &str, at: usize| {
        let text = std::fs::read_to_string(dir.path().join(rel)).unwrap();
        config(&find(rel, &text)[at], &dir.path().join(rel), rel).unwrap()
    };
    let test = run("e2e/cart.spec.ts", 1);
    assert_eq!(test.args, ["playwright", "test", "e2e/cart.spec.ts", "-g", r" cart adds \(1\)( @.*)?$"]);
    assert_eq!((framework_of(&test), test.debug_adapter.as_deref()), (Some(Framework::Playwright), Some("js-debug")));
    assert_eq!(run("e2e/cart.spec.ts", 0).args[4], " cart ");
    assert_eq!(run("e2e/own.spec.ts", 1).args[0], "playwright", "the folder of its configuration");
    assert_eq!(run("src/cart.test.ts", 0).args[0], "vitest");

    let spec = run("cypress/e2e/cart.cy.ts", 1);
    assert_eq!(spec.args, ["cypress", "run", "--spec", "cypress/e2e/cart.cy.ts"]);
    assert_eq!((framework_of(&spec), spec.debug_adapter.as_deref()), (Some(Framework::Cypress), None));
    assert_eq!(run("src/Cart.cy.tsx", 1).args[3..], ["src/Cart.cy.tsx", "--component"]);
    let bun = run("tools/a.test.ts", 0);
    assert_eq!(
        (bun.command.as_str(), bun.args),
        ("bun", vec!["test".into(), "./tools/a.test.ts".into(), "-t".into(), "^a$".into()])
    );
}

#[test]
fn test_scripts_name_their_runner() {
    assert_eq!(script_runner("playwright test --ui"), Some(JsTestRunner::Playwright));
    assert_eq!(script_runner("playwright install && cypress open"), None);
    assert_eq!(script_runner("cypress run"), Some(JsTestRunner::Cypress));
    assert_eq!(script_runner("node --test --test-concurrency=1"), Some(JsTestRunner::NodeTest));
    assert_eq!(script_runner("node server.js --test"), None, "an argument of the program");
    assert_eq!(script_runner("tsc && mocha 'test/**/*.js'"), Some(JsTestRunner::Mocha));
    assert_eq!(script_runner("./node_modules/.bin/jasmine"), Some(JsTestRunner::Jasmine));
    assert_eq!(script_runner("vitest run"), Some(JsTestRunner::Vitest));
    assert_eq!(script_runner("cross-env CI=1 jest --ci"), Some(JsTestRunner::Jest));
    assert_eq!(script_runner("echo jest"), None);
    assert_eq!(script_runner("vitest run > out"), Some(JsTestRunner::Vitest));
}
