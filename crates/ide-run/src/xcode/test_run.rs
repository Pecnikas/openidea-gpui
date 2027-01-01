//! Where a test action runs.

use super::{MAC, RESULT_BUNDLE_PARAM, SIMULATOR_PARAM, run_target};
use crate::xcode::settings::{MAC_DESTINATION, set_xcodebuild_env};
use std::fs;
use std::path::Path;

/// Completes an `xcodebuild test` launch: a simulator destination unless the configuration names
/// one, and a fresh `-resultBundlePath` under `bundles` (xcodebuild refuses an existing one). The
/// bundles of this configuration's earlier runs are removed. Run with Coverage names the bundle
/// itself in [`RESULT_BUNDLE_PARAM`]. `xcodebuild` runs with [`XCODEBUILD_ENV`].
pub fn prepare_test(config: &mut crate::RunConfig, dir: &Path, bundles: &Path) -> std::io::Result<()> {
    if !config.args.iter().any(|a| a == "-destination")
        && let Some(destination) = test_destination(dir, config)
    {
        config.args.extend(["-destination".to_owned(), destination]);
    }
    set_xcodebuild_env(&mut config.env);
    if let Some(at) = config.args.iter().position(|a| a == "-resultBundlePath") {
        config.args.drain(at..(at + 2).min(config.args.len()));
    }
    if let Some(bundle) = config.extras.params.get(RESULT_BUNDLE_PARAM).cloned() {
        config.args.extend(["-resultBundlePath".to_owned(), bundle]);
        return Ok(());
    }
    let prefix: String = config.id.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    fs::create_dir_all(bundles)?;
    for entry in fs::read_dir(bundles)?.flatten() {
        if entry.file_name().to_string_lossy().starts_with(&format!("{prefix}-")) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis();
    let bundle = bundles.join(format!("{prefix}-{stamp}.xcresult"));
    config.args.extend(["-resultBundlePath".to_owned(), bundle.to_string_lossy().into_owned()]);
    Ok(())
}

/// Where `xcodebuild test` of `config` runs: where a run of its scheme builds ([`run_target`]), for the
/// simulator the toolbar chose ([`SIMULATOR_PARAM`]), so a Mac app's scheme is tested on the Mac. A scheme
/// without an application keeps the chosen simulator, else the default one.
fn test_destination(dir: &Path, config: &crate::RunConfig) -> Option<String> {
    let mut params = config.extras.params.clone();
    for (flag, key) in [
        ("-workspace", "container"),
        ("-project", "container"),
        ("-scheme", "scheme"),
        ("-configuration", "configuration"),
    ] {
        if let Some(value) = config.args.iter().position(|a| a == flag).and_then(|at| config.args.get(at + 1)) {
            params.insert(key.to_owned(), value.clone());
        }
    }
    if let Ok((destination, _)) = run_target(dir, &params, &|_| {}, None) {
        return Some(destination);
    }
    match params.get(SIMULATOR_PARAM).map(|s| s.trim()).filter(|s| !s.is_empty()) {
        Some(MAC) => Some(MAC_DESTINATION.to_owned()),
        Some(udid) => Some(format!("id={udid}")),
        None => default_simulator(dir).map(|udid| format!("id={udid}")),
    }
}

/// The booted iOS simulator, otherwise the first iPhone of the newest iOS runtime. `dir` (inside
/// the project) picks the project's Xcode.
pub fn default_simulator(dir: &Path) -> Option<String> {
    let mut cmd = std::process::Command::new("xcrun");
    cmd.args(["simctl", "list", "devices", "available", "-j"]).current_dir(dir);
    let out = ide_core::process::prepare(&mut cmd).output().ok()?;
    pick_simulator(&String::from_utf8_lossy(&out.stdout))
}

/// The same rule as the toolbar's default (`currentIosSimulator`), over the same ordering.
pub(super) fn pick_simulator(json: &str) -> Option<String> {
    let list = crate::xcode::simulator::parse_list(json).ok()?;
    list.iter()
        .find(|d| d.state == "Booted")
        .or_else(|| list.iter().find(|d| d.name.starts_with("iPhone")))
        .map(|d| d.udid.clone())
}
