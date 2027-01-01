
use super::*;
use crate::xcode::console::{RunOutputSplit, SplitOutput, is_launch_announce, may_be_noise};
use crate::xcode::launch_script::device_unready;
#[cfg(unix)]
use crate::xcode::launch_script::{SCRIPT_SHELL, device_launch_script, launch_script, mac_launch_script};
use crate::xcode::schemes::{parse_scheme, schemes};
use crate::xcode::settings::{MAC_DESTINATION, build_args, built_app, mac_executable, project_stamp, runs_on_mac};
use crate::xcode::test_run::{pick_simulator, prepare_test};
use ide_core::IdeError;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

fn out(text: &str) -> crate::OutputChunk {
    crate::OutputChunk::Stdout { text: text.into() }
}

fn err(text: &str) -> crate::OutputChunk {
    crate::OutputChunk::Stderr { text: text.into() }
}

fn system(text: &str) -> crate::OutputChunk {
    crate::OutputChunk::System { text: text.into() }
}

/// Feeds `chunks` and the end of the run, returning the build log and the console.
fn split(wait: bool, chunks: Vec<crate::OutputChunk>) -> (String, Vec<crate::OutputChunk>) {
    let mut split = RunOutputSplit::new(Path::new("/c/App.log"), wait);
    let (mut log, mut console) = (String::new(), Vec::new());
    let mut parts: Vec<SplitOutput> = chunks.into_iter().map(|c| split.feed(c)).collect();
    parts.push(split.finish());
    for part in parts {
        log.push_str(&part.log);
        console.extend(part.console);
    }
    (log, console)
}

#[test]
fn a_successful_build_stays_in_the_log_and_the_app_console_loses_simctl_noise() {
    let (log, console) = split(
        false,
        vec![
            system("Reading the build settings of scheme App…\n"),
            out("Command line invocation:\n    xcodebuild -scheme App build\n"),
            err("--- xcodebuild: WARNING: Using the first of multiple matching destinations\n"),
            out("CompileSwift normal arm64 /p/App.swift\n** BUILD SUCC"),
            out("EEDED **\n\nhello from the app\n"),
            err("objc[123]: Class A is implemented in both /x and /y. One of the two will be used.\n"),
            out("com.example.App: 4242\nhalf a li"),
            out("ne\nno newline"),
        ],
    );
    assert_eq!(
        log,
        "Command line invocation:\n    xcodebuild -scheme App build\n\
             --- xcodebuild: WARNING: Using the first of multiple matching destinations\n\
             CompileSwift normal arm64 /p/App.swift\n** BUILD SUCCEEDED **\n"
    );
    assert_eq!(
        console,
        [
            system("Reading the build settings of scheme App…\n"),
            system("Build succeeded\n"),
            out("Build log: /c/App.log:1\n"),
            out("\n"),
            out("hello from the app\n"),
            out("half a li"),
            out("ne\n"),
            out("no newline"),
        ]
    );
}

#[test]
fn a_failed_build_shows_its_errors() {
    let (log, console) = split(
        false,
        vec![
            out("CompileSwift normal arm64 /p/App.swift\n"),
            err("/p/App.swift:3:5: error: cannot find 'x' in scope\n"),
            out("/p/App.swift:9:1: warning: unused\n** BUILD FAILED **\n"),
            err("\nThe following build commands failed:\n\tSwiftCompile App.swift\n"),
        ],
    );
    assert!(
        log.ends_with("** BUILD FAILED **\n\nThe following build commands failed:\n\tSwiftCompile App.swift\n"),
        "{log}"
    );
    assert_eq!(
        console,
        [
            system("Build failed\n"),
            err("/p/App.swift:3:5: error: cannot find 'x' in scope\n** BUILD FAILED **\n"),
            err("\n"),
            err("The following build commands failed:\n"),
            err("\tSwiftCompile App.swift\n"),
            out("Build log: /c/App.log:1\n"),
        ]
    );
}

#[test]
fn a_build_that_stops_before_its_result_shows_its_last_lines() {
    let (_, console) = split(false, vec![out("User defaults from command line:\n"), err("Killed: 9")]);
    assert_eq!(
        console,
        [
            system("Build failed\n"),
            err("User defaults from command line:\nKilled: 9\n"),
            out("Build log: /c/App.log:1\n"),
        ]
    );
    let (_, console) =
        split(false, vec![err("xcodebuild: error: The project does not contain a scheme named \"X\".\n")]);
    assert_eq!(console[1], err("xcodebuild: error: The project does not contain a scheme named \"X\".\n"));
}

#[test]
fn only_the_exit_line_ends_the_build() {
    let (log, console) = split(
        false,
        vec![
            system("/bin/sh -c …\n"),
            out("CompileSwift App.swift\n"),
            system("kill-app.sh\n"),
            err("Ld App\n** BUILD SUCCEEDED **\nhi\n"),
            system("\nProcess finished with exit code 0\n"),
        ],
    );
    assert_eq!(log, "CompileSwift App.swift\nLd App\n** BUILD SUCCEEDED **\n");
    assert_eq!(
        console,
        [
            system("/bin/sh -c …\n"),
            system("kill-app.sh\n"),
            system("Build succeeded\n"),
            out("Build log: /c/App.log:1\n"),
            err("hi\n"),
            system("\nProcess finished with exit code 0\n"),
        ]
    );
    // The exit line of a build that never got to its result line shows the build's end before it.
    let (_, console) =
        split(false, vec![err("xcodebuild: error: no scheme\n"), system("\nProcess finished with exit code 65\n")]);
    assert_eq!(console.first(), Some(&system("Build failed\n")));
    assert_eq!(console.last(), Some(&system("\nProcess finished with exit code 65\n")));
}

#[test]
fn a_stopped_build_says_so() {
    let (_, console) = split(false, vec![out("CompileSwift\n"), err("** BUILD INTERRUPTED **\n")]);
    assert_eq!(console, [system("Build stopped\n"), out("Build log: /c/App.log:1\n")]);
}

#[test]
fn a_debugger_keeps_the_first_launch_line() {
    let (_, console) = split(
        true,
        vec![out("** BUILD SUCCEEDED **\n"), out("com.example.App: 42\nhi\n"), out("com.example.App: 42\n")],
    );
    assert_eq!(&console[2..], [out("com.example.App: 42\n"), out("hi\n")]);
}

