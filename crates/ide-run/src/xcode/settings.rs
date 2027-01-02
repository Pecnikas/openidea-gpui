//! Build settings, destinations and products.

use super::{MAC, Progress, cached_settings};
use ide_core::cli_process::{CliTool, Decoding};
use ide_core::{CancellationToken, IdeError, IdeResult};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The `xcodebuild` arguments that pick what is built, and where, for a `kind = "xcode"`
/// configuration: its `container`, `scheme` and `configuration` params and the `-destination`
/// (`id=<udid>`, `platform=macOS`; None leaves it to the scheme). There is no `-derivedDataPath`:
/// a run builds where Xcode does, so Xcode's builds and the IDE's share one build folder, and the
/// build log that xcode-build-server's `build_root` reads (`buildServer.json`) is the latest of either.
pub fn build_args(params: &BTreeMap<String, String>, destination: Option<&str>) -> Result<Vec<String>, String> {
    let param = |key: &str| params.get(key).map(|v| v.trim()).filter(|v| !v.is_empty());
    let container = param("container").ok_or("No Xcode project or workspace is set")?;
    let scheme = param("scheme").ok_or("No scheme is set")?;
    let flag = if container.ends_with(".xcworkspace") { "-workspace" } else { "-project" };
    let mut args = vec![flag.to_owned(), container.to_owned(), "-scheme".to_owned(), scheme.to_owned()];
    if let Some(configuration) = param("configuration") {
        args.extend(["-configuration".to_owned(), configuration.to_owned()]);
    }
    if let Some(destination) = destination {
        args.extend(["-destination".to_owned(), destination.to_owned()]);
    }
    Ok(args)
}

/// The application targets' build settings in `xcodebuild -showBuildSettings -json` output.
fn app_settings(settings: &str) -> Result<Vec<serde_json::Value>, String> {
    settings_of(settings, "com.apple.product-type.application")
}

/// The build settings of the targets of `product_type`.
fn settings_of(settings: &str, product_type: &str) -> Result<Vec<serde_json::Value>, String> {
    let json: serde_json::Value =
        serde_json::from_str(settings).map_err(|e| format!("Unreadable build settings: {e}"))?;
    let targets = json.as_array().cloned().unwrap_or_default();
    Ok(targets
        .into_iter()
        .map(|mut t| t["buildSettings"].take())
        .filter(|b| b["PRODUCT_TYPE"] == product_type)
        .collect())
}

/// What the scheme can run: its applications, or without any its command-line tools.
pub(crate) fn products(settings: &str) -> Result<Vec<serde_json::Value>, String> {
    let apps = app_settings(settings)?;
    if apps.is_empty() { settings_of(settings, "com.apple.product-type.tool") } else { Ok(apps) }
}

/// The [`products`] built for the Mac.
pub(crate) fn mac_products(settings: &str) -> Result<Vec<serde_json::Value>, String> {
    Ok(products(settings)?.into_iter().filter(|b| b["PLATFORM_NAME"] == "macosx").collect())
}

/// Whether the scheme's first application or command-line tool runs on the Mac, from its `SUPPORTED_PLATFORMS` in
/// build settings read without a destination: it supports macOS but not the iOS Simulator, or
/// both and `simulator` is [`MAC`].
pub fn runs_on_mac(settings: &str, simulator: &str) -> Result<bool, String> {
    let products = products(settings)?;
    let app = products.first().ok_or("The scheme builds no application or command-line tool")?;
    let platforms: Vec<&str> = app["SUPPORTED_PLATFORMS"].as_str().unwrap_or_default().split_whitespace().collect();
    Ok(platforms.contains(&"macosx") && (simulator.trim() == MAC || !platforms.contains(&"iphonesimulator")))
}

/// The executable inside the built macOS `.app`, or the command-line tool: `TARGET_BUILD_DIR/EXECUTABLE_PATH`.
pub fn mac_executable(settings: &str) -> Result<PathBuf, String> {
    let products = mac_products(settings)?;
    let app = products.first().ok_or("The scheme builds no macOS application or command-line tool")?;
    let get =
        |key: &str| app[key].as_str().filter(|v| !v.is_empty()).ok_or(format!("The build settings have no {key}"));
    Ok(Path::new(get("TARGET_BUILD_DIR")?).join(get("EXECUTABLE_PATH")?))
}

/// The built `.app` and its bundle id, from `xcodebuild -showBuildSettings -json`: the
/// scheme's first application target for the iOS Simulator, or with `device` for an iPhone or
/// iPad, which runs only an app signed with a development team.
pub fn built_app(settings: &str, device: bool) -> Result<(PathBuf, String), String> {
    let apps = app_settings(settings)?;
    let (platform, target) =
        if device { ("iphoneos", "an iOS device") } else { ("iphonesimulator", "the iOS Simulator") };
    let Some(app) = apps.iter().find(|b| b["PLATFORM_NAME"] == platform) else {
        return Err(match apps.first().and_then(|b| b["PLATFORM_NAME"].as_str()) {
            Some(platform) => format!("The scheme builds an app for {platform}, not {target}"),
            None => "The scheme builds no application".to_owned(),
        });
    };
    let get =
        |key: &str| app[key].as_str().filter(|v| !v.is_empty()).ok_or(format!("The build settings have no {key}"));
    if device && app["CODE_SIGNING_ALLOWED"] == "NO" {
        return Err(format!(
            "{} is built unsigned (CODE_SIGNING_ALLOWED = NO), and an iOS device runs only signed apps",
            get("WRAPPER_NAME")?
        ));
    }
    if device && app["CODE_SIGN_STYLE"] == "Automatic" && get("DEVELOPMENT_TEAM").is_err() {
        return Err(format!(
            "Signing {} for a device needs a development team: choose one under Signing & Capabilities in Xcode",
            get("WRAPPER_NAME")?
        ));
    }
    Ok((Path::new(get("TARGET_BUILD_DIR")?).join(get("WRAPPER_NAME")?), get("PRODUCT_BUNDLE_IDENTIFIER")?.to_owned()))
}

