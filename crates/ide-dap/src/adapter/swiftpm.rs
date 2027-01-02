//! SwiftPM launch integration: a launch request may carry
//! `"swiftpm": {"product": "greet", "buildArgs": ["-c", "release"]}` instead of `program`.
//! The run configuration's before launch task has built the product; this asks
//! `swift build <buildArgs> --show-bin-path` where it went (`.build/<triple>/<configuration>`,
//! or wherever `--scratch-path` / `--build-path` put it) and launches it from there.
//! With `"argument": "<placeholder>"` the built product (a test bundle that `xctest` loads) replaces that
//! placeholder in `args` instead.
//!
//! The product of a test launch is `"<Package>PackageTests.xctest"`, the one bundle the `native` build system makes.
//! `swiftbuild`, the default since Swift 6.4, makes one per test target, `<Target>.xctest`: `"testModule"` names the
//! target's module, and what the build left there decides. `"testBinary": true` asks for the binary inside a bundle.

use crate::adapter::find_binary;
use ide_core::{IdeError, IdeResult};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Stdio;

/// `swift build` arguments that print the bin path for `buildArgs` without building.
pub fn bin_path_args(swiftpm: &Value) -> Vec<String> {
    let mut args = vec!["build".to_owned()];
    if let Some(a) = swiftpm.get("buildArgs").and_then(Value::as_array) {
        args.extend(a.iter().filter_map(|v| v.as_str().map(str::to_owned)));
    }
    args.push("--show-bin-path".into());
    args
}

/// The built product of `swiftpm` (see the module docs).
pub async fn program(cwd: &Path, swiftpm: &Value, cancel: &ide_core::CancellationToken) -> IdeResult<PathBuf> {
    let product = swiftpm
        .get("product")
        .and_then(Value::as_str)
        .filter(|p| !p.is_empty())
        .ok_or_else(|| IdeError::invalid("the SwiftPM launch names no product"))?;
    let swift = find_binary("swift", cwd).ok_or_else(|| IdeError::unavailable("`swift` not found on PATH"))?;
    let args = bin_path_args(swiftpm);
    let mut cmd = tokio::process::Command::new(swift);
    cmd.current_dir(cwd);
    ide_core::process::prepare(cmd.as_std_mut());
    cmd.args(&args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let out = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(IdeError::cancelled()),
        out = cmd.output() => out.map_err(|e| IdeError::unavailable(format!("failed to run swift: {e}")))?,
    };
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(IdeError::invalid(format!("swift {} failed: {}", args.join(" "), err.trim())));
    }
    // The bin path is the last line: SwiftPM may print warnings about the manifest first.
    let stdout = String::from_utf8_lossy(&out.stdout);
    let dir = stdout.lines().map(str::trim).rfind(|l| !l.is_empty()).unwrap_or_default();
    if dir.is_empty() {
        return Err(IdeError::invalid("swift build --show-bin-path printed no path"));
    }
    let dir = cwd.join(dir);
    if product.ends_with(".xctest") {
        return test_product(&dir, product, swiftpm);
    }
    Ok(dir.join(product_filename(product, cfg!(windows) && swiftpm.get("argument").is_none())))
}

/// The test bundle (an executable file off macOS) in the build folder `dir`; see the module docs.
fn test_product(dir: &Path, product: &str, swiftpm: &Value) -> IdeResult<PathBuf> {
    let mut bundles: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.ends_with(".xctest"))
        .collect();
    bundles.sort();
    let stem = |bundle: &str| bundle.trim_end_matches(".xctest").to_owned();
    // A module is named after its target with every other character as `_`.
    let module = |bundle: &str| stem(bundle).replace(|c: char| !c.is_alphanumeric(), "_");
    let wanted = swiftpm.get("testModule").and_then(Value::as_str);
    let of_target = bundles.iter().find(|b| wanted.is_some_and(|w| module(b) == w));
    let bundle = match of_target.or_else(|| bundles.iter().find(|b| *b == product)) {
        Some(bundle) => bundle,
        None if bundles.is_empty() => {
            return Err(IdeError::not_found(format!("swift build made no test bundle in {}", dir.display())));
        }
        // Without a target to go by, the only bundle there is.
        None if wanted.is_none() && bundles.len() == 1 => &bundles[0],
        None => {
            let what = wanted.map_or("Debug one test, suite or file: each test target has".to_owned(), |w| {
                format!("No test bundle of {w}: the build has")
            });
            return Err(IdeError::not_found(format!("{what} {} in {}", bundles.join(", "), dir.display())));
        }
    };
    let path = dir.join(bundle);
    Ok(if swiftpm.get("testBinary").and_then(Value::as_bool) == Some(true) {
        path.join("Contents/MacOS").join(stem(bundle))
    } else {
        path
    })
}

/// SwiftPM's BuildParameters.binaryRelativePath uses .xctest for test products on
/// every non-Darwin target, including Windows. Only ordinary executables get the platform suffix.
fn product_filename(product: &str, windows: bool) -> String {
    if windows && !product.ends_with(".xctest") { format!("{product}.exe") } else { product.to_owned() }
}