#[test]
fn recognizes_launch_lines() {
    assert!(is_launch_announce("com.example.My-App: 123"));
    assert!(!is_launch_announce("Result: 123"));
    assert!(!is_launch_announce("com.example.App: 12 apples"));
    assert!(may_be_noise("com.exam") && may_be_noise("com.example.App: 1") && may_be_noise("obj"));
    assert!(!may_be_noise("Enter a name: ") && !may_be_noise("x:1"));
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/xcode")
}

#[test]
fn reads_shared_and_personal_schemes_of_each_container() {
    let root = fixtures();
    let found = schemes(&root);
    let names: Vec<_> =
        found.iter().map(|s| (s.container.file_name().unwrap().to_str().unwrap(), &*s.name, s.shared)).collect();
    // `Broken.xcscheme` is skipped; the personal `App` copy loses to the shared one.
    assert_eq!(
        names,
        [("App.xcodeproj", "App", true), ("App.xcodeproj", "Scratch", false), ("App.xcworkspace", "Everything", true)]
    );

    let app = &found[0];
    assert_eq!(app.container, root.join("App.xcodeproj"));
    assert_eq!(app.launch_configuration.as_deref(), Some("Staging"));
    assert_eq!(app.test_configuration.as_deref(), Some("Debug"));
    // Disabled entries and the TestAction's own arguments are left out; entities are decoded.
    assert_eq!(app.arguments, ["-com.apple.CoreData.SQLDebug 1", "--name=\"A & B\""]);
    assert_eq!(app.environment, [("API_HOST".to_owned(), "localhost:8080".to_owned())]);
    assert_eq!(app.test_plans, [root.join("Tests/Unit.xctestplan"), root.join("Tests/All.xctestplan")]);
    assert_eq!(app.default_test_plan, Some(root.join("Tests/All.xctestplan")));

    let scratch = &found[1];
    assert_eq!(scratch.launch_configuration.as_deref(), Some("Debug"));
    assert_eq!(scratch.test_configuration, None);
    assert!(scratch.arguments.is_empty() && scratch.test_plans.is_empty());

    let everything = &found[2];
    assert_eq!(everything.default_test_plan, Some(PathBuf::from("/tmp/Shared.xctestplan")));
    assert_eq!(everything.launch_configuration, None);
}

#[test]
fn rejects_files_that_are_not_schemes() {
    let c = Path::new("A.xcodeproj");
    assert_eq!(parse_scheme("not xml <", c), None);
    assert_eq!(parse_scheme("<Workspace/>", c), None);
    assert_eq!(parse_scheme("<Scheme><LaunchAction>", c), None);
    assert!(parse_scheme("<Scheme/>", c).is_some());
}

#[test]
fn a_test_action_has_tests_when_a_testable_is_not_skipped() {
    let c = Path::new("A.xcodeproj");
    let scheme = |testables: &str| {
        parse_scheme(&format!("<Scheme><TestAction><Testables>{testables}</Testables></TestAction></Scheme>"), c)
            .unwrap()
            .has_tests
    };
    assert!(!scheme(""));
    assert!(!scheme(r#"<TestableReference skipped = "YES"/>"#));
    assert!(scheme(r#"<TestableReference skipped = "YES"/><TestableReference skipped = "NO"/>"#));
}

#[test]
fn picks_the_booted_simulator_then_the_newest_iphone() {
    let list = |booted: &str| {
        format!(
            r#"{{"devices": {{
                    "com.apple.CoreSimulator.SimRuntime.iOS-18-2": [{{"name": "iPhone 16", "udid": "OLD", "state": "{booted}"}}],
                    "com.apple.CoreSimulator.SimRuntime.iOS-27-0": [
                        {{"name": "iPad Air", "udid": "PAD", "state": "Shutdown"}},
                        {{"name": "iPhone 18", "udid": "NEW", "state": "Shutdown"}}],
                    "com.apple.CoreSimulator.SimRuntime.watchOS-12-0": [{{"name": "Watch", "udid": "W", "state": "Booted"}}]
                }}}}"#
        )
    };
    assert_eq!(pick_simulator(&list("Booted")).as_deref(), Some("OLD"));
    assert_eq!(pick_simulator(&list("Shutdown")).as_deref(), Some("NEW"));
    assert_eq!(pick_simulator("{}"), None);
}

#[test]
fn a_test_launch_gets_a_fresh_result_bundle() {
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("xcode_test_A-1.xcresult");
    let other = dir.path().join("xcode_test_B-1.xcresult");
    fs::create_dir_all(&old).unwrap();
    fs::create_dir_all(&other).unwrap();
    let mut config = crate::RunConfig {
        id: "xcode:test:A".into(),
        name: String::new(),
        kind: "xcode-test".into(),
        command: "xcodebuild".into(),
        args: ["test", "-destination", "id=X", "-resultBundlePath", "/tmp/r.xcresult"].map(String::from).into(),
        cwd: None,
        env: Default::default(),
        detected: true,
        is_test: true,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    };
    prepare_test(&mut config, dir.path(), dir.path()).unwrap();
    assert_eq!(config.args[..3], ["test", "-destination", "id=X"]);
    // The build description is reused across runs of a JSON5 (`project.xcproj`) project.
    assert_eq!(config.env.get("SWIFT_DETERMINISTIC_HASHING").map(String::as_str), Some("1"));
    assert_eq!(config.args[3], "-resultBundlePath");
    assert!(config.args[4].contains("xcode_test_A-") && config.args[4].ends_with(".xcresult"));
    assert_eq!(config.args.len(), 5);
    assert!(!old.exists() && other.exists());

    config.extras.params.insert(RESULT_BUNDLE_PARAM.into(), "/cov/r.xcresult".into());
    prepare_test(&mut config, dir.path(), dir.path()).unwrap();
    assert_eq!(config.args[3..], ["-resultBundlePath", "/cov/r.xcresult"]);
}

