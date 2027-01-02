use super::*;
use std::path::Path;

fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (path, text) in files {
        let path = dir.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    dir
}

const FASTFILE: &str = "import '../shared/Fastfile'\nplatform :ios do\n  desc 'Ships'\n  lane :beta do |options|\n    gym(x: options[:build])\n  end\n  private_lane :sign do\n  end\nend\n";

#[test]
fn lanes_run_from_the_folder_above_their_file_and_through_bundler_when_the_gemfile_has_it() {
    let dir = project(&[
        ("ios/fastlane/Fastfile", FASTFILE),
        ("ios/shared/Fastfile", "lane :lint do\nend\nplatform :ios do\n  lane :beta do\n  end\nend\n"),
        ("Gemfile", "source 'https://rubygems.org'\ngem 'fastlane'\n"),
        ("Pods/x/fastlane/Fastfile", "lane :no do\nend\n"),
    ]);
    let root = dir.path();
    let found = scan(root);
    let own = found.fastlane.iter().find(|f| f.dir == root.join("ios")).unwrap();
    assert!(own.bundler);
    let lanes: Vec<_> = own
        .lanes
        .iter()
        .map(|(file, l)| (l.path(), l.summary().to_owned(), file.starts_with(root.join("ios/shared"))))
        .collect();
    assert_eq!(
        lanes,
        [
            ("ios beta".to_owned(), "Ships".to_owned(), false),
            ("ios sign".into(), String::new(), false),
            ("lint".into(), String::new(), true),
        ],
        "the lane of the file that imports another wins"
    );
    let run = lane_config(&own.dir, own.bundler, &own.lanes[0].1, &lane_arguments("build:7 notes:\"a b\""));
    assert_eq!(
        (run.command.as_str(), run.args.join("|")),
        ("bundle", "exec|fastlane|ios|beta|build:7|notes:a b".to_owned())
    );
    assert_eq!(run.cwd.as_deref(), Some(root.join("ios").as_path()));
}

#[test]
fn only_imports_written_relative_to_their_file_are_read() {
    let other = project(&[("Fastfile", "lane :other do\nend\n")]);
    let absolute = other.path().join("Fastfile").to_string_lossy().replace('\\', "/");
    let text = format!("import '{absolute}'\nimport '//host/share/Fastfile'\nimport './near'\nlane :own do\nend\n");
    let dir = project(&[("Fastfile", &text), ("near", "lane :near do\nend\n")]);
    let (_, lanes) = lanes_of(&dir.path().join("Fastfile"));
    assert_eq!(lanes.iter().map(|(_, l)| l.path()).collect::<Vec<_>>(), ["own", "near"]);
}

#[test]
fn each_lane_the_command_line_can_run_is_a_configuration() {
    let dir = project(&[("fastlane/Fastfile", FASTFILE)]);
    std::fs::create_dir(dir.path().join("shared")).unwrap();
    let found = crate::detect::detect(dir.path());
    let found: Vec<_> = found
        .iter()
        .filter(|c| c.kind == "fastlane")
        .map(|c| (c.id.as_str(), c.name.as_str(), c.command.as_str(), c.detected))
        .collect();
    assert_eq!(found, [("fastlane:ios beta", "fastlane ios beta", "fastlane", true)]);
}

