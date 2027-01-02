//! Xcode schemes read straight from the `.xcscheme` files of the `.xcodeproj` / `.xcworkspace`
//! bundles at a project root. A project without any (a new or XcodeGen project whose schemes
//! Xcode autocreates) gets one per target, read from its `project.pbxproj`.
//!
//! A scheme's run configuration builds it for the iOS Simulator and launches the app there with
//! `simctl`, for a connected iPhone or iPad and launches it there with `devicectl`, or, for a
//! macOS app, builds it for the Mac and runs its executable;
//! [`prepare`] turns the configuration into that process when it starts.

mod console;
mod launch_script;
mod schemes;
mod settings;
pub mod simulator;
mod test_run;
pub mod test_targets;
#[cfg(test)]
mod tests;
pub mod xcode_clean;
pub mod xcode_index;
pub mod xcode_mac;

pub use console::{RunOutputSplit, SplitOutput};
use ide_core::{CancellationToken, IdeError, IdeResult};
use launch_script::{SCRIPT_SHELL, device_unready, sh_quote};
pub use launch_script::{device_launch_script, launch_script, mac_build_script, mac_launch_script};
pub use schemes::{XcodeScheme, is_pods_dir, parse_scheme, root_workspace, schemes};
pub use settings::{
    MAC_DESTINATION, XCODEBUILD_ENV, build_args, built_app, mac_executable, project_stamp, runs_on_mac,
    set_xcodebuild_env,
};
use settings::{build_settings, output};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use test_run::pick_simulator;
pub use test_run::{default_simulator, prepare_test};

/// The run configuration parameter that holds the simulator's UDID. Empty means
/// [`default_simulator`]: the one place a device selector can feed its choice into.
/// [`MAC`] runs an app that supports both on the Mac instead.
pub const SIMULATOR_PARAM: &str = "simulator";

/// The result bundle an `xcodebuild test` launch writes, when the caller reads it afterwards.
pub const RESULT_BUNDLE_PARAM: &str = "resultBundle";

/// Set (to anything but empty) by Debug: the app is launched suspended
/// (`simctl launch --wait-for-debugger`) until the debugger attaches to the pid simctl prints. For the Mac the
/// scheme is only built, and the debugger launches the product ([`crate::xcode_mac`]).
pub const WAIT_FOR_DEBUGGER_PARAM: &str = "waitForDebugger";

/// A pattern for `pgrep -f` that finds the process the tests of a `kind = "xcode-test"` configuration run in: Debug
/// holds that process as it appears, and attaches.
pub const TEST_PROCESS_PARAM: &str = "testProcess";

/// The [`SIMULATOR_PARAM`] value that runs a multiplatform app on the Mac.
pub const MAC: &str = "macos";

/// Reports a step of [`prepare`] to the run's console while no process is running yet.
pub type Progress<'a> = &'a dyn Fn(&str);

/// Build settings read by [`build_settings`], by working directory and `xcodebuild` arguments,
/// with the [`project_stamp`] they were read at.
type SettingsCache = HashMap<(PathBuf, Vec<String>), (u64, String)>;

static SETTINGS: LazyLock<Mutex<SettingsCache>> = LazyLock::new(Default::default);

/// `read()` (the settings for `key`), or what it returned before while the project's `stamp` is
/// unchanged. Failures are not kept.
fn cached_settings(
    key: (PathBuf, Vec<String>),
    stamp: u64,
    read: impl FnOnce() -> IdeResult<String>,
) -> IdeResult<String> {
    if let Some((at, settings)) = SETTINGS.lock().unwrap_or_else(|e| e.into_inner()).get(&key)
        && *at == stamp
    {
        return Ok(settings.clone());
    }
    let settings = read()?;
    SETTINGS.lock().unwrap_or_else(|e| e.into_inner()).insert(key, (stamp, settings.clone()));
    Ok(settings)
}

