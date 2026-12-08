//! Swift packages: the gutter targets of a Swift file and the `swift run` / `swift test` lines they run,
//! as the web version finds them (`features/run/targets.ts` `swiftTargets`, `producers.ts` `swiftTest`).

use crate::targets::{Kind, Target};
use ide_run::RunConfig;
use regex::Regex;
use std::path::{Path, PathBuf};

/// The folder of the `Package.swift` a file at `rel` (relative to the project) belongs to, as a
/// relative path (`""` for the project folder), and the target folder name: `Sources/<target>/…` or
/// `Tests/<target>/…`, SwiftPM's layout.
pub fn package_of(rel: &str) -> Option<(String, String, bool)> {
    let parts: Vec<&str> = rel.split('/').collect();
    let at = parts.iter().rposition(|p| *p == "Sources" || *p == "Tests")?;
    if parts.len() < at + 3 {
        return None;
    }
    Some((parts[..at].join("/"), parts[at + 1].to_owned(), parts[at] == "Tests"))
}

/// Blanks string literals and drops a line comment, so braces and attributes inside them do not count.
fn code(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let (mut quoted, mut escaped) = (false, false);
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if quoted {
            match (escaped, c) {
                (true, _) => escaped = false,
                (false, '\\') => escaped = true,
                (false, '"') => {
                    quoted = false;
                    out.push('"');
                }
                _ => {}
            }
            continue;
        }
        match c {
            '"' => {
                quoted = true;
                out.push('"');
            }
            '/' if chars.peek() == Some(&'/') => break,
            c => out.push(c),
        }
    }
    out
}