/// The environment variable `xcodebuild` runs with, and its value. A project in the JSON5 format
/// (`project.xcproj`, Tuist's `projectFormat: .xcproj`) gets new GUIDs for a target's package
/// product build files in every process, from Swift's per-process hash seed. The build
/// description depends on them, so each `xcodebuild` created it again: 10 s or more of a
/// large workspace's build with nothing to do. A fixed seed lets it reuse the last one, as
/// Xcode's long-lived build service does.
pub const XCODEBUILD_ENV: (&str, &str) = ("SWIFT_DETERMINISTIC_HASHING", "1");

/// Adds [`XCODEBUILD_ENV`] to the environment of a configuration that runs `xcodebuild`.
pub fn set_xcodebuild_env(env: &mut BTreeMap<String, String>) {
    env.insert(XCODEBUILD_ENV.0.to_owned(), XCODEBUILD_ENV.1.to_owned());
}

/// `xcodebuild` with [`XCODEBUILD_ENV`] in a script; the app it launches doesn't get it.
pub(super) fn xcodebuild() -> String {
    format!("{}={} xcodebuild", XCODEBUILD_ENV.0, XCODEBUILD_ENV.1)
}

/// The `-destination` of a run of `params` on a Mac.
pub const MAC_DESTINATION: &str = "platform=macOS";

/// Runs `program` in `dir` and returns its stdout; a failure carries its stderr.
pub(crate) fn output(
    dir: &Path,
    program: &'static str,
    args: &[String],
    cancel: Option<&CancellationToken>,
) -> IdeResult<String> {
    let mut cmd = std::process::Command::new(program);
    cmd.args(args).current_dir(dir);
    let (success, stdout, stderr) = if let Some(cancel) = cancel {
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        let out = CliTool::new(program, Decoding::Utf8Lossy).run(cmd, Duration::from_secs(60 * 60), Some(cancel))?;
        (out.success, out.stdout, out.stderr)
    } else {
        let out = ide_core::process::prepare(&mut cmd)
            .output()
            .map_err(|e| IdeError::unavailable(format!("Cannot run {program}: {e}")))?;
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    if !success {
        return Err(IdeError::invalid(format!("{program} {} failed:\n{}", args.join(" "), stderr.trim())));
    }
    Ok(stdout)
}

/// A hash of the paths and modification times of the files in `dir` that decide build settings:
/// `project.pbxproj`, `contents.xcworkspacedata`, `*.xcscheme`, `*.xcconfig` and
/// `Package.resolved`, four levels deep, outside `Tuist` and the folders discovery skips
/// ([`ide_core::project_roots::is_skipped_dir`]). A change there (Tuist or XcodeGen regenerating
/// the project, an edited xcconfig) reads the settings again.
/// An xcconfig deeper than that, or an `#include` from outside `dir`, is missed until the IDE restarts.
pub fn project_stamp(dir: &Path) -> u64 {
    use std::hash::{Hash, Hasher};
    fn walk(dir: &Path, depth: u32, hasher: &mut std::collections::hash_map::DefaultHasher) {
        let Ok(entries) = fs::read_dir(dir) else { return };
        let mut entries: Vec<_> = entries.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                if depth > 1 && name != "Tuist" && !ide_core::project_roots::is_skipped_dir(&name) {
                    walk(&entry.path(), depth - 1, hasher);
                }
            } else if name == "project.pbxproj"
                || name == "contents.xcworkspacedata"
                || name == "Package.resolved"
                || name.ends_with(".xcscheme")
                || name.ends_with(".xcconfig")
            {
                entry.path().hash(hasher);
                meta.modified().ok().hash(hasher);
            }
        }
    }
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    // `App.xcodeproj/xcshareddata/xcschemes/App.xcscheme` is four levels below `dir`.
    walk(dir, 4, &mut hasher);
    hasher.finish()
}

/// `xcodebuild -showBuildSettings -json` of `params` for `destination`, read once while the
/// project's files are unchanged ([`project_stamp`]): a large workspace takes 10 s or more for it.
pub(super) fn build_settings(
    dir: &Path,
    params: &BTreeMap<String, String>,
    destination: Option<&str>,
    progress: Progress,
    cancel: Option<&CancellationToken>,
) -> IdeResult<String> {
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(IdeError::cancelled());
    }
    let args = [
        build_args(params, destination).map_err(IdeError::invalid)?,
        vec!["-showBuildSettings".into(), "-json".into()],
    ]
    .concat();
    cached_settings((dir.to_path_buf(), args.clone()), project_stamp(dir), || {
        let scheme = params.get("scheme").map_or("", |s| s.trim());
        progress(&format!("Reading the build settings of scheme {scheme}…"));
        let started = std::time::Instant::now();
        let settings = output(dir, "xcodebuild", &args, cancel)?;
        progress(&format!("Read the build settings in {:.1} s", started.elapsed().as_secs_f64()));
        Ok(settings)
    })
}