/// Where a run of `params` builds and the build settings for it: [`MAC_DESTINATION`] when the
/// scheme's app runs on the Mac ([`runs_on_mac`]), else `id=<udid>` of the configured simulator
/// or device, or the default simulator. A Clean Build Folder of the configuration uses the same
/// destination. The settings are read once for the simulator or device, which also tells whether
/// the app runs on the Mac instead; only a Mac app, or a scheme without that destination, reads
/// them again.
pub(crate) fn run_target(
    dir: &Path,
    params: &BTreeMap<String, String>,
    progress: Progress,
    cancel: Option<&CancellationToken>,
) -> IdeResult<(String, String)> {
    let simulator = params.get(SIMULATOR_PARAM).map_or("", String::as_str);
    let configured = Some(simulator.trim()).filter(|s| !s.is_empty() && *s != MAC).map(str::to_owned);
    let default = || {
        if cancel.is_some() {
            let args = ["simctl", "list", "devices", "available", "-j"].map(String::from);
            output(dir, "xcrun", &args, cancel).ok().and_then(|out| pick_simulator(&out))
        } else {
            default_simulator(dir)
        }
    };
    let udid = configured.or_else(|| (simulator.trim() != MAC).then(default).flatten());
    if let Some(udid) = &udid {
        let device = format!("id={udid}");
        if let Ok(settings) = build_settings(dir, params, Some(&device), progress, cancel)
            && !runs_on_mac(&settings, simulator).map_err(IdeError::invalid)?
        {
            return Ok((device, settings));
        }
    }
    if runs_on_mac(&build_settings(dir, params, None, progress, cancel)?, simulator).map_err(IdeError::invalid)? {
        return Ok((MAC_DESTINATION.to_owned(), build_settings(dir, params, Some(MAC_DESTINATION), progress, cancel)?));
    }
    let udid = udid.or_else(default);
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(IdeError::cancelled());
    }
    let udid = udid.ok_or_else(|| IdeError::unavailable("No iOS simulator is available"))?;
    let device = format!("id={udid}");
    Ok((device.clone(), build_settings(dir, params, Some(&device), progress, cancel)?))
}

/// The params of the configuration Run discovery lists first in `root` (its first scheme, built
/// through the root workspace): what Run builds unless another configuration is picked.
pub fn first_run_params(root: &Path) -> Option<BTreeMap<String, String>> {
    let mut out = Vec::new();
    crate::detect::xcode::detect(root, &mut out);
    out.into_iter().next().map(|c| c.extras.params)
}

/// Where a run of `params` builds ([`run_target`]).
pub fn destination(dir: &Path, params: &BTreeMap<String, String>) -> IdeResult<String> {
    Ok(run_target(dir, params, &|_| {}, None)?.0)
}

pub(crate) fn index_destination(
    dir: &Path,
    params: &BTreeMap<String, String>,
    cancel: &CancellationToken,
) -> IdeResult<String> {
    Ok(run_target(dir, params, &|_| {}, Some(cancel))?.0)
}

static ANY_HOST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether Xcode schemes run on this machine: on a Mac.
pub fn host_supported() -> bool {
    cfg!(target_os = "macos") || ANY_HOST.load(std::sync::atomic::Ordering::Relaxed)
}

