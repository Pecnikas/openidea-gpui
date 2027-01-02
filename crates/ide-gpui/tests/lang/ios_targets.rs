//! What a run icon of a `Fastfile` or of a test in an Xcode project starts.

use ide_gpui::exec::targets::{self, Kind, Target};
use ide_gpui::lang::native::{fastlane, swift, xcodetest};
use std::path::Path;

const PROJECT: &str = r#"{ objects = {
    P = { isa = PBXProject; mainGroup = G; targets = (T, U); };
    G = { isa = PBXGroup; children = (S1, S2); sourceTree = "<group>"; };
    S1 = { isa = PBXFileSystemSynchronizedRootGroup; path = ShopTests; sourceTree = "<group>"; };
    S2 = { isa = PBXFileSystemSynchronizedRootGroup; path = ShopUITests; sourceTree = "<group>"; };
    T = { isa = PBXNativeTarget; name = ShopTests; fileSystemSynchronizedGroups = (S1); productType = "com.apple.product-type.bundle.unit-test"; };
    U = { isa = PBXNativeTarget; name = ShopUITests; fileSystemSynchronizedGroups = (S2); productType = "com.apple.product-type.bundle.ui-testing"; };
}; rootObject = P; }"#;
const SCHEME: &str = r#"<Scheme><TestAction buildConfiguration="Debug"><Testables>
<TestableReference skipped="NO"><BuildableReference BlueprintName="ShopTests"/></TestableReference>
<TestableReference skipped="NO"><BuildableReference BlueprintName="ShopUITests"/></TestableReference>
</Testables></TestAction></Scheme>"#;
const UI: &str = "import XCTest\n\nfinal class LoginTests: BaseUITestCase {\n    func testLogin() throws {\n    }\n}\n";
const UNIT: &str = "import Testing\n\n@Suite struct SumTests {\n    @Test(arguments: [1, 2])\n    func even(_ n: Int, of total: [String: Int] = [:]) {\n    }\n\n    @Test func plain() {}\n}\n";

fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

#[test]
fn tests_of_an_xcode_project_run_alone_in_their_target() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "Shop.xcodeproj/project.pbxproj", PROJECT);
    write(root, "Shop.xcodeproj/xcshareddata/xcschemes/Shop.xcscheme", SCHEME);
    write(root, "ShopUITests/LoginTests.swift", UI);
    write(root, "ShopTests/SumTests.swift", UNIT);
    let only = |rel: &str, text: &str| -> Vec<(Kind, String)> {
        let found = swift::targets_in(text, rel, true).into_iter();
        let run = |t: Target| {
            let config = targets::config(&t, &root.join(rel), rel).expect("a configuration");
            assert_eq!((config.kind.as_str(), config.command.as_str()), ("xcode-test", "xcodebuild"));
            (t.kind, config.args.last().unwrap().clone())
        };
        found.map(run).collect()
    };
    assert_eq!(
        only("ShopUITests/LoginTests.swift", UI),
        [
            (Kind::Suite, "-only-testing:ShopUITests/LoginTests".to_owned()),
            (Kind::Test, "-only-testing:ShopUITests/LoginTests/testLogin".into()),
        ],
        "a class whose base is in another file"
    );
    assert_eq!(
        only("ShopTests/SumTests.swift", UNIT),
        [
            (Kind::Suite, "-only-testing:ShopTests/SumTests".to_owned()),
            (Kind::Test, "-only-testing:ShopTests/SumTests/even(_:of:)".into()),
            (Kind::Test, "-only-testing:ShopTests/SumTests/plain()".into()),
        ]
    );
    assert!(
        swift::targets_in(UI, "ShopUITests/LoginTests.swift", false).is_empty(),
        "off macOS there is no xcodebuild"
    );
}

#[test]
fn a_swift_testing_name_has_the_labels_of_its_parameters() {
    let of = |text: &str| xcodetest::signature(text, text.lines().count() - 1);
    assert_eq!(of("@Test func a() async throws {").as_deref(), Some("a()"));
    assert_eq!(
        of("// func x(y: Int)\nfunc b<T>(one: T, _ two: (Int, Int) -> Void, three x: [Int: Int]) {").as_deref(),
        Some("b(one:_:three:)")
    );
    assert_eq!(of("func c(@Box value: Int) {}").as_deref(), Some("c(value:)"));
    assert_eq!(of("let func_ = 1"), None);
}

#[test]
fn the_icon_of_a_lane_is_the_detected_configuration() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let text = "platform :ios do\n  lane :beta do\n  end\n  private_lane :x do\n  end\nend\n";
    for (rel, id, cwd) in
        [("fastlane/Fastfile", "fastlane:ios beta", ""), ("ios/fastlane/Fastfile", "fastlane:ios beta:ios", "ios")]
    {
        write(&root, rel, text);
        let found = targets::find(rel, text);
        assert_eq!(found.iter().map(|t| (t.row, t.name.as_str())).collect::<Vec<_>>(), [(1, "ios beta")]);
        let config = targets::config(&found[0], &root.join(rel), rel).unwrap();
        assert_eq!((config.id.as_str(), config.args.join(" ")), (id, "ios beta".to_owned()));
        assert_eq!(config.cwd.unwrap().0, root.join(cwd));
        let detected = ide_run::detect(&root);
        assert!(detected.iter().any(|c| c.id == id), "{id}");
    }
}

#[test]
fn a_fastfile_completes_actions_lanes_and_options() {
    let labels = |before: &str| {
        let text = format!("lane :scale do\nend\n{before}");
        let (range, items) = fastlane::complete(&text, text.len())?;
        Some((text[range].to_owned(), items.into_iter().map(|i| i.label).collect::<Vec<_>>()))
    };
    let (typed, found) = labels("  sca").unwrap();
    assert_eq!(typed, "sca");
    assert!(["scale", "scan", "gym"].iter().all(|l| found.iter().any(|f| f == l)), "{found:?}");
    let (typed, found) = labels("scan(scheme: \"A\", de").unwrap();
    assert_eq!(typed, "de");
    assert!(found.iter().any(|l| l == "devices") && !found.iter().any(|l| l == "scheme"), "{found:?}");
    for none in ["x = sc", "  ", "puts(\"sc", "unknown(a", "scan(x: \"\u{e9}sc"] {
        assert_eq!(labels(none), None, "{none}");
    }
}
