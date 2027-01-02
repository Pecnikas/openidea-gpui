//! Where a test action runs.

use super::launch_script::{SCRIPT_SHELL, sh_quote};
use super::xcode_mac::waits_for_debugger;
use super::{MAC, RESULT_BUNDLE_PARAM, SIMULATOR_PARAM, TEST_PROCESS_PARAM, run_target};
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
        held_for_debugger(config);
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
    held_for_debugger(config);
    Ok(())
}

/// For Debug, builds the tests first and runs them in a second step ([`debug_script`]).
fn held_for_debugger(config: &mut crate::RunConfig) {
    let params = &config.extras.params;
    let Some(process) = params.get(TEST_PROCESS_PARAM).filter(|_| waits_for_debugger(params)) else { return };
    let script = debug_script(&config.args, process);
    config.extras.display = Some(format!("xcodebuild {}", config.args.join(" ")));
    config.command = SCRIPT_SHELL.into();
    config.args = vec!["-c".to_owned(), script, "xcode-test".to_owned()];
}

/// The script that Debug of `xcodebuild <args>` (`test …`) runs: `xcodebuild` gives a debugger no way in, so the script
/// stops the process of the tests (`process`, a pattern for `pgrep -f`) as soon as it appears and prints
/// `xctest.host: <pid>` for the debugger. A process that was there before is none of this run. Once the debugger
/// traces it (`ps` shows `X` on macOS, `t` on Linux) it may go on. Tests run one at a time: clones of the simulator would be
/// processes of their own. A Stop ends the held process too, which no signal but KILL reaches.
fn debug_script(args: &[String], process: &str) -> String {
    let rest = args.strip_prefix(&["test".to_owned()]).unwrap_or(args);
    let bundle = rest.iter().position(|a| a == "-resultBundlePath").unwrap_or(rest.len());
    let quoted = |args: &[String]| args.iter().map(|a| sh_quote(a)).collect::<Vec<_>>().join(" ");
    let process = sh_quote(process);
    format!(
        "run= held=\n\
         stop() {{\n\
         trap '' INT TERM\n\
         [ -z \"$held\" ] || kill -KILL $held 2>/dev/null\n\
         [ -z \"$run\" ] || {{ kill -TERM $run 2>/dev/null; wait $run 2>/dev/null; }}\n\
         exit 130\n\
         }}\n\
         trap stop INT TERM\n\
         xcodebuild build-for-testing {build} & run=$!\n\
         wait $run || exit $?\n\
         before=\" $(pgrep -f {process} | tr '\\n' ' ')\"\n\
         xcodebuild test-without-building {test} -parallel-testing-enabled NO & run=$!\n\
         while [ -z \"$held\" ] && kill -0 $run 2>/dev/null; do\n\
         for pid in $(pgrep -f {process}); do\n\
         case \"$before\" in *\" $pid \"*) ;; *) kill -STOP $pid 2>/dev/null && held=$pid && break ;; esac\n\
         done\n\
         [ -n \"$held\" ] || sleep 0.05\n\
         done\n\
         if [ -n \"$held\" ]; then\n\
         echo \"xctest.host: $held\"\n\
         while kill -0 $held 2>/dev/null; do\n\
         case \"$(ps -o stat= -p $held)\" in *X*|*t*) kill -CONT $held; break ;; esac\n\
         sleep 0.1\n\
         done\n\
         fi\n\
         wait $run\n",
        build = quoted(&rest[..bundle]),
        test = quoted(rest),
    )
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

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::process::{Child, Command, Stdio};

    /// `build-for-testing` ends; `test-without-building` starts a program as the runner of the tests and waits for it.
    const XCODEBUILD: &str = "#!/bin/sh\necho \"$*\" >> calls\ncase \"$1\" in build-for-testing) exit ;; esac\n\
        \"$PWD/Shop-Runner.app/Shop-Runner\" & wait $!\necho \"ended $?\"\n";

    fn started(dir: &Path) -> (Child, BufReader<std::process::ChildStdout>) {
        ide_core::script::write_executable_script(&dir.join("xcodebuild"), XCODEBUILD);
        std::fs::create_dir(dir.join("Shop-Runner.app")).unwrap();
        ide_core::script::write_executable_script(
            &dir.join("Shop-Runner.app/Shop-Runner"),
            "#!/bin/sh\nsleep 1\nexit 7\n",
        );
        let args = ["test", "-scheme", "My Shop", "-only-testing:Shop/A", "-resultBundlePath", "/r.xcresult"];
        // The folder of this test alone: another one may run at the same time.
        let process = format!("[/]{}/Shop-Runner.app/Shop-Runner( |$)", dir.file_name().unwrap().to_str().unwrap());
        let script = debug_script(&args.map(str::to_owned), &process);
        let mut child = Command::new("/bin/sh")
            .args(["-c", &script])
            .current_dir(dir)
            .env("PATH", format!("{}:{}", dir.display(), std::env::var("PATH").unwrap()))
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        (child, out)
    }

    fn announced(out: &mut impl BufRead) -> String {
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        line.trim().strip_prefix("xctest.host: ").unwrap_or_else(|| panic!("{line}")).to_owned()
    }

    fn state(pid: &str) -> String {
        let out = Command::new("ps").args(["-o", "stat=", "-p", pid]).output().unwrap();
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    #[test]
    fn the_process_of_the_tests_waits_for_the_debugger_and_goes_on_after_it() {
        let dir = tempfile::Builder::new().prefix("held").tempdir().unwrap();
        let (mut child, mut out) = started(dir.path());
        let pid = announced(&mut out);
        assert!(state(&pid).starts_with('T'), "{}", state(&pid));
        let calls = std::fs::read_to_string(dir.path().join("calls")).unwrap();
        assert_eq!(
            calls,
            "build-for-testing -scheme My Shop -only-testing:Shop/A\n\
             test-without-building -scheme My Shop -only-testing:Shop/A -resultBundlePath /r.xcresult -parallel-testing-enabled NO\n"
        );
        // As a debugger that lets it go on.
        Command::new("kill").args(["-CONT", &pid]).status().unwrap();
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        assert_eq!(line.trim(), "ended 7");
        assert_eq!(child.wait().unwrap().code(), Some(0), "the exit code of xcodebuild");
    }

    #[test]
    fn a_stop_leaves_no_held_process() {
        let dir = tempfile::Builder::new().prefix("stopped").tempdir().unwrap();
        let (mut child, mut out) = started(dir.path());
        let pid = announced(&mut out);
        Command::new("kill").args(["-INT", &child.id().to_string()]).status().unwrap();
        assert_eq!(child.wait().unwrap().code(), Some(130));
        let left = state(&pid);
        assert!(left.is_empty() || left.starts_with('Z'), "{left}");
    }
}