#[test]
fn a_test_launch_runs_where_a_run_of_its_scheme_does() {
    let dir = tempfile::tempdir().unwrap();
    let app = |platforms: &str, platform: &str| {
        serde_json::json!([{"buildSettings": {
            "PRODUCT_TYPE": "com.apple.product-type.application",
            "SUPPORTED_PLATFORMS": platforms,
            "PLATFORM_NAME": platform,
        }}])
        .to_string()
    };
    // Build settings as `xcodebuild -showBuildSettings` gave them: no Xcode runs here.
    let seed = |scheme: &str, destination: Option<&str>, settings: &str| {
        let params: BTreeMap<String, String> =
            [("container", "App.xcodeproj"), ("scheme", scheme)].map(|(k, v)| (k.into(), v.into())).into();
        let args = [build_args(&params, destination).unwrap(), vec!["-showBuildSettings".into(), "-json".into()]];
        cached_settings((dir.path().to_path_buf(), args.concat()), project_stamp(dir.path()), || {
            Ok(settings.to_owned())
        })
        .unwrap();
    };
    let mac = app("macosx", "macosx");
    for destination in [None, Some(MAC_DESTINATION), Some("id=PHONE")] {
        seed("Mac", destination, &mac);
    }
    seed("Phone", Some("id=PHONE"), &app("iphoneos iphonesimulator", "iphonesimulator"));
    let destination = |scheme: &str, simulator: Option<&str>| {
        let mut config = crate::RunConfig {
            id: format!("xcode:test:{scheme}"),
            name: String::new(),
            kind: "xcode-test".into(),
            command: "xcodebuild".into(),
            args: ["test", "-project", "App.xcodeproj", "-scheme", scheme].map(String::from).into(),
            cwd: None,
            env: Default::default(),
            detected: true,
            is_test: true,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        };
        if let Some(simulator) = simulator {
            config.extras.params.insert(SIMULATOR_PARAM.into(), simulator.into());
        }
        prepare_test(&mut config, dir.path(), &dir.path().join("bundles")).unwrap();
        let at = config.args.iter().position(|a| a == "-destination").expect("a destination");
        config.args[at + 1].clone()
    };
    // Whichever simulator the toolbar shows, a Mac app's scheme is tested on the Mac.
    assert_eq!(destination("Mac", Some("PHONE")), MAC_DESTINATION);
    assert_eq!(destination("Mac", None), MAC_DESTINATION);
    assert_eq!(destination("Phone", Some("PHONE")), "id=PHONE");
}

#[test]
fn build_settings_are_read_again_only_when_the_project_changes() {
    let key = |n: &str| (PathBuf::from("/settings-cache-test"), vec![n.to_owned()]);
    let reads = std::cell::Cell::new(0);
    let read = || {
        reads.set(reads.get() + 1);
        Ok(format!("settings {}", reads.get()))
    };
    assert_eq!(cached_settings(key("a"), 1, read).unwrap(), "settings 1");
    assert_eq!(cached_settings(key("a"), 1, read).unwrap(), "settings 1");
    assert_eq!(reads.get(), 1);
    // Other arguments (scheme, destination) are read on their own.
    assert_eq!(cached_settings(key("b"), 1, read).unwrap(), "settings 2");
    // The project changed.
    assert_eq!(cached_settings(key("a"), 2, read).unwrap(), "settings 3");
    // A failed read is not kept.
    assert!(cached_settings(key("c"), 1, || Err(IdeError::invalid("no"))).is_err());
    assert_eq!(cached_settings(key("c"), 1, read).unwrap(), "settings 4");
}

#[test]
fn the_project_stamp_follows_the_files_that_decide_build_settings() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let schemes = root.join("App.xcodeproj/xcshareddata/xcschemes");
    fs::create_dir_all(&schemes).unwrap();
    fs::write(root.join("App.xcodeproj/project.pbxproj"), "a").unwrap();
    let first = project_stamp(root);
    assert_eq!(project_stamp(root), first);
    // Sources and dependencies don't count.
    fs::create_dir_all(root.join("Sources")).unwrap();
    fs::write(root.join("Sources/App.swift"), "let a = 1").unwrap();
    fs::create_dir_all(root.join("SourcePackages/checkouts/Lib/Lib.xcodeproj")).unwrap();
    fs::write(root.join("SourcePackages/checkouts/Lib/Lib.xcodeproj/project.pbxproj"), "x").unwrap();
    fs::create_dir_all(root.join(".build")).unwrap();
    fs::write(root.join(".build/Base.xcconfig"), "x").unwrap();
    assert_eq!(project_stamp(root), first);
    // A new shared scheme, an xcconfig, and a regenerated project do.
    fs::write(schemes.join("App.xcscheme"), "<Scheme/>").unwrap();
    let with_scheme = project_stamp(root);
    assert_ne!(with_scheme, first);
    fs::create_dir_all(root.join("Configs")).unwrap();
    fs::write(root.join("Configs/Debug.xcconfig"), "A = 1").unwrap();
    let with_config = project_stamp(root);
    assert_ne!(with_config, with_scheme);
    let pbxproj = fs::File::options().write(true).open(root.join("App.xcodeproj/project.pbxproj")).unwrap();
    pbxproj.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5)).unwrap();
    assert_ne!(project_stamp(root), with_config);
}

#[test]
fn a_root_without_xcode_projects_has_no_schemes() {
    assert!(schemes(&fixtures().join("App.xcodeproj")).is_empty());
    assert!(schemes(Path::new("/nonexistent")).is_empty());
}

#[test]
fn the_console_shows_the_build_and_what_happens_to_the_app_instead_of_the_script() {
    let params = BTreeMap::from([
        ("container".to_owned(), "My App.xcodeproj".to_owned()),
        ("scheme".to_owned(), "App".to_owned()),
        ("configuration".to_owned(), "Debug".to_owned()),
    ]);
    let simulator = build_args(&params, Some("id=SIM-1")).unwrap();
    assert_eq!(
        command_line(&simulator, "", "install & launch com.example.App on iPhone 17"),
        "xcodebuild -project 'My App.xcodeproj' -scheme App -configuration Debug -destination id=SIM-1 build \
             → install & launch com.example.App on iPhone 17"
    );
    let device = build_args(&params, Some("id=DEV-1")).unwrap();
    assert_eq!(
        command_line(&device, " -allowProvisioningUpdates", "install & launch com.example.App on Ann's iPhone"),
        "xcodebuild -project 'My App.xcodeproj' -scheme App -configuration Debug -destination id=DEV-1 \
             -allowProvisioningUpdates build → install & launch com.example.App on Ann's iPhone"
    );
    let mac = build_args(&params, Some(MAC_DESTINATION)).unwrap();
    assert_eq!(
        command_line(&mac, "", "launch App"),
        "xcodebuild -project 'My App.xcodeproj' -scheme App -configuration Debug -destination platform=macOS build \
             → launch App"
    );
}

