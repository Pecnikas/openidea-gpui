//! The samples are what fastlane 2.243.1, CocoaPods 1.17.0 and Swift 6.4.4 wrote on Linux.

use super::fastlane::{self, LaneOption, has_gem};
use super::paints::{Paint, fastfile_paints, podfile_paints};
use super::pbxproj::{self, TestBundle};
use super::{plist, pods, spm, uitest};

const FASTFILE: &str = include_str!("samples/Fastfile");

#[test]
fn the_lanes_are_those_fastlane_lists() {
    let file = fastlane::parse(FASTFILE);
    assert_eq!(file.default_platform.as_deref(), Some("ios"));
    // `fastlane lanes --json` leaves private lanes out.
    let listed: serde_json::Value = serde_json::from_str(include_str!("samples/lanes.json")).unwrap();
    let mut expected = Vec::new();
    for (platform, lanes) in listed.as_object().unwrap() {
        for (name, lane) in lanes.as_object().unwrap() {
            expected.push((platform.clone(), name.clone(), lane["description"].as_str().unwrap().to_owned()));
        }
    }
    let lanes = file.lanes.iter().filter(|l| !l.private);
    let mut found: Vec<_> =
        lanes.map(|l| (l.platform.clone().unwrap_or_default(), l.name.clone(), l.description.clone())).collect();
    expected.sort();
    found.sort();
    assert_eq!(found, expected);
    let private: Vec<_> = file.lanes.iter().filter(|l| l.private).map(|l| l.path()).collect();
    assert_eq!(private, ["bump", "ios helper"]);
}

#[test]
fn a_lane_has_the_options_its_block_reads() {
    let file = fastlane::parse(FASTFILE);
    let options = |path: &str| {
        let lane = file.lanes.iter().find(|l| l.path() == path).unwrap();
        lane.options.iter().map(|o| (o.name.as_str(), o.default.as_deref())).collect::<Vec<_>>()
    };
    assert_eq!(options("ios test"), [("scheme", None)]);
    assert_eq!(options("ios beta"), [("build", None), ("notes", None), ("dry_run", None)]);
    assert_eq!(options("ios release"), [("version", None), ("submit", Some("false"))]);
    assert_eq!(options("site"), []);
    let beta = file.lanes.iter().find(|l| l.path() == "ios beta").unwrap();
    assert_eq!(FASTFILE.lines().nth(beta.row as usize).unwrap().trim(), "lane :beta do |options|");
}

#[test]
fn a_fastfile_that_is_being_written_keeps_its_lanes() {
    let file =
        fastlane::parse("import '../Shared/Fastfile'\nlane :a do\n  gym(\nend\n\nlane :b do |o|\n  puts o[:x]\nend\n");
    assert_eq!(file.imports, ["../Shared/Fastfile"]);
    assert!(file.lanes.iter().any(|l| l.name == "b"), "{file:?}");
    assert_eq!(
        fastlane::parse("lane 'x' do |o|\n o[:k]\nend").lanes[0].options,
        [LaneOption { name: "k".into(), default: None }]
    );
    assert_eq!(fastlane::parse("lane \"#{dynamic}\" do\nend\nlane name do\nend"), Default::default());
    let _ = fastlane::parse("desc \"\u{e9}\nlane :");
}

#[test]
fn a_gemfile_says_whether_a_tool_runs_through_bundler() {
    for with in ["gem \"fastlane\"", "  gem 'fastlane', '~> 2'", "gem('fastlane')", "    fastlane (2.243.1)"] {
        assert!(has_gem(with, "fastlane"), "{with}");
    }
    for without in ["# gem 'fastlane'", "gem 'fastlane-plugin-x'", "      fastlane-sirp (>= 1.0.0)", "gemspec"] {
        assert!(!has_gem(without, "fastlane"), "{without}");
    }
}