fn word_at(s: &str, word: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    s.match_indices(word).map(|(i, _)| i).find(|&i| {
        let before = i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_' || bytes[i - 1] == b'@');
        let end = i + word.len();
        let after = end >= bytes.len() || !(bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_');
        before && after
    })
}

fn ident(rest: &str) -> Option<&str> {
    let rest = rest.trim_start().trim_start_matches('`');
    let end = rest.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(rest.len());
    (end > 0).then(|| &rest[..end])
}

/// A type declaration on the line: (keyword, name, what follows the name).
fn type_decl(line: &str) -> Option<(&'static str, String, String)> {
    for kw in ["class", "struct", "actor", "enum", "extension"] {
        let Some(i) = word_at(line, kw) else { continue };
        let rest = &line[i + kw.len()..];
        let Some(name) = ident(rest) else { continue };
        if matches!(name, "func" | "var" | "let" | "subscript") {
            continue;
        }
        let after = rest.trim_start().trim_start_matches('`')[name.len()..].to_owned();
        return Some((kw, name.to_owned(), after));
    }
    None
}

/// Swift tests: `func test…()` methods of `XCTestCase` subclasses, Swift Testing `@Test` functions (free or
/// in a type), and the types holding them or marked `@Suite`; a `@main` type and the top of a `main.swift`
/// run the executable. A test's path is its enclosing types and the function (`[TallySuite, addsPrices]`),
/// as `swift test --filter` and the results name them.
pub fn targets(text: &str, rel: &str) -> Vec<Target> {
    let mut out = Vec::new();
    let Some((_, target, in_tests)) = package_of(rel) else { return out };
    if !in_tests {
        let file = rel.rsplit('/').next().unwrap_or(rel);
        if file == "main.swift" {
            let row = text.lines().position(|l| {
                let t = l.trim();
                !t.is_empty() && !t.starts_with("//") && !t.starts_with("import ")
            });
            out.push(Target { row: row.unwrap_or(0) as u32, kind: Kind::Main, name: target, path: Vec::new() });
            return out;
        }
        let mut main = false;
        for (row, raw) in text.lines().enumerate() {
            let line = code(raw);
            if word_at(&line, "@main").is_some() || line.trim_start().starts_with("@main") {
                main = true;
            }
            if main && type_decl(&line).is_some() {
                out.push(Target { row: row as u32, kind: Kind::Main, name: target, path: Vec::new() });
                break;
            }
        }
        return out;
    }
    let imports = text.lines().any(|l| {
        let t = l.trim_start();
        let t = t.strip_prefix("@testable ").unwrap_or(t);
        t.strip_prefix("import ").is_some_and(|m| matches!(m.trim(), "XCTest" | "Testing"))
    });
    if !imports {
        return out;
    }
    struct Open {
        name: String,
        depth: i32,
        row: u32,
        xctest: bool,
        suite: bool,
        tests: u32,
    }
    let mut types: Vec<Open> = Vec::new();
    let (mut depth, mut test_attr, mut suite_attr) = (0i32, false, false);
    for (row, raw) in text.lines().enumerate() {
        let line = code(raw);
        let row = row as u32;
        if line.contains("@Test") && word_at(&line.replace('@', " "), "Test").is_some() {
            test_attr = true;
        }
        if line.contains("@Suite") {
            suite_attr = true;
        }
        let func = word_at(&line, "func").and_then(|i| {
            let rest = &line[i + 4..];
            let name = ident(rest)?;
            let after = rest.trim_start().trim_start_matches('`')[name.len()..].trim_start();
            after.starts_with('(').then(|| (name.to_owned(), after.starts_with("()") || after.starts_with("( )")))
        });
        if let Some((kw, name, after)) = type_decl(&line).filter(|_| func.is_none() || !line.contains("func ")) {
            let xctest =
                kw == "class" && after.trim_start().starts_with(':') && word_at(&after, "XCTestCase").is_some();
            types.push(Open { name, depth, row, xctest, suite: suite_attr, tests: 0 });
            test_attr = false;
            suite_attr = false;
        } else if let Some((name, no_args)) = func {
            let owner = types.last();
            let direct = owner.map_or(depth == 0, |o| depth == o.depth + 1);
            let xctest = owner.is_some_and(|o| o.xctest) && direct && name.starts_with("test") && no_args;
            if direct && (test_attr || xctest) {
                let mut path: Vec<String> = types.iter().map(|t| t.name.clone()).collect();
                path.push(name);
                out.push(Target { row, kind: Kind::Test, name: path.join("."), path });
                types.iter_mut().for_each(|t| t.tests += 1);
            }
            test_attr = false;
            suite_attr = false;
        }
        for c in line.chars() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if let Some(t) = types.pop_if(|t| depth == t.depth) {
                        if t.tests > 0 || t.suite {
                            let mut path: Vec<String> = types.iter().map(|o| o.name.clone()).collect();
                            path.push(t.name);
                            out.push(Target { row: t.row, kind: Kind::Suite, name: path.join("."), path });
                        }
                    }
                }
                _ => {}
            }
        }
    }
    out.sort_by_key(|t| t.row);
    out
}

/// The `swift test --filter` expression of a test or suite path: a regular expression over
/// `Module.Type/test()` (XCTest on Linux: `Type/test`), anchored at the dot after the module.
pub fn filter(path: &[String]) -> String {
    let parts: Vec<String> = path.iter().map(|p| regex::escape(p.trim_end_matches("()"))).collect();
    format!(r"\.{}\b", parts.join("/"))
}

/// The executable products of a manifest whose targets include `target`; a target no product names
/// builds a product of its own name.
fn product_of(manifest: &str, target: &str) -> String {
    let quoted = format!("\"{target}\"");
    for (i, _) in manifest.match_indices(".executable(") {
        let body = &manifest[i..];
        let body = &body[..body.find(')').unwrap_or(body.len())];
        let Some(targets) = body.split_once("targets:").map(|(_, t)| t) else { continue };
        if targets.contains(&quoted)
            && let Some(name) = body.split_once("name:").and_then(|(_, n)| n.split('"').nth(1))
        {
            return name.to_owned();
        }
    }
    target.to_owned()
}