#[test]
fn build_args_name_the_container_scheme_configuration_and_simulator() {
    let mut params: BTreeMap<String, String> =
        [("container", "App.xcworkspace"), ("scheme", "App"), ("configuration", "Staging")]
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .into();
    assert_eq!(
        build_args(&params, Some("id=U1")).unwrap(),
        ["-workspace", "App.xcworkspace", "-scheme", "App", "-configuration", "Staging", "-destination", "id=U1"]
    );
    params.insert("container".into(), "App.xcodeproj".into());
    params.remove("configuration");
    assert_eq!(
        build_args(&params, Some("id=U1")).unwrap()[..5],
        ["-project", "App.xcodeproj", "-scheme", "App", "-destination"]
    );
    params.remove("scheme");
    assert_eq!(build_args(&params, Some("id=U1")).unwrap_err(), "No scheme is set");
}

#[test]
fn built_app_is_the_schemes_simulator_application() {
    let settings = |platform: &str| {
        format!(
            r#"[
                {{"target": "AppTests", "buildSettings": {{"PRODUCT_TYPE": "com.apple.product-type.bundle.unit-test", "PLATFORM_NAME": "{platform}"}}}},
                {{"target": "App", "buildSettings": {{"PRODUCT_TYPE": "com.apple.product-type.application", "PLATFORM_NAME": "{platform}",
                  "TARGET_BUILD_DIR": "/dd/Build/Products/Debug-iphonesimulator", "WRAPPER_NAME": "App.app",
                  "PRODUCT_BUNDLE_IDENTIFIER": "dev.example.App"}}}}
            ]"#
        )
    };
    assert_eq!(
        built_app(&settings("iphonesimulator"), false).unwrap(),
        (PathBuf::from("/dd/Build/Products/Debug-iphonesimulator/App.app"), "dev.example.App".to_owned())
    );
    assert_eq!(
        built_app(&settings("macosx"), false).unwrap_err(),
        "The scheme builds an app for macosx, not the iOS Simulator"
    );
    assert_eq!(built_app("[]", false).unwrap_err(), "The scheme builds no application");
    assert_eq!(
        built_app(&settings("iphonesimulator"), true).unwrap_err(),
        "The scheme builds an app for iphonesimulator, not an iOS device"
    );
}