/// Puts the built product into the launch arguments: as the program, or in place of `swiftpm.argument` in `args`.
pub fn apply(arguments: &mut Value, swiftpm: &Value, built: &Path) {
    let built = built.to_string_lossy();
    match swiftpm.get("argument").and_then(Value::as_str) {
        Some(placeholder) => {
            for a in arguments.get_mut("args").and_then(Value::as_array_mut).into_iter().flatten() {
                if a.as_str() == Some(placeholder) {
                    *a = Value::from(built.as_ref());
                }
            }
        }
        None => arguments["program"] = Value::from(built.as_ref()),
    }
}

/// lldb-dap gives the disassembly of a function instead of its source for some stops in Swift code (`#expect`), with
/// a line of that text.
pub fn stop_at_the_source(arguments: &mut Value) {
    let mut commands = vec![Value::from("settings set stop-disassembly-display never")];
    if let Some(Value::Array(own)) = arguments.get("initCommands") {
        commands.extend(own.iter().cloned());
    }
    arguments["initCommands"] = commands.into();
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_test_bundle_is_the_one_the_build_system_made() {
        let build = |names: &[&str]| {
            let dir = tempfile::tempdir().unwrap();
            names.iter().for_each(|n| std::fs::create_dir(dir.path().join(n)).unwrap());
            dir
        };
        let found = |dir: &tempfile::TempDir, extra: Value| {
            test_product(dir.path(), "TallyPackageTests.xctest", &extra)
                .map(|p| p.strip_prefix(dir.path()).unwrap().to_string_lossy().replace('\\', "/"))
                .map_err(|e| e.message)
        };
        let native = build(&["TallyPackageTests.xctest", "Tally.build"]);
        let swiftbuild = build(&["Tally-UI-Tests.xctest", "TallyTests.xctest"]);
        let target = |module: &str| json!({ "testModule": module });
        assert_eq!(found(&native, target("TallyTests")).unwrap(), "TallyPackageTests.xctest");
        assert_eq!(found(&native, json!({})).unwrap(), "TallyPackageTests.xctest");
        assert_eq!(found(&swiftbuild, target("TallyTests")).unwrap(), "TallyTests.xctest");
        assert_eq!(found(&swiftbuild, target("Tally_UI_Tests")).unwrap(), "Tally-UI-Tests.xctest");
        let binary = json!({ "testModule": "TallyTests", "testBinary": true });
        assert_eq!(found(&swiftbuild, binary.clone()).unwrap(), "TallyTests.xctest/Contents/MacOS/TallyTests");
        let inside = "TallyPackageTests.xctest/Contents/MacOS/TallyPackageTests";
        assert_eq!(found(&native, binary).unwrap(), inside);
        assert_eq!(found(&build(&["OnlyTests.xctest"]), json!({})).unwrap(), "OnlyTests.xctest");
        let several = found(&swiftbuild, json!({})).unwrap_err();
        assert!(several.contains("Tally-UI-Tests.xctest, TallyTests.xctest"), "{several}");
        assert!(found(&swiftbuild, target("Other")).unwrap_err().contains("No test bundle of Other"));
        assert!(found(&build(&[]), target("TallyTests")).unwrap_err().contains("made no test bundle"));
    }

    #[test]
    fn asks_swift_build_for_the_bin_path_of_the_run_configurations_build() {
        assert_eq!(bin_path_args(&json!({"product": "greet"})), ["build", "--show-bin-path"]);
        assert_eq!(
            bin_path_args(&json!({"product": "greet", "buildArgs": ["-c", "release"]})),
            ["build", "-c", "release", "--show-bin-path"]
        );
    }

    #[test]
    fn windows_swiftpm_products_use_exe_but_test_binaries_keep_their_xctest_suffix() {
        assert_eq!(product_filename("greet", true), "greet.exe");
        assert_eq!(product_filename("SpotPackageTests.xctest", true), "SpotPackageTests.xctest");
        assert_eq!(product_filename("greet", false), "greet");
    }

    #[test]
    fn a_test_bundle_goes_where_its_placeholder_is() {
        let built = Path::new("/p/.b/release/PPackageTests.xctest");
        let mut arguments = json!({"program": "/usr/bin/xctest", "args": ["-XCTest", "M.C/t", "${bundle}"]});
        apply(&mut arguments, &json!({"product": "PPackageTests.xctest", "argument": "${bundle}"}), built);
        assert_eq!(
            arguments,
            json!({"program": "/usr/bin/xctest", "args": ["-XCTest", "M.C/t", "/p/.b/release/PPackageTests.xctest"]})
        );
        let mut arguments = json!({"program": "swift"});
        apply(&mut arguments, &json!({"product": "greet"}), Path::new("/p/greet"));
        assert_eq!(arguments["program"], "/p/greet");
    }
}