/// The configuration that runs `target` of the Swift file `file` (`rel` inside the project).
pub fn config(target: &Target, file: &Path, rel: &str) -> Option<RunConfig> {
    let (package, module, _) = package_of(rel)?;
    let depth = rel.split('/').count() - package.split('/').filter(|p| !p.is_empty()).count();
    let dir: PathBuf = file.ancestors().nth(depth)?.to_path_buf();
    if !dir.join("Package.swift").is_file() {
        return None;
    }
    let mut extras = ide_run::RunExtras::default();
    let (name, args, test, id) = match target.kind {
        Kind::Main => {
            // As the detected `swift run` configurations: built first, then run (and debugged) without a build.
            let manifest = std::fs::read_to_string(dir.join("Package.swift")).unwrap_or_default();
            let product = product_of(&manifest, &module);
            extras.before_launch.push(ide_run::BeforeLaunchTask {
                kind: "command".into(),
                target: format!("swift build --product {product}"),
                ..Default::default()
            });
            extras.params.insert("product".into(), product.clone());
            (
                format!("Run {product}"),
                vec!["run".to_owned(), "--skip-build".to_owned(), product.clone()],
                false,
                format!("swiftpm:gutter:run:{package}:{product}"),
            )
        }
        _ => {
            // What Debug launches: the XCTest selection `Module.Class/method`, or Swift Testing's filter.
            let text = std::fs::read_to_string(file).unwrap_or_default();
            let xctest = target.path.first().is_some_and(|class| {
                let decl = Regex::new(&format!(r"\bclass\s+{}\s*:[^{{]*\bXCTestCase\b", regex::escape(class)));
                decl.is_ok_and(|d| d.is_match(&text))
            });
            if xctest {
                extras.params.insert(TEST_LIBRARY.into(), "xctest".into());
                extras.params.insert(XCTEST.into(), format!("{module}.{}", target.path.join("/")));
            } else {
                extras.params.insert(TEST_LIBRARY.into(), "swift-testing".into());
            }
            (
                format!("Test {}", target.name),
                vec!["test".to_owned(), "--filter".to_owned(), filter(&target.path)],
                true,
                format!("swiftpm:gutter:test:{package}:{module}.{}", target.path.join("/")),
            )
        }
    };
    Some(RunConfig {
        id,
        name,
        kind: "swiftpm".into(),
        command: "swift".into(),
        args,
        cwd: Some(dir.into()),
        env: Default::default(),
        detected: false,
        is_test: test,
        debug_adapter: Some("lldb-dap".into()),
        allow_parallel: false,
        extras,
    })
}

/// The test library a `swift test` configuration debugs (`xctest` or `swift-testing`), and the XCTest selection.
const TEST_LIBRARY: &str = "swiftTestLibrary";
const XCTEST: &str = "swiftXCTest";
#[cfg(test)]
mod tests {
    use super::*;

    const SWIFT_TESTS: &str = include_str!("../../../fixtures/swiftpm-app/Tests/TallyTests/TallySwiftTests.swift");
    const XC_TESTS: &str = include_str!("../../../fixtures/swiftpm-app/Tests/TallyTests/TallyXCTests.swift");

    fn summary(t: &[Target]) -> Vec<(u32, Kind, String)> {
        t.iter().map(|t| (t.row, t.kind, t.path.join("/"))).collect()
    }

    #[test]
    fn swift_testing_functions_their_suite_and_free_tests() {
        let found = targets(SWIFT_TESTS, "Tests/TallyTests/TallySwiftTests.swift");
        assert_eq!(
            summary(&found),
            [
                (4, Kind::Suite, "TallySuite".into()),
                (5, Kind::Test, "TallySuite/addsPrices".into()),
                (10, Kind::Test, "TallySuite/singlePrice".into()),
                (16, Kind::Test, "TallySuite/deliberatelyFails".into()),
                (21, Kind::Test, "freeFunctionTest".into()),
            ]
        );
    }

    #[test]
    fn xctest_methods_without_arguments_of_an_xctestcase_subclass() {
        let found = targets(XC_TESTS, "Tests/TallyTests/TallyXCTests.swift");
        assert_eq!(
            summary(&found),
            [
                (3, Kind::Suite, "TallyXCTests".into()),
                (4, Kind::Test, "TallyXCTests/testTotalOfNothingIsZero".into()),
                (8, Kind::Test, "TallyXCTests/testTotalAddsPrices".into()),
                (13, Kind::Test, "TallyXCTests/testDeliberatelyFails".into()),
            ]
        );
        let helper = "import XCTest\nclass Base: XCTestCase {\n    func testWith(_ x: Int) {}\n    func helper() {}\n    let s = \"class Fake: XCTestCase {\"\n}\n";
        assert!(targets(helper, "Tests/T/A.swift").is_empty());
        assert!(targets(XC_TESTS, "Sources/Tally/A.swift").is_empty(), "tests only in a test target");
        assert!(targets("@Test func a() {}\n", "Tests/T/A.swift").is_empty(), "no testing import");
    }