#[test]
fn a_podfile_names_its_pods_by_target() {
    let file = pods::parse_podfile(
        "platform :ios, '15.0'\npod 'Top' if ENV['X']\ndef shared\n  pod 'Shared', '>= 1', '< 3'\nend\ntarget 'App' do\n  shared\n  pod 'A/B', :git => 'https://e.com/a.git', :tag => '1'\n  target 'AppTests' do\n    pod 'Q', path: '../Q'\n  end\nend\n",
    );
    assert_eq!(
        (file.platform.as_deref(), &file.targets[..]),
        (Some("ios 15.0"), &["App".to_owned(), "AppTests".into()][..])
    );
    let pods: Vec<_> = file
        .pods
        .iter()
        .map(|p| {
            (
                p.name.as_str(),
                p.requirement.as_str(),
                p.target.as_deref(),
                p.source.as_ref().map(|s| s.0.as_str()),
                p.row,
            )
        })
        .collect();
    assert_eq!(
        pods,
        [
            ("Top", "", None, None, 1),
            ("Shared", ">= 1, < 3", None, None, 3),
            ("A/B", "", Some("App"), Some("git"), 7),
            ("Q", "", Some("AppTests"), Some("path"), 9),
        ]
    );
}

#[test]
fn a_lock_file_has_the_versions_and_what_asked_for_them() {
    let lock = pods::parse_lock(include_str!("samples/Podfile.lock"));
    let pods: Vec<_> =
        lock.pods.iter().map(|p| (p.name.as_str(), p.version.as_str(), p.dependencies.join(" "))).collect();
    assert_eq!(
        pods,
        [
            ("Core", "1.1.0", String::new()),
            ("Kit/UI", "2.0.0", "Core Net".into()),
            ("Local", "0.1.0", String::new()),
            ("Net", "5.8.0", "Core".into()),
        ]
    );
    assert_eq!(lock.requested[2], ("Net".to_owned(), "~> 5.8.0".to_owned()));
    assert_eq!(lock.cocoapods.as_deref(), Some("1.17.0"));
    assert_eq!((lock.version("Kit"), lock.version("Kit/UI"), lock.version("Ki")), (Some("2.0.0"), Some("2.0.0"), None));
    assert_eq!(pods::parse_lock("PODS:\n  - \"A+B/C (1.0)\":\n    - D\n").pods[0].name, "A+B/C");
}

#[test]
fn pod_outdated_is_read_with_and_without_colours() {
    let out = "Analyzing dependencies\nThe following pod updates are available:\n- Net 5.8.0 -> 5.8.1 (latest version 6.0.0)\n- Old \u{1b}[31m1.0\u{1b}[0m -> (unused) (latest version 2.0)\n";
    let found = pods::parse_outdated(out);
    let found: Vec<_> = found.iter().map(|o| [&o.name[..], &o.current, &o.allowed, &o.latest]).collect();
    assert_eq!(found, [["Net", "5.8.0", "5.8.1", "6.0.0"], ["Old", "1.0", "1.0", "2.0"]]);
}

#[test]
fn a_dry_run_of_an_update_says_what_is_outdated() {
    let out = "Computed https://e.com/a.git at 1.8.2 (0.33s)\n[Dry-run] 1 dependency would change:\n~ swift-argument-parser 1.3.0 -> swift-argument-parser 1.8.2\n";
    let found = spm::parse_dry_run(out);
    assert_eq!(found.len(), 1);
    assert_eq!(
        (&found[0].name[..], &found[0].current[..], &found[0].allowed[..]),
        ("swift-argument-parser", "1.3.0", "1.8.2")
    );
}

#[test]
fn a_package_manifest_and_its_pins_are_read() {
    let manifest = include_str!("samples/Package.swift");
    let asked = spm::parse_manifest(manifest);
    let asked: Vec<_> = asked.iter().map(|p| (p.identity.as_str(), p.requirement.as_str(), p.row)).collect();
    assert_eq!(
        asked,
        [
            ("swift-argument-parser", "1.3.0 \u{2013} Next Major", 6),
            ("swift-collections", "1.7.0 \u{2013} Next Minor", 7),
            ("swift-async-algorithms", "branch main", 8),
        ]
    );
    assert_eq!(spm::manifest_name(manifest).as_deref(), Some("App"));
    let pins = spm::parse_resolved(include_str!("samples/Package.resolved"));
    let pins: Vec<_> = pins.iter().map(|p| (p.identity.as_str(), p.label())).collect();
    assert_eq!(
        pins,
        [
            ("swift-argument-parser", "1.8.2".to_owned()),
            ("swift-async-algorithms", "main".into()),
            ("swift-collections", "1.7.8".into())
        ]
    );
    let first = r#"{"object":{"pins":[{"package":"Alamofire","repositoryURL":"https://g.com/A/Alamofire.git","state":{"branch":null,"revision":"0123456789","version":null}}]},"version":1}"#;
    let pins = spm::parse_resolved(first);
    assert_eq!((pins[0].identity.as_str(), pins[0].label().as_str()), ("alamofire", "0123456"));
}