#[test]
fn a_device_app_must_be_signed_with_a_team() {
    let settings = |signing: &str| {
        format!(
            r#"[{{"target": "App", "buildSettings": {{"PRODUCT_TYPE": "com.apple.product-type.application",
                  "PLATFORM_NAME": "iphoneos", "TARGET_BUILD_DIR": "/dd/Debug-iphoneos", "WRAPPER_NAME": "App.app",
                  "PRODUCT_BUNDLE_IDENTIFIER": "dev.example.App", {signing}}}}}]"#
        )
    };
    let signed = settings(r#""CODE_SIGN_STYLE": "Automatic", "DEVELOPMENT_TEAM": "ABCDE12345""#);
    assert_eq!(
        built_app(&signed, true).unwrap(),
        (PathBuf::from("/dd/Debug-iphoneos/App.app"), "dev.example.App".to_owned())
    );
    let manual = settings(r#""CODE_SIGN_STYLE": "Manual", "DEVELOPMENT_TEAM": """#);
    assert!(built_app(&manual, true).is_ok(), "manual signing names its profile; xcodebuild checks it");
    assert_eq!(
        built_app(&settings(r#""CODE_SIGN_STYLE": "Automatic", "DEVELOPMENT_TEAM": """#), true).unwrap_err(),
        "Signing App.app for a device needs a development team: choose one under Signing & Capabilities in Xcode"
    );
    assert_eq!(
        built_app(&settings(r#""CODE_SIGNING_ALLOWED": "NO""#), true).unwrap_err(),
        "App.app is built unsigned (CODE_SIGNING_ALLOWED = NO), and an iOS device runs only signed apps"
    );
}

#[test]
fn an_unready_device_says_what_to_do() {
    let device = |state: &str| crate::xcode::simulator::IosSimulator {
        udid: "U".into(),
        name: "Test iPhone".into(),
        runtime: "iOS 27.3".into(),
        state: state.into(),
        physical: true,
    };
    assert_eq!(device_unready(&device(crate::xcode::simulator::AVAILABLE)), None);
    assert!(
        device_unready(&device(crate::xcode::simulator::UNAVAILABLE))
            .unwrap()
            .starts_with("Test iPhone is not connected.")
    );
    assert!(
        device_unready(&device(crate::xcode::simulator::DEVELOPER_MODE_OFF))
            .unwrap()
            .starts_with("Developer Mode is off on Test iPhone.")
    );
}

#[test]
fn a_mac_only_app_or_a_multiplatform_one_pinned_to_the_mac_runs_on_the_mac() {
    let settings = |platforms: &str| {
        format!(
            r#"[{{"target": "Kit", "buildSettings": {{"PRODUCT_TYPE": "com.apple.product-type.framework", "SUPPORTED_PLATFORMS": "macosx"}}}},
                    {{"target": "App", "buildSettings": {{"PRODUCT_TYPE": "com.apple.product-type.application", "SUPPORTED_PLATFORMS": "{platforms}"}}}}]"#
        )
    };
    assert!(runs_on_mac(&settings("macosx"), "").unwrap());
    assert!(runs_on_mac(&settings("macosx"), "SOME-UDID").unwrap());
    assert!(!runs_on_mac(&settings("iphoneos iphonesimulator"), "").unwrap());
    assert!(!runs_on_mac(&settings("iphoneos iphonesimulator"), MAC).unwrap());
    assert!(!runs_on_mac(&settings("iphoneos iphonesimulator macosx"), "SOME-UDID").unwrap());
    assert!(runs_on_mac(&settings("iphoneos iphonesimulator macosx"), " macos ").unwrap());
    assert_eq!(runs_on_mac("[]", "").unwrap_err(), "The scheme builds no application or command-line tool");

    let mac = r#"[{"target": "App", "buildSettings": {"PRODUCT_TYPE": "com.apple.product-type.application",
            "PLATFORM_NAME": "macosx", "TARGET_BUILD_DIR": "/dd/Build/Products/Debug", "EXECUTABLE_PATH": "My App.app/Contents/MacOS/My App"}}]"#;
    assert_eq!(
        mac_executable(mac).unwrap(),
        PathBuf::from("/dd/Build/Products/Debug/My App.app/Contents/MacOS/My App")
    );
    assert_eq!(
        mac_executable(&settings("macosx")).unwrap_err(),
        "The scheme builds no macOS application or command-line tool"
    );
    let params: BTreeMap<String, String> =
        [("container", "App.xcodeproj"), ("scheme", "App")].map(|(k, v)| (k.to_owned(), v.to_owned())).into();
    assert_eq!(
        build_args(&params, Some("platform=macOS")).unwrap(),
        ["-project", "App.xcodeproj", "-scheme", "App", "-destination", "platform=macOS"]
    );
    assert!(!build_args(&params, None).unwrap().iter().any(|a| a == "-destination"));
}

/// The script builds, then runs the executable in its place: the stub app logs its arguments
/// and environment and exits on the SIGINT a Stop sends.
#[cfg(unix)]
#[test]
fn mac_launch_script_builds_then_runs_the_executable_until_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("log");
    let stub = |path: &Path, then: &str| {
        let body = format!(
            "#!{SCRIPT_SHELL}\nprintf '%s' \"${{0##*/}}\" >> \"$LOG\"; printf ' [%s]' \"$@\" >> \"$LOG\"; echo >> \"$LOG\"\n{then}"
        );
        fs::write(path, body).unwrap();
        ide_core::script::make_executable(path);
    };
    stub(&dir.path().join("xcodebuild"), "echo \"hashing=$SWIFT_DETERMINISTIC_HASHING\" >> \"$LOG\"\n");
    let exe = dir.path().join("My App");
    stub(
        &exe,
        "echo \"GREETING=$GREETING hashing=$SWIFT_DETERMINISTIC_HASHING\" >> \"$LOG\"\ntrap 'echo stopped >> \"$LOG\"; exit 0' INT\nwhile :; do sleep 0.05; done\n",
    );
    let build = ["-scheme".to_owned(), "It's".to_owned(), "-destination".to_owned(), "platform=macOS".to_owned()];
    let mut child = std::process::Command::new("/bin/sh")
        .args(["-c", &mac_launch_script(&build, &exe), "xcode-run", "--greeting", "hi there"])
        .env("PATH", format!("{}:/usr/bin:/bin", dir.path().display()))
        .env("LOG", &log)
        .env("GREETING", "hello")
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !fs::read_to_string(&log).unwrap_or_default().contains("GREETING") && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    std::thread::sleep(std::time::Duration::from_millis(200));
    unsafe { libc::kill(child.id() as i32, libc::SIGINT) };
    assert!(child.wait().unwrap().success());
    assert_eq!(
        fs::read_to_string(&log).unwrap(),
        "xcodebuild [-scheme] [It's] [-destination] [platform=macOS] [build]\n\
             hashing=1\n\
             My App [--greeting] [hi there]\n\
             GREETING=hello hashing=\n\
             stopped\n"
    );
}