    #[test]
    fn nested_types_and_extensions_name_the_path() {
        let text = "import Testing\n\nextension Outer {\n    @Suite(\"Inner\") struct Inner {\n        @Test(arguments: [1, 2]) func each(n: Int) {}\n    }\n}\n";
        let found = targets(text, "Pkg/Tests/T/A.swift");
        assert_eq!(
            summary(&found),
            [
                (2, Kind::Suite, "Outer".into()),
                (3, Kind::Suite, "Outer/Inner".into()),
                (4, Kind::Test, "Outer/Inner/each".into())
            ]
        );
    }

    #[test]
    fn an_executable_runs_from_main_swift_or_its_main_type() {
        let main = targets("import Foundation\n\nprint(\"hi\")\n", "Sources/greet/main.swift");
        assert_eq!(summary(&main), [(2, Kind::Main, "".into())]);
        assert_eq!(main[0].name, "greet");
        let app =
            targets("import ArgumentParser\n\n@main\nstruct Tool: ParsableCommand {\n}\n", "Sources/Tool/Tool.swift");
        assert_eq!(summary(&app), [(3, Kind::Main, "".into())]);
        assert!(targets("struct Plain {}\n", "Sources/Lib/Plain.swift").is_empty());
    }

    #[test]
    fn filters_match_what_swift_test_names() {
        let re = |p: &[&str]| regex::Regex::new(&filter(&p.iter().map(|s| s.to_string()).collect::<Vec<_>>())).unwrap();
        assert!(re(&["TallySuite", "addsPrices"]).is_match("TallyTests.TallySuite/addsPrices()"));
        assert!(!re(&["TallySuite", "adds"]).is_match("TallyTests.TallySuite/addsPrices()"));
        assert!(re(&["TallyXCTests", "testTotalAddsPrices"]).is_match("TallyTests.TallyXCTests/testTotalAddsPrices"));
        assert!(re(&["TallySuite"]).is_match("TallyTests.TallySuite/singlePrice()"));
        assert!(re(&["freeFunctionTest"]).is_match("TallyTests.freeFunctionTest()"));
    }

    #[test]
    fn a_target_runs_in_its_package_folder() {
        let dir = tempfile::tempdir().unwrap();
        let pkg = dir.path().join("tools/pkg");
        std::fs::create_dir_all(pkg.join("Tests/AppTests")).unwrap();
        std::fs::write(
            pkg.join("Package.swift"),
            "let package = Package(name: \"P\", products: [.executable(name: \"app\", targets: [\"App\"])], targets: [])\n",
        )
        .unwrap();
        let rel = "tools/pkg/Tests/AppTests/A.swift";
        let found = targets("import XCTest\nfinal class ATests: XCTestCase {\n    func testA() {}\n}\n", rel);
        let c = config(&found[1], &dir.path().join(rel), rel).unwrap();
        assert_eq!((c.command.as_str(), c.kind.as_str(), c.is_test), ("swift", "swiftpm", true));
        assert_eq!(c.args, ["test", "--filter", r"\.ATests/testA\b"]);
        assert_eq!(c.cwd.unwrap().0, pkg);
        let rel = "tools/pkg/Sources/App/main.swift";
        let main = targets("print(1)\n", rel);
        let c = config(&main[0], &dir.path().join(rel), rel).unwrap();
        assert_eq!(c.args, ["run", "--skip-build", "app"], "the product that builds the target");
        assert_eq!(c.extras.params.get("product").map(String::as_str), Some("app"));
        assert_eq!(c.extras.before_launch[0].target, "swift build --product app");
        assert!(config(&main[0], &dir.path().join("x/Sources/App/main.swift"), "x/Sources/App/main.swift").is_none());
    }
}