#[test]
fn every_kind_of_requirement_has_its_words() {
    let of = |body: &str| spm::parse_manifest(&format!(".package({body})")).remove(0).requirement;
    assert_eq!(of(r#"url: "https://a.b/c", exact: "1.2.3""#), "exactly 1.2.3");
    assert_eq!(of(r#"url: "https://a.b/c", .exact("1.2.3")"#), "exactly 1.2.3");
    assert_eq!(of(r#"url: "https://a.b/c", "1.0.0"..<"2.0.0""#), "1.0.0 ..< 2.0.0");
    assert_eq!(of(r#"url: "https://a.b/c", revision: "abc""#), "revision abc");
    assert_eq!(of(r#"name: "c", url: "https://a.b/c", .upToNextMajor(from: "3.0.0")"#), "3.0.0 \u{2013} Next Major");
    let local = spm::parse_manifest("// .package(url: \"x\", from: \"1\")\n.package(path: \"../Kit/\")").remove(0);
    assert_eq!((local.identity.as_str(), local.local, local.row), ("kit", true, 1));
    assert!(spm::parse_manifest(".product(name: \"a\", package: \"b\"), .package(\"\u{e9}").is_empty());
}

const PROJECT: &str = r#"// !$*UTF8*$!
{
	objects = {
		P = { isa = PBXProject; mainGroup = G; projectDirPath = ""; targets = (A, U, X); packageReferences = (R, L /* local */, ); };
		G = { isa = PBXGroup; children = (G1, S, T); sourceTree = "<group>"; };
		G1 = { isa = PBXGroup; children = (F1, F2); path = "My Tests"; sourceTree = "<group>"; };
		F1 = { isa = PBXFileReference; path = CartTests.swift; sourceTree = "<group>"; };
		F2 = { isa = PBXFileReference; name = Shared.swift; path = Other/Shared.swift; sourceTree = SOURCE_ROOT; };
		S = { isa = PBXFileSystemSynchronizedRootGroup; exceptions = (E1, E2); path = UITests; sourceTree = "<group>"; };
		T = { isa = PBXFileSystemSynchronizedRootGroup; path = App; sourceTree = "<group>"; };
		E1 = { isa = PBXFileSystemSynchronizedBuildFileExceptionSet; membershipExceptions = (Info.plist, Off.swift); target = X; };
		E2 = { isa = PBXFileSystemSynchronizedBuildFileExceptionSet; membershipExceptions = (Helper.swift); target = U; };
		B1 = { isa = PBXBuildFile; fileRef = F1; };
		B2 = { isa = PBXBuildFile; fileRef = F2; };
		H = { isa = PBXSourcesBuildPhase; files = (B1, B2); };
		A = { isa = PBXNativeTarget; name = App; buildPhases = (); fileSystemSynchronizedGroups = (T); productType = "com.apple.product-type.application"; };
		U = { isa = PBXNativeTarget; name = "App Tests"; buildPhases = (H); productType = "com.apple.product-type.bundle.unit-test"; };
		X = { isa = PBXNativeTarget; name = AppUITests; fileSystemSynchronizedGroups = (S); productType = "com.apple.product-type.bundle.ui-testing"; };
		R = { isa = XCRemoteSwiftPackageReference; repositoryURL = "https://github.com/a/Kit.git"; requirement = { kind = upToNextMajorVersion; minimumVersion = 5.0.0; }; };
		L = { isa = XCLocalSwiftPackageReference; relativePath = Packages/Core; };
	};
	rootObject = P /* Project object */;
}
"#;

#[test]
fn a_project_says_which_target_compiles_a_file() {
    let project = pbxproj::parse(PROJECT);
    let owners =
        |path: &str| project.targets.iter().filter(|t| t.has(path)).map(|t| t.name.as_str()).collect::<Vec<_>>();
    assert_eq!(owners("My Tests/CartTests.swift"), ["App Tests"]);
    assert_eq!(owners("Other/Shared.swift"), ["App Tests"]);
    assert_eq!(owners("UITests/Login/LoginTests.swift"), ["AppUITests"]);
    assert_eq!(owners("UITests/Off.swift"), [""; 0], "an exception");
    assert_eq!(owners("UITests/Helper.swift"), ["App Tests", "AppUITests"], "a file shared with another target");
    assert_eq!(owners("App/A.swift"), ["App"]);
    assert_eq!(owners("Apple/A.swift"), [""; 0]);
    let kinds: Vec<_> = project.targets.iter().map(|t| t.tests).collect();
    assert_eq!(kinds, [None, Some(TestBundle::Unit), Some(TestBundle::Ui)]);
    let packages: Vec<_> =
        project.packages.iter().map(|p| (p.identity.as_str(), p.requirement.as_str(), p.local)).collect();
    assert_eq!(packages, [("kit", "5.0.0 \u{2013} Next Major", false), ("core", "", true)]);
}

#[test]
fn the_projects_of_the_fixtures_are_read() {
    let text = include_str!("../../../../fixtures/xcode-mac/MacDemo.xcodeproj/project.pbxproj");
    let project = pbxproj::parse(text);
    assert!(!project.targets.is_empty());
    let app = project.targets.iter().find(|t| t.name == "MacDemo").unwrap();
    assert!(app.has("MacDemo/ContentView.swift"), "{app:?}");
}

#[test]
fn a_broken_property_list_does_not_hang_or_panic() {
    for end in (0..PROJECT.len()).filter(|i| PROJECT.is_char_boundary(*i)) {
        let _ = pbxproj::parse(&PROJECT[..end]);
    }
    for text in ["{{{{", "\"\\", "\"\u{e9}\\\u{e9}", "a = (b, c", "/*", "\u{e9} = \u{e9};"] {
        let _ = plist::parse(text);
    }
    assert!(plist::parse(&"(".repeat(100_000)).is_none());
    let strings = plist::parse("/* title */\n\"a b\" = \"c \\\"d\\\"\";\nkey = value;\n").unwrap();
    assert_eq!((strings.string("a b"), strings.string("key")), (Some("c \"d\""), Some("value")));
}

fn painted<'t>(text: &'t str, paints: &[(std::ops::Range<usize>, Paint)], paint: Paint) -> Vec<&'t str> {
    paints.iter().filter(|(_, p)| *p == paint).map(|(r, _)| &text[r.clone()]).collect()
}

#[test]
fn a_fastfile_has_its_lanes_and_actions_told_apart() {
    let paints = fastfile_paints(FASTFILE, false);
    let of = |paint| painted(FASTFILE, &paints, paint);
    assert!(of(Paint::Lane).starts_with(&[":bump", ":test", ":beta", "bump"]), "{:?}", of(Paint::Lane));
    let actions = of(Paint::Action);
    for action in ["ensure_git_status_clean", "is_ci", "scan", "match", "gym", "pilot", "slack", "sh"] {
        assert!(actions.contains(&action), "{action} in {actions:?}");
    }
    assert!(!actions.contains(&"options"));
    assert!(of(Paint::Option).contains(&"export_method"), "{:?}", of(Paint::Option));
    assert_eq!(of(Paint::Variable), ["SECRET"]);
    let appfile = "app_identifier(\"com.a\") # x\nfor_lane :beta do\n  team_id 'T'\nend\n";
    let paints = fastfile_paints(appfile, true);
    assert_eq!(painted(appfile, &paints, Paint::Option), ["app_identifier", "team_id"]);
    assert_eq!(painted(appfile, &paints, Paint::Keyword), ["for_lane"]);
}

#[test]
fn a_podfile_and_a_podspec_show_their_pods() {
    let text = include_str!("samples/Podfile");
    let paints = podfile_paints(text);
    assert_eq!(painted(text, &paints, Paint::Package), ["Net", "Kit/UI", "Local"]);
    assert_eq!(painted(text, &paints, Paint::Requirement), ["15.0", "~> 5.8.0"]);
    assert_eq!(painted(text, &paints, Paint::Source), ["https://example.com/specs.git", "../podsrc/Local"]);
    let spec = "Pod::Spec.new do |s|\n  s.name = 'A'\n  s.source = { :git => 'u', :tag => s.version.to_s }\n  s.subspec 'UI' do |ui|\n    ui.dependency 'B', '~> 1'\n  end\nend\n";
    let paints = podfile_paints(spec);
    assert_eq!(painted(spec, &paints, Paint::Package), ["B"]);
    assert!(painted(spec, &paints, Paint::Field).starts_with(&["name", "source"]), "{paints:?}");
}

#[test]
fn identifiers_are_found_on_both_sides() {
    let app = "Button(\"Go\") {}\n  .accessibilityIdentifier(\"login.go\")\nview.accessibilityIdentifier = \"field\"\n// .accessibilityIdentifier(\"old\")\n.accessibilityIdentifier(\"row-\\(id)\")\nv.accessibilityIdentifier = @\"objc\";\n";
    let names = |found: Vec<uitest::Identifier>| found.into_iter().map(|i| i.name).collect::<Vec<_>>();
    assert_eq!(names(uitest::declared(app)), ["login.go", "field", "objc"]);
    let test = "app.buttons[\"login.go\"].tap()\napp.cells.matching(identifier: \"row\").firstMatch\napp.descendants(matching: .any)[\"any\"]\napp.staticTexts.element(matching: .any, identifier: \"title\")\nlet a = dict[\"no\"]\nXCTAssert(app.buttons[\"https://x\"].exists) // app.buttons[\"c\"]\n";
    assert_eq!(names(uitest::used(test)), ["login.go", "row", "any", "title", "https://x"]);
    let xib = r#"<button><accessibility key="accessibilityConfiguration" identifier="sb"/><userDefinedRuntimeAttribute type="string" keyPath="accessibilityIdentifier" value="rt"/></button>"#;
    assert_eq!(names(uitest::declared_in_xml(xib)), ["sb", "rt"]);
    assert_eq!(uitest::typed("x\n  app.buttons[\"log"), Some("log"));
    assert_eq!(uitest::typed("app.buttons.matching(identifier: \""), Some(""));
    assert_eq!(uitest::typed("dict[\"log"), None);
}

#[test]
fn settings_and_strings_have_their_parts() {
    use super::settings;
    let parts = |text: &str, found: Vec<(std::ops::Range<usize>, &str)>| {
        assert!(found.windows(2).all(|w| w[0].0.end <= w[1].0.start), "{found:?}");
        found.into_iter().map(|(r, name)| format!("{name} {}", text[r].trim())).collect::<Vec<_>>()
    };
    let text = "#include? \"Base.xcconfig\"\nFLAGS[sdk=iphoneos*] = $(inherited) -D${X} YES // \u{e9}\n";
    assert_eq!(
        parts(text, settings::xcconfig(text)),
        [
            "preproc #include?",
            "string \"Base.xcconfig\"",
            "property FLAGS",
            "attribute [sdk=iphoneos*]",
            "operator =",
            "string ",
            "keyword $(inherited)",
            "string -D",
            "constant ${X}",
            "string ",
            "boolean YES",
            "string ",
            "comment // \u{e9}",
        ]
    );
    let text = "/* c */\n\"k\" = \"\\n%1$@ of %d\";\n";
    assert_eq!(
        parts(text, settings::plist(text, true)),
        [
            "comment /* c */",
            "property \"k\"",
            "operator =",
            "string \"",
            "string.escape \\n",
            "string.escape %1$@",
            "string of",
            "string.escape %d",
            "string \"",
            "punctuation.delimiter ;",
        ]
    );
    let text = "0123456789ABCDEF01234567 /* a */ = {isa = PBXGroup; n = 1; p = \"a b\"; };";
    let found = parts(text, settings::plist(text, false));
    for part in ["constant 0123456789ABCDEF01234567", "comment /* a */", "type PBXGroup", "number 1", "string \"a b\""]
    {
        assert!(found.contains(&part.to_owned()), "{part} in {found:?}");
    }
}