/// A Stop that lands just as the build succeeds (here the stub `xcodebuild` ignores the group's
/// SIGINT and exits 0) ends the run instead of launching the app.
#[cfg(unix)]
#[test]
fn a_stop_as_the_build_ends_launches_nothing() {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    let dir = tempfile::tempdir().unwrap();
    let launched = dir.path().join("launched");
    let stub = |tool: &str, body: &str| {
        let path = dir.path().join(tool);
        fs::write(&path, format!("#!{SCRIPT_SHELL}\n{body}")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    };
    stub("xcodebuild", "trap '' INT; kill -INT 0\n");
    stub("open", "");
    stub("xcrun", "case \"$*\" in *' launch '*) touch \"$LAUNCHED\" ;; esac\n");
    let app = Path::new("/dd/A.app");
    let none = BTreeMap::new();
    for script in [
        device_launch_script(&[], "D1", "Test iPhone", app, "dev.example.App", &none),
        launch_script(&[], "U1", app, "dev.example.App", false, &none),
    ] {
        let status = std::process::Command::new(SCRIPT_SHELL)
            .args(["-c", &script, "xcode-run"])
            .env("PATH", format!("{}:/usr/bin:/bin", dir.path().display()))
            .env("LAUNCHED", &launched)
            .process_group(0)
            .status()
            .unwrap();
        assert_eq!(status.signal(), Some(libc::SIGINT), "{script}");
        assert!(!launched.exists(), "{script}");
    }
}

/// Runs the script against stub `xcodebuild`, `xcrun` and `open` that log their arguments; the
/// stub `simctl launch` runs until it gets SIGTERM, which a Stop's SIGINT must turn into.
#[cfg(unix)]
#[test]
fn launch_script_builds_installs_launches_and_stops_the_app() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("log");
    let stub = |tool: &str, then: &str| {
        let path = dir.path().join(tool);
        let body = format!(
            "#!{SCRIPT_SHELL}\nprintf '{tool}' >> \"$LOG\"; printf ' [%s]' \"$@\" >> \"$LOG\"; echo >> \"$LOG\"\n{then}"
        );
        fs::write(&path, body).unwrap();
        ide_core::script::make_executable(&path);
    };
    stub("xcodebuild", "echo \"hashing=$SWIFT_DETERMINISTIC_HASHING\" >> \"$LOG\"\n");
    stub("open", "");
    stub(
        "xcrun",
        "[ \"$2\" = launch ] || exit 0\ntrap 'echo terminated >> \"$LOG\"; exit 0' TERM\nwhile :; do sleep 0.05; done\n",
    );
    // The log stream runs alongside the other calls: it logs its arguments to its own file.
    let xcrun = dir.path().join("xcrun");
    let body = fs::read_to_string(&xcrun).unwrap().replacen(
        '\n',
        "\n[ \"$2\" != spawn ] || { printf ' [%s]' \"$@\" > \"$LOG.spawn\"; echo 'Filtering the log data'; \
             while :; do sleep 0.05; done; }\n",
        1,
    );
    fs::write(&xcrun, body).unwrap();
    let build = ["-project".to_owned(), "My App.xcodeproj".to_owned(), "-scheme".to_owned(), "It's".to_owned()];
    // dash drops a variable whose name has a dot, so the launch gets it from `env`.
    let env = ["SIMCTL_CHILD_com.example.mode", "SIMCTL_CHILD_GREETING"].map(|k| (k.to_owned(), "it's".to_owned()));
    let script =
        launch_script(&build, "U1", Path::new("/dd/My App.app"), "dev.example.App", false, &BTreeMap::from(env));
    assert!(script.contains("\nenv 'SIMCTL_CHILD_com.example.mode=it'\\''s' xcrun simctl launch "), "{script}");
    let mut child = std::process::Command::new(SCRIPT_SHELL)
        .args(["-c", &script, "xcode-run", "--greeting", "hi there"])
        .env("PATH", format!("{}:/usr/bin:/bin", dir.path().display()))
        .env("LOG", &log)
        .spawn()
        .unwrap();
    let launched = || fs::read_to_string(&log).unwrap_or_default().contains("[launch]");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !launched() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    std::thread::sleep(std::time::Duration::from_millis(200));
    unsafe { libc::kill(child.id() as i32, libc::SIGINT) };
    assert!(child.wait().unwrap().success());
    assert_eq!(
        fs::read_to_string(&log).unwrap(),
        "xcodebuild [-project] [My App.xcodeproj] [-scheme] [It's] [build]\n\
             hashing=1\n\
             xcrun [simctl] [bootstatus] [U1] [-b]\n\
             open [-a] [Simulator]\n\
             xcrun [simctl] [install] [U1] [/dd/My App.app]\n\
             xcrun [simctl] [launch] [--console-pty] [--terminate-running-process] [U1] [dev.example.App] [--greeting] [hi there]\n\
             terminated\n"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("log.spawn")).unwrap(),
        " [simctl] [spawn] [U1] [log] [stream] [--style] [compact] [--predicate] \
             [process == \"runningboardd\" AND (eventMessage CONTAINS \"termination reported by launchd\" \
             OR eventMessage BEGINSWITH \"Now tracking process\")]"
    );
}

/// A Stop whose SIGTERM `simctl launch` never acts on (the app was held by a debugger) still
/// ends the run: the app is terminated through the simulator and `simctl` is killed.
#[cfg(unix)]
#[test]
fn a_stop_ends_a_launch_that_ignores_sigterm() {
    use std::os::unix::process::CommandExt;
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("log");
    let stub = |tool: &str, then: &str| {
        let path = dir.path().join(tool);
        let body = format!(
            "#!{SCRIPT_SHELL}\nprintf '{tool}' >> \"$LOG\"; printf ' [%s]' \"$@\" >> \"$LOG\"; echo >> \"$LOG\"\n{then}"
        );
        fs::write(&path, body).unwrap();
        ide_core::script::make_executable(&path);
    };
    stub("xcodebuild", "");
    stub("open", "");
    stub("xcrun", "[ \"$2\" = launch ] || exit 0\ntrap '' TERM\nwhile :; do sleep 0.05; done\n");
    let script = launch_script(&[], "U1", Path::new("/dd/A.app"), "dev.example.App", false, &BTreeMap::new());
    let mut child = std::process::Command::new(SCRIPT_SHELL)
        .args(["-c", &script, "xcode-run"])
        .env("PATH", format!("{}:/usr/bin:/bin", dir.path().display()))
        .env("LOG", &log)
        .process_group(0)
        .spawn()
        .unwrap();
    let launched = || fs::read_to_string(&log).unwrap_or_default().contains("[launch]");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !launched() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    std::thread::sleep(std::time::Duration::from_millis(200));
    let stopped = std::time::Instant::now();
    unsafe { libc::kill(child.id() as i32, libc::SIGINT) };
    let deadline = stopped + std::time::Duration::from_secs(15);
    while child.try_wait().unwrap().is_none() {
        if std::time::Instant::now() >= deadline {
            // The stub `simctl` ignores SIGTERM: take its whole group down with the script.
            unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
            let _ = child.wait();
            panic!("the run never ended after Stop");
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(stopped.elapsed() < std::time::Duration::from_secs(8), "ended after {:?}", stopped.elapsed());
    assert!(fs::read_to_string(&log).unwrap().ends_with("xcrun [simctl] [terminate] [U1] [dev.example.App]\n"));
}

/// The device script builds, installs and launches through devicectl, turns a Stop's SIGINT
/// into a SIGTERM to it, and adds the locked-device hint only when devicectl itself failed to launch.
#[cfg(unix)]
#[test]
fn device_launch_script_installs_launches_and_explains_a_failed_launch() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("log");
    let stub = |tool: &str, then: &str| {
        let path = dir.path().join(tool);
        let body = format!(
            "#!{SCRIPT_SHELL}\nprintf '{tool}' >> \"$LOG\"; printf ' [%s]' \"$@\" >> \"$LOG\"; echo >> \"$LOG\"\n{then}"
        );
        fs::write(&path, body).unwrap();
        ide_core::script::make_executable(&path);
    };
    stub("xcodebuild", "");
    // `launch` writes its JSON result to the path after `--json-output` ($8), then either
    // fails at once or runs until a SIGINT reaches it.
    stub(
        "xcrun",
        "[ \"$4\" = launch ] || exit 0\n\
             printf '{\"info\" : {\"outcome\" : \"%s\"}}' \"$OUTCOME\" > \"$8\"\n\
             [ \"$OUTCOME\" = success ] || { echo 'ERROR: the device was not unlocked' >&2; exit 1; }\n\
             trap 'echo terminated >> \"$LOG\"; exit 0' TERM\n\
             while :; do sleep 0.05; done\n",
    );
    let build = ["-project".to_owned(), "App.xcodeproj".to_owned()];
    let script = device_launch_script(
        &build,
        "00008110-AAA",
        "Test iPhone",
        Path::new("/dd/My App.app"),
        "dev.example.App",
        &BTreeMap::new(),
    );
    let run = |outcome: &str| {
        let _ = fs::remove_file(&log);
        std::process::Command::new(SCRIPT_SHELL)
            .args(["-c", &script, "xcode-run", "--greeting", "hi there"])
            .env("PATH", format!("{}:/usr/bin:/bin", dir.path().display()))
            .env("LOG", &log)
            .env("OUTCOME", outcome)
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    };

    let failed = run("failed").wait_with_output().unwrap();
    assert_eq!(failed.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&failed.stderr),
        "ERROR: the device was not unlocked\n\
             Could not launch the app on Test iPhone. If it is locked, unlock it and run again.\n"
    );

    let child = run("success");
    let launched = || fs::read_to_string(&log).unwrap_or_default().contains("[launch]");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !launched() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    std::thread::sleep(std::time::Duration::from_millis(200));
    unsafe { libc::kill(child.id() as i32, libc::SIGINT) };
    let stopped = child.wait_with_output().unwrap();
    assert!(stopped.status.success());
    assert_eq!(String::from_utf8_lossy(&stopped.stderr), "");
    let log = fs::read_to_string(&log).unwrap();
    let json = log.split("[--json-output] [").nth(1).unwrap().split(']').next().unwrap().to_owned();
    assert_eq!(
        log,
        format!(
            "xcodebuild [-project] [App.xcodeproj] [-allowProvisioningUpdates] [build]\n\
                 xcrun [devicectl] [device] [install] [app] [--device] [00008110-AAA] [/dd/My App.app]\n\
                 xcrun [devicectl] [device] [process] [launch] [--console] [--terminate-existing] [--json-output] [{json}] \
                 [--device] [00008110-AAA] [dev.example.App] [--] [--greeting] [hi there]\n\
                 terminated\n"
        )
    );
    assert!(!Path::new(&json).exists(), "the launch result file is removed");
}