/// Tests with stand-in Xcode tools run on every host.
#[doc(hidden)]
pub fn allow_any_host() {
    ANY_HOST.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Turns a `kind = "xcode"` configuration into the process that builds, installs and launches
/// its scheme on the simulator, or on the physical device whose UDID [`SIMULATOR_PARAM`] holds. `dir` is the run's working directory; it builds in Xcode's
/// DerivedData location ([`build_args`]). The configuration's environment reaches a simulator app as `SIMCTL_CHILD_*`.
/// A macOS app ([`runs_on_mac`]) is built for `platform=macOS` and run directly, with no simulator.
/// The steps that take a while before the process starts go to `progress`.
pub fn prepare(dir: &Path, config: &mut crate::RunConfig, progress: Progress) -> IdeResult<()> {
    if !host_supported() {
        return Err(IdeError::unavailable("Xcode schemes run on macOS only"));
    }
    let params = &config.extras.params;
    // A physical device that can't take the app says so before the build settings are read.
    let configured = params.get(SIMULATOR_PARAM).map(|s| s.trim()).filter(|s| !s.is_empty() && *s != MAC);
    let devices = simulator::devices(dir);
    if let Some(reason) = configured.and_then(|u| devices.iter().find(|d| d.udid == u)).and_then(device_unready) {
        return Err(IdeError::unavailable(reason));
    }
    let wait = xcode_mac::waits_for_debugger(params);
    // A Run falls back to a simulator here; a Debug on My Mac must not end up on another machine.
    if wait && params.get(SIMULATOR_PARAM).is_some_and(|s| s.trim() == MAC) {
        let settings = build_settings(dir, params, None, progress, None)?;
        if !runs_on_mac(&settings, MAC).map_err(IdeError::invalid)? {
            let scheme = params.get("scheme").map_or("", |s| s.trim());
            return Err(IdeError::unavailable(xcode_mac::not_for_mac(&settings, scheme)));
        }
    }
    let (destination, settings) = run_target(dir, params, progress, None)?;
    if destination == MAC_DESTINATION {
        let args = build_args(params, Some(MAC_DESTINATION)).map_err(IdeError::invalid)?;
        let executable = mac_executable(&settings).map_err(IdeError::invalid)?;
        let app_args = crate::import::split_args(params.get("arguments").map_or("", String::as_str));
        let script = if wait { mac_build_script(&args) } else { mac_launch_script(&args, &executable) };
        config.command = "/bin/sh".into();
        config.args = ["-c".to_owned(), script, "xcode-run".to_owned()].into_iter().chain(app_args).collect();
        let name = executable.file_name().map_or_else(|| executable.to_string_lossy(), |n| n.to_string_lossy());
        config.extras.display =
            Some(command_line(&args, "", &format!("{} {name}", if wait { "debug" } else { "launch" })));
        // Foundation buffers a GUI app's stdout when it is not a terminal; Xcode sets this too.
        config.env.entry("NSUnbufferedIO".to_owned()).or_insert_with(|| "YES".to_owned());
        return Ok(());
    }
    let udid = destination.trim_start_matches("id=").to_owned();
    let device = devices.into_iter().find(|d| d.udid == udid);
    let args = build_args(params, Some(&destination)).map_err(IdeError::invalid)?;
    let (app, bundle_id) = built_app(&settings, device.is_some()).map_err(IdeError::invalid)?;
    let app_args = crate::import::split_args(params.get("arguments").map_or("", String::as_str));
    if let Some(device) = device {
        if wait {
            return Err(IdeError::unavailable("Debugging an app on a physical device is not supported yet"));
        }
        let env = std::mem::take(&mut config.env);
        config.env = env.into_iter().map(|(k, v)| (format!("DEVICECTL_CHILD_{k}"), v)).collect();
        config.command = SCRIPT_SHELL.into();
        config.args = [
            "-c".to_owned(),
            device_launch_script(&args, &udid, &device.name, &app, &bundle_id, &config.env),
            "xcode-run".to_owned(),
        ]
        .into_iter()
        .chain(app_args)
        .collect();
        let then = format!("install & launch {bundle_id} on {}", device.name);
        config.extras.display = Some(command_line(&args, " -allowProvisioningUpdates", &then));
        return Ok(());
    }
    config.env = std::mem::take(&mut config.env).into_iter().map(|(k, v)| (format!("SIMCTL_CHILD_{k}"), v)).collect();
    config.command = SCRIPT_SHELL.into();
    config.args =
        ["-c".to_owned(), launch_script(&args, &udid, &app, &bundle_id, wait, &config.env), "xcode-run".to_owned()]
            .into_iter()
            .chain(app_args)
            .collect();
    let simulators = output(dir, "xcrun", &["simctl", "list", "devices", "available", "-j"].map(String::from), None)
        .and_then(|json| simulator::parse_list(&json))
        .unwrap_or_default();
    let name = simulators.into_iter().find(|d| d.udid == udid).map_or(udid, |d| d.name);
    config.extras.display = Some(command_line(&args, "", &format!("install & launch {bundle_id} on {name}")));
    Ok(())
}

/// The command line an Xcode run's console shows in place of its generated script: the
/// `xcodebuild` build it starts with (`flags` after the build arguments), then `then`, what
/// happens to the built app.
fn command_line(build_args: &[String], flags: &str, then: &str) -> String {
    let quote = |a: &String| if a.contains(char::is_whitespace) { sh_quote(a) } else { a.clone() };
    let build: Vec<String> = build_args.iter().map(quote).collect();
    format!("xcodebuild {}{flags} build → {then}", build.join(" "))
}

/// How `xcodebuild` ended, from its result line.
#[derive(Clone, Copy, PartialEq)]
enum Built {
    Succeeded,
    Failed,
    /// A Stop interrupted it.
    Stopped,
}

fn chunk(i: usize, text: String) -> crate::OutputChunk {
    if i == 0 { crate::OutputChunk::Stdout { text } } else { crate::OutputChunk::Stderr { text } }
}