#[test]
fn pods_are_read_with_what_is_locked_and_installed() {
    let lock = "PODS:\n  - Core (1.0)\n  - Net (5.8.0):\n    - Core\n\nDEPENDENCIES:\n  - Net\n\nCOCOAPODS: 1.17.0\n";
    let dir = project(&[
        ("ios/Podfile", "target 'A' do\n  pod 'Net'\nend\n"),
        ("ios/Podfile.lock", lock),
        ("ios/Pods/Manifest.lock", lock),
    ]);
    let pods = scan(dir.path()).pods.remove(0);
    assert!(!pods.stale() && !pods.bundler);
    assert_eq!(pods.transitive(), ["Core"]);
    std::fs::write(dir.path().join("ios/Podfile.lock"), lock.replace("5.8.0", "5.9.0")).unwrap();
    assert!(scan(dir.path()).pods[0].stale());
    let run = |command| {
        let c = pod_config(&pods.dir, false, &command);
        format!("{} {}", c.command, c.args.join(" "))
    };
    assert_eq!(run(PodCommand::UpdateOne("Firebase/Core".into())), "pod update Firebase");
    assert_eq!(run(PodCommand::RepoUpdate), "pod repo update");
    assert_eq!(pod_config(&pods.dir, true, &PodCommand::Install).args, ["exec", "pod", "install"]);
}

#[test]
fn packages_of_a_manifest_have_the_tree_of_what_was_fetched() {
    let pin = |id: &str| {
        format!(
            r#"{{"identity":"{id}","location":"https://e.com/{id}","state":{{"revision":"0123456789","version":"1.0.0"}}}}"#
        )
    };
    let dir = project(&[
        (
            "Package.swift",
            "let package = Package(name: \"App\", dependencies: [.package(url: \"https://e.com/Nio.git\", from: \"1.0.0\")])",
        ),
        ("Package.resolved", &format!(r#"{{"pins":[{},{}],"version":3}}"#, pin("nio"), pin("atomics"))),
        (
            ".build/checkouts/Nio/Package.swift",
            ".package(url: \"https://e.com/atomics.git\", from: \"1.0.0\"), .package(url: \"https://e.com/docc\", from: \"1.0.0\")",
        ),
    ]);
    let found = scan(dir.path()).packages.remove(0);
    assert_eq!((found.name.as_str(), found.requests.len()), ("App", 1));
    assert_eq!(found.needs["nio"], ["atomics"], "a package that is not pinned is left out");
    assert_eq!(found.transitive().iter().map(|p| p.identity.as_str()).collect::<Vec<_>>(), ["atomics"]);
    let run = |command| package_config(&found, &command).map(|c| format!("{} {}", c.command, c.args.join(" ")));
    assert_eq!(run(PackageCommand::UpdateOne("nio".into())).unwrap(), "swift package update nio");
    assert_eq!(run(PackageCommand::Reset).unwrap(), "swift package reset");
}

#[test]
fn packages_of_an_xcode_project_resolve_through_xcodebuild() {
    let pbxproj = r#"{ objects = { P = { isa = PBXProject; packageReferences = (R); };
        R = { isa = XCRemoteSwiftPackageReference; repositoryURL = "https://e.com/Kit"; requirement = { kind = branch; branch = main; }; };
    }; rootObject = P; }"#;
    let resolved = r#"{"pins":[{"identity":"kit","location":"https://e.com/Kit","state":{"branch":"main","revision":"ab"}}],"version":2}"#;
    let dir = project(&[
        ("App.xcodeproj/project.pbxproj", pbxproj),
        ("App.xcodeproj/project.xcworkspace/xcshareddata/swiftpm/Package.resolved", resolved),
    ]);
    let found = scan(dir.path()).packages.remove(0);
    assert_eq!(
        (found.requests[0].requirement.as_str(), found.pin("kit").unwrap().label()),
        ("branch main", "main".to_owned())
    );
    let run = package_config(&found, &PackageCommand::Resolve).unwrap();
    assert_eq!(run.args, ["-resolvePackageDependencies", "-project", "App.xcodeproj"]);
    assert_eq!(package_config(&found, &PackageCommand::Update), None);
}

#[test]
fn a_project_without_any_of_them_is_empty() {
    let dir = project(&[("Cargo.toml", ""), ("App.xcodeproj/project.pbxproj", "{}")]);
    assert!(scan(dir.path()).is_empty());
    assert!(is_source(Path::new("a/Podfile.lock")) && !is_source(Path::new("a/Cargo.lock")));
}