/// A debug launch passes `--wait-for-debugger` and prints the pid of the suspended app (not of
/// a running copy, nor of a process outside its bundle) right away, while simctl keeps running.
#[cfg(unix)]
#[test]
fn a_debug_launch_waits_for_the_debugger_and_prints_the_apps_pid() {
    use std::io::{BufRead, BufReader};
    let dir = tempfile::tempdir().unwrap();
    let stub = |tool: &str, body: &str| {
        let path = dir.path().join(tool);
        fs::write(&path, format!("#!{SCRIPT_SHELL}\n{body}")).unwrap();
        ide_core::script::make_executable(&path);
    };
    stub("xcodebuild", "");
    stub("open", "");
    stub(
        "xcrun",
        "case \"$2\" in\n\
             get_app_container) echo /apps/A.app ;;\n\
             launch) echo \"$@\" > \"$LOG\"; trap 'exit 0' TERM; while :; do sleep 0.05; done ;;\n\
             esac\n",
    );
    stub("ps", "printf ' 41 S /apps/A.app/A\\n 42 Ts /apps/B.app/B\\n 43 Ts /apps/A.app/A\\n'\n");
    let script = launch_script(&[], "U1", Path::new("/dd/A.app"), "dev.example.App", true, &BTreeMap::new());
    let log = dir.path().join("log");
    let mut child = std::process::Command::new(SCRIPT_SHELL)
        .args(["-c", &script, "xcode-run"])
        .env("PATH", format!("{}:/usr/bin:/bin", dir.path().display()))
        .env("LOG", &log)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
    assert_eq!(line, "dev.example.App: 43\n");
    assert_eq!(
        fs::read_to_string(&log).unwrap(),
        "simctl launch --console-pty --terminate-running-process --wait-for-debugger U1 dev.example.App\n"
    );
    unsafe { libc::kill(child.id() as i32, libc::SIGINT) };
    assert!(child.wait().unwrap().success());
    assert!(
        !launch_script(&[], "U1", Path::new("/A.app"), "a.b", false, &BTreeMap::new()).contains("--wait-for-debugger")
    );
}

/// `simctl launch` exits 0 however the app ended: the run takes the app's wait status from the
/// simulator's log instead. A crash says so and links the app's crash report, a kill is not
/// called a crash, an exit code passes through, and without a logged status the run ends as
/// `simctl` did.
#[cfg(unix)]
#[test]
fn a_run_ends_with_how_the_app_ended() {
    let dir = tempfile::tempdir().unwrap();
    let reports = dir.path().join("Library/Logs/DiagnosticReports");
    fs::create_dir_all(&reports).unwrap();
    let stub = |tool: &str, body: &str| {
        let path = dir.path().join(tool);
        fs::write(&path, format!("#!{SCRIPT_SHELL}\n{body}")).unwrap();
        ide_core::script::make_executable(&path);
    };
    stub("xcodebuild", "");
    stub("open", "");
    // `log stream` prints its header and an earlier copy of the app (pid 40); once the app
    // was launched, its start (pid 42), the end of the earlier copy (the install closed it)
    // and `$EXIT_LINE`. The crashed app's report (and one of another pid) show up in the
    // reports folder; it is newer than the launch, which file times that advance in steps of some
    // milliseconds do not show at once.
    stub(
        "xcrun",
        "case \"$2\" in\n\
             spawn) echo $$ > \"$HOME/watcher\"\n\
             printf 'Filtering the log data\\nNow tracking process: [app<dev.example.App((null))>:40]\\n'\n\
             while [ ! -f \"$HOME/launched\" ]; do sleep 0.05; done\n\
             printf 'Now tracking process: [app<dev.example.App((null))>:42]\\n'\n\
             printf '[app<dev.example.App((null))>:40] termination reported by launchd (2, 9, 9)\\n'\n\
             [ -z \"$EXIT_LINE\" ] || echo \"$EXIT_LINE\"\n\
             while :; do sleep 0.05; done ;;\n\
             launch) touch \"$HOME/launched\"; echo 'Fatal error: Index out of range' >&2\n\
             [ -z \"$REPORT\" ] || {\n\
             printf '{}\\n{\\n  \"pid\" : 4200,\\n}' > \"$HOME/Library/Logs/DiagnosticReports/Other.ips\"\n\
             report=\"$HOME/Library/Logs/DiagnosticReports/$REPORT\"\n\
             until [ \"$report\" -nt \"$HOME/launched\" ]; do printf '{}\\n{\\n  \"pid\" : 42,\\n}' > \"$report\"; done; }\n\
             exit \"$SIMCTL_STATUS\" ;;\n\
             esac\n",
    );
    let script = launch_script(&[], "U1", Path::new("/dd/A.app"), "dev.example.App", false, &BTreeMap::new());
    let run = |exit_line: &str, report: &str, simctl_status: i32| {
        let _ = fs::remove_file(dir.path().join("launched"));
        for entry in fs::read_dir(&reports).unwrap() {
            fs::remove_file(entry.unwrap().path()).unwrap();
        }
        let out = std::process::Command::new(SCRIPT_SHELL)
            .args(["-c", &script, "xcode-run"])
            .env("PATH", format!("{}:/usr/bin:/bin", dir.path().display()))
            .env("HOME", dir.path())
            .env("EXIT_LINE", exit_line)
            .env("REPORT", report)
            .env("SIMCTL_STATUS", simctl_status.to_string())
            .output()
            .unwrap();
        assert_ended(&dir.path().join("watcher"));
        (out.status.code(), String::from_utf8_lossy(&out.stderr).into_owned())
    };
    let ended =
        |status: u32| format!("[app<dev.example.App((null))>:42] termination reported by launchd (2, 5, {status})");

    let report = reports.join("A-2026-12-02-160707.ips");
    assert_eq!(
        run(&ended(5), "A-2026-12-02-160707.ips", 0),
        (
            Some(133),
            format!("Fatal error: Index out of range\nApp crashed (SIGTRAP)\nCrash report: {}:1\n", report.display())
        )
    );
    assert_eq!(
        run(&ended(9), "", 0).1,
        "Fatal error: Index out of range\nApp terminated (SIGKILL)\n",
        "a kill is no crash and has no report to wait for"
    );
    assert_eq!(run(&ended(9), "", 0).0, Some(137));
    assert_eq!(run(&ended(3 << 8), "", 0), (Some(3), "Fatal error: Index out of range\n".to_owned()));
    assert_eq!(run(&ended(0), "", 0), (Some(0), "Fatal error: Index out of range\n".to_owned()));
    assert_eq!(run(&ended(0), "", 42), (Some(42), "Fatal error: Index out of range\n".to_owned()));
    assert_eq!(run("", "", 0), (Some(0), "Fatal error: Index out of range\n".to_owned()));
}

/// Waits up to 2 s for the process whose pid `file` holds to be gone.
#[cfg(unix)]
fn assert_ended(file: &Path) {
    let pid: i32 = fs::read_to_string(file).unwrap().trim().parse().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while unsafe { libc::kill(pid, 0) } == 0 {
        assert!(std::time::Instant::now() < deadline, "the log stream {pid} outlived the run");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// The exit status of the process group led by `child`; after `secs` seconds the group is killed
/// and the test fails with `what`.
#[cfg(unix)]
fn wait_for_group(child: &mut std::process::Child, secs: u64, what: &str) -> std::process::ExitStatus {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(secs);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        if std::time::Instant::now() >= deadline {
            unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
            let _ = child.wait();
            panic!("the run script did not end within {secs} s {what}");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// The log stream starts before the build and ends with the run however it ends: a failed
/// build, or a Stop (SIGINT to the run's process group, which a background job ignores)
/// during the build. The run still ends as the build did.
#[cfg(unix)]
#[test]
fn the_log_stream_ends_with_a_failed_or_stopped_build() {
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    let dir = tempfile::tempdir().unwrap();
    let stub = |tool: &str, body: &str| {
        let path = dir.path().join(tool);
        fs::write(&path, format!("#!{SCRIPT_SHELL}\n{body}")).unwrap();
        ide_core::script::make_executable(&path);
    };
    stub("xcrun", "[ \"$2\" = spawn ] || exit 0\necho $$ > \"$HOME/watcher\"\nwhile :; do sleep 0.05; done\n");
    // Ends on SIGINT as xcodebuild does. Without the trap, bash (macOS's sh) would carry on when the
    // signal came while a command it waits for ended by itself (`touch`, a `sleep`): it takes that
    // command to have handled it.
    stub(
        "xcodebuild",
        "trap 'exit 130' INT\nwhile [ ! -f \"$HOME/watcher\" ]; do sleep 0.02; done\ntouch \"$HOME/building\"\n[ -z \"$FAIL\" ] || exit 65\nwhile :; do sleep 0.05; done\n",
    );
    let script = launch_script(&[], "U1", Path::new("/dd/A.app"), "dev.example.App", false, &BTreeMap::new());
    let run = |fail: &str| {
        let _ = fs::remove_file(dir.path().join("building"));
        let _ = fs::remove_file(dir.path().join("watcher"));
        std::process::Command::new(SCRIPT_SHELL)
            .args(["-c", &script, "xcode-run"])
            .env("PATH", format!("{}:/usr/bin:/bin", dir.path().display()))
            .env("HOME", dir.path())
            .env("FAIL", fail)
            .process_group(0)
            .spawn()
            .unwrap()
    };

    let mut child = run("1");
    assert_eq!(wait_for_group(&mut child, 20, "after a failed build").code(), Some(65));
    assert_ended(&dir.path().join("watcher"));

    let mut child = run("");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !dir.path().join("building").exists() {
        if std::time::Instant::now() >= deadline {
            unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
            let _ = child.wait();
            panic!("the build did not start within 10 s");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    unsafe { libc::kill(-(child.id() as i32), libc::SIGINT) };
    assert_eq!(wait_for_group(&mut child, 20, "after a Stop during the build").signal(), Some(libc::SIGINT));
    assert_ended(&dir.path().join("watcher"));
}
